use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use pianissimo_domain::{Metronome, Piano as PianoStatus};
use piano_sysex::fp10::{
    self, Fp10, Meter, NoteUnit, Playback, Read, RunningAction, RunningChange, Settings, Tempo,
    Volume, Write,
};
use piano_sysex::protocol::{identity_request, Identity, Message};
use serde_json::Value;

use crate::{control::Observed, metronome_log::MetronomeLog, midi::SysEx};

const POLL_INTERVAL: Duration = Duration::from_millis(250);
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Status,
    Running(bool),
    Toggle,
    Tempo(Tempo),
    AdjustTempo(i16),
    Beat(Meter),
    Volume(Volume),
}

pub type Reply = Result<State, String>;
pub struct Request {
    pub command: Command,
    pub reply: mpsc::Sender<Reply>,
    pub deadline: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub running: bool,
    pub bpm: u16,
    pub tempo_unit: NoteUnit,
    pub beat: Meter,
    pub volume: Volume,
    pub accented: bool,
}

impl State {
    fn from_snapshots(playback: Playback, settings: Settings) -> Result<Self, String> {
        // The reads can straddle a panel change, so discard mixed snapshots.
        if playback.meter != settings.meter {
            return Err("piano returned inconsistent metronome values".into());
        }
        Ok(Self {
            running: playback.running,
            bpm: playback.bpm,
            tempo_unit: playback.unit,
            beat: playback.meter,
            volume: settings.volume,
            accented: settings.accent,
        })
    }
    pub fn snapshot(self) -> Metronome {
        let tempo_unit = match self.tempo_unit {
            NoteUnit::Half => "half",
            NoteUnit::DottedQuarter => "dotted-quarter",
            NoteUnit::Quarter => "quarter",
            NoteUnit::Eighth => "eighth",
            _ => "unknown",
        };
        let (numerator, denominator) = self.beat.signature();
        Metronome {
            running: self.running,
            bpm: self.bpm,
            tempo_unit: tempo_unit.into(),
            beat: format!("{numerator}/{denominator}"),
            volume: self.volume.level(),
            accented: self.accented,
        }
    }
}

pub fn state_json(state: State) -> Value {
    serde_json::to_value(state.snapshot()).expect("metronome state is serializable")
}

#[derive(Clone, Copy, Debug)]
enum Change {
    Running(RunningChange),
    Tempo(Tempo),
    Beat(Meter),
    Volume(Volume),
}

impl Command {
    fn plan(self, state: State) -> Result<Option<Change>, String> {
        let change = match self {
            Self::Status | Self::AdjustTempo(0) => return Ok(None),
            Self::Running(true) => Change::Running(RunningAction::Start.plan(state.running)),
            Self::Running(false) => Change::Running(RunningAction::Stop.plan(state.running)),
            Self::Toggle => Change::Running(RunningAction::Toggle.plan(state.running)),
            Self::AdjustTempo(delta) => {
                let bpm = i32::from(state.bpm) + i32::from(delta);
                let tempo = u16::try_from(bpm)
                    .ok()
                    .and_then(|value| Tempo::new(value).ok())
                    .ok_or_else(|| {
                        format!(
                            "relative tempo is outside {}–{} BPM",
                            Tempo::MIN,
                            Tempo::MAX
                        )
                    })?;
                Change::Tempo(tempo)
            }
            Self::Tempo(value) => Change::Tempo(value),
            Self::Beat(value) => Change::Beat(value),
            Self::Volume(value) => Change::Volume(value),
        };
        Ok((!change.matches(state)).then_some(change))
    }
}

impl Change {
    fn matches(self, state: State) -> bool {
        match self {
            Self::Running(change) => change.verify(state.running).is_ok(),
            Self::Tempo(value) => state.bpm == value.bpm(),
            Self::Beat(value) => state.beat == value,
            Self::Volume(value) => state.volume == value,
        }
    }

    fn write(self) -> Option<Write> {
        match self {
            Self::Running(change) => change.command(),
            Self::Tempo(value) => Some(fp10::set_tempo(value)),
            Self::Beat(value) => Some(fp10::set_meter(value)),
            Self::Volume(value) => Some(fp10::set_volume(value)),
        }
    }
}

struct Piano {
    midi: SysEx,
    instrument: Option<Fp10>,
    unsupported: bool,
    log: Arc<Mutex<MetronomeLog>>,
    observed: Observed,
}

impl Piano {
    fn identify(&mut self) -> Result<Fp10, String> {
        if let Some(piano) = self.instrument {
            return Ok(piano);
        }
        let frame = identity_request(fp10::DEFAULT_DEVICE_ID).map_err(|error| error.to_string())?;
        let identity = self
            .midi
            .exchange(&frame, |bytes| Identity::decode(bytes).ok())?;
        let (codec, request) = fp10::setup_query(identity).map_err(|error| {
            self.unsupported = true;
            error.to_string()
        })?;
        let mut buffer = [0; 32];
        let frame = codec
            .encode(Message::Request(request), &mut buffer)
            .map_err(|error| error.to_string())?;
        let identified = self.midi.exchange(frame, |bytes| {
            let Ok(Message::Data(data)) = codec.decode(bytes) else {
                return None;
            };
            request
                .matches(data)
                .then(|| Fp10::identify(identity, bytes))
        })?;
        let piano = identified.map_err(|error| {
            self.unsupported = true;
            error.to_string()
        })?;
        self.instrument = Some(piano);
        Ok(piano)
    }

    fn read<T>(&self, piano: Fp10, read: Read<T>) -> Result<T, String> {
        let codec = piano.codec();
        let request = read.request();
        let mut buffer = [0; 32];
        let frame = codec
            .encode(Message::Request(request), &mut buffer)
            .map_err(|error| error.to_string())?;
        self.midi
            .exchange(frame, |bytes| {
                let Ok(Message::Data(data)) = codec.decode(bytes) else {
                    return None;
                };
                read.response(data).transpose()
            })
            .and_then(|response| response.map_err(|error| error.to_string()))
            .map_err(|error| format!("reading {:02x?}: {error}", request.address().bytes()))
    }

    fn write(&self, piano: Fp10, write: Write) -> Result<(), String> {
        let mut buffer = [0; 32];
        let frame = piano
            .codec()
            .encode(write.message(), &mut buffer)
            .map_err(|error| error.to_string())?;
        self.midi.send(frame)
    }

    fn read_state(&mut self) -> Reply {
        let asked = Instant::now();
        let result = (|| {
            self.unsupported = false;
            let piano = self.identify()?;
            let playback = self.read(piano, fp10::read_playback())?;
            let settings = self.read(piano, fp10::read_settings())?;
            State::from_snapshots(playback, settings)
        })();
        self.log
            .lock()
            .unwrap()
            .observe(asked, result.as_ref().ok().copied());
        self.observed.lock().unwrap().piano = match &result {
            Ok(state) => PianoStatus::Ready {
                metronome: state.snapshot(),
            },
            Err(reason) if self.unsupported => PianoStatus::Unsupported {
                reason: reason.clone(),
            },
            Err(reason) => PianoStatus::Unavailable {
                reason: reason.clone(),
            },
        };
        result
    }

    fn execute(&mut self, command: Command) -> Reply {
        let before = self.read_state()?;
        if command.plan(before)?.is_none() {
            return Ok(before);
        }

        // Closing the remote gate makes this FP-10 re-convert the native
        // tempo and can lose precision. Leave it open until the piano resets.
        let piano = self.identify()?;
        if !self.read(piano, fp10::read_remote())? {
            self.write(piano, fp10::set_remote(true))?;
            if !self.read(piano, fp10::read_remote())? {
                return Err("piano did not enable remote control".into());
            }
        }

        // Read again after the handshake so relative adjustments and toggles
        // use the latest piano state. The USB toggle has no conditional form.
        let before = self.read_state()?;
        let Some(change) = command.plan(before)? else {
            return Ok(before);
        };
        let Some(write) = change.write() else {
            return Ok(before);
        };
        self.write(piano, write)?;
        // Never re-send a toggle after a timeout. Only re-read the state.
        let first = self.read_state();
        let observed = match first {
            Ok(state) if change.matches(state) => state,
            _ => self.read_state()?,
        };
        if !change.matches(observed) {
            return Err(format!(
                "piano did not apply {change:?}; read back {}",
                state_json(observed)
            ));
        }
        Ok(observed)
    }
}

fn open_access_lock() -> std::io::Result<File> {
    let path = std::env::var_os("PIANISSIMO_MIDI_LOCK")
        .unwrap_or_else(|| "/tmp/roland-fp10-midi.lock".into());
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
}

pub fn run(
    midi: SysEx,
    log: Arc<Mutex<MetronomeLog>>,
    observed: Observed,
    requests: mpsc::Receiver<Request>,
) {
    // A diagnostic can take this same flock while the daemon keeps recording.
    let access_lock = open_access_lock();
    if let Err(error) = &access_lock {
        let reason = format!("metronome MIDI lock unavailable: {error}");
        crate::log(&reason);
        observed.lock().unwrap().piano = PianoStatus::Unavailable { reason };
    }
    let mut piano = Piano {
        midi,
        instrument: None,
        unsupported: false,
        log,
        observed,
    };
    let mut next_poll = Instant::now();
    loop {
        match requests.recv_timeout(next_poll.saturating_duration_since(Instant::now())) {
            Ok(request) => {
                if Instant::now() < request.deadline {
                    let result = match &access_lock {
                        Ok(lock) if lock.try_lock().is_ok() => {
                            let result = piano.execute(request.command);
                            let _ = lock.unlock();
                            result
                        }
                        Ok(_) => {
                            Err("FP-10 MIDI is busy with another controller or diagnostic".into())
                        }
                        Err(error) => Err(format!("metronome MIDI lock unavailable: {error}")),
                    };
                    let _ = request.reply.send(result);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let delay = match &access_lock {
                    Ok(lock) if lock.try_lock().is_ok() => {
                        let healthy = piano.read_state().is_ok();
                        let _ = lock.unlock();
                        if healthy {
                            POLL_INTERVAL
                        } else {
                            RETRY_INTERVAL
                        }
                    }
                    Ok(_) => {
                        piano.log.lock().unwrap().observe(Instant::now(), None);
                        piano.observed.lock().unwrap().piano = PianoStatus::Unavailable {
                            reason: "FP-10 MIDI is busy with a diagnostic.".into(),
                        };
                        POLL_INTERVAL
                    }
                    Err(_) => RETRY_INTERVAL,
                };
                next_poll = Instant::now() + delay;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pairs_snapshots_and_preserves_the_state_json_schema() {
        let playback = Playback {
            running: true,
            bpm: 44,
            unit: NoteUnit::DottedQuarter,
            meter: Meter::new(12, 8).unwrap(),
        };
        let settings = Settings {
            meter: playback.meter,
            volume: Volume::new(5).unwrap(),
            accent: false,
        };
        assert_eq!(
            state_json(State::from_snapshots(playback, settings).unwrap()),
            json!({
                "running": true,
                "bpm": 44,
                "tempo_unit": "dotted-quarter",
                "beat": "12/8",
                "volume": 5,
                "accented": false
            })
        );
        let settings = Settings {
            meter: Meter::new(4, 4).unwrap(),
            ..settings
        };
        assert!(State::from_snapshots(playback, settings).is_err());
    }

    #[test]
    fn planning_uses_fresh_state_and_avoids_redundant_writes() {
        let state = State {
            running: true,
            bpm: 85,
            tempo_unit: NoteUnit::Quarter,
            beat: Meter::new(4, 4).unwrap(),
            volume: Volume::new(5).unwrap(),
            accented: false,
        };
        for command in [
            Command::Status,
            Command::Running(true),
            Command::Tempo(Tempo::new(85).unwrap()),
            Command::AdjustTempo(0),
            Command::Beat(state.beat),
            Command::Volume(state.volume),
        ] {
            assert!(command.plan(state).unwrap().is_none());
        }
        let toggle = Command::Toggle.plan(state).unwrap().unwrap();
        assert!(toggle.write().is_some());
        assert!(toggle.matches(State {
            running: false,
            ..state
        }));
        for (delta, bpm) in [(5, 90), (-5, 80)] {
            let change = Command::AdjustTempo(delta).plan(state).unwrap().unwrap();
            assert!(change.matches(State { bpm, ..state }));
        }
        assert!(Command::AdjustTempo(-86).plan(state).is_err());
        assert!(Command::AdjustTempo(416).plan(state).is_err());
    }
}
