use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use pianissimo::roland::State;
use pianissimo_domain::{Metronome, Piano as PianoStatus, METERS};
use piano_sysex::fp10::{self, Fp10, Meter, NoteUnit, Tempo, Volume};
use piano_sysex::protocol::{self, Codec, Identity, Message, Request as Rq1};
use serde_json::{json, Value};

use crate::{control::Observed, midi::SysEx, practice::Practice};

const POLL_INTERVAL: Duration = Duration::from_millis(250);
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Status,
    Running(bool),
    Toggle,
    Tempo(u16),
    AdjustTempo(i16),
    Beat(u8),
    Volume(u8),
}

pub type Reply = Result<State, String>;
pub struct Request {
    pub command: Command,
    pub reply: mpsc::Sender<Reply>,
    pub deadline: Instant,
}

pub fn state_json(state: State) -> Value {
    json!({
        "running": state.running,
        "bpm": state.bpm,
        "tempo_unit": state.tempo_unit,
        "beat": state.beat,
        "volume": state.volume,
        "accented": state.accented,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Running(bool),
    Tempo(u16),
    Beat(u8),
    Volume(u8),
}

impl Command {
    fn plan(self, state: State) -> Result<Option<Change>, String> {
        let change = match self {
            Self::Status => return Ok(None),
            Self::Running(value) => Change::Running(value),
            Self::Toggle => Change::Running(!state.running),
            Self::AdjustTempo(delta) => {
                let bpm = i32::from(state.bpm) + i32::from(delta);
                if !(i32::from(Tempo::MIN)..=i32::from(Tempo::MAX)).contains(&bpm) {
                    return Err("relative tempo is outside 10–500 BPM".into());
                }
                Change::Tempo(bpm as u16)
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
            Self::Running(value) => state.running == value,
            Self::Tempo(value) => state.bpm == value,
            Self::Beat(index) => state.beat == METERS[usize::from(index)],
            Self::Volume(value) => state.volume == value,
        }
    }

    fn write(self) -> Result<fp10::Write, String> {
        match self {
            Self::Running(_) => Ok(fp10::toggle()),
            Self::Tempo(bpm) => Tempo::new(bpm).map(fp10::set_tempo),
            Self::Beat(index) => {
                let (numerator, denominator) = meter_pair(METERS[usize::from(index)]);
                Meter::new(numerator, denominator).map(fp10::set_meter)
            }
            Self::Volume(level) => Volume::new(level).map(fp10::set_volume),
        }
        .map_err(|error| error.to_string())
    }
}

fn meter_pair(meter: &str) -> (u8, u8) {
    let (n, d) = meter.split_once('/').unwrap();
    (n.parse().unwrap(), d.parse().unwrap())
}

struct Piano {
    midi: SysEx,
    profile: Option<Fp10>,
    unsupported: bool,
    practice: Arc<Mutex<Practice>>,
    observed: Observed,
}

impl Piano {
    fn profile(&mut self) -> Result<Fp10, String> {
        if let Some(profile) = self.profile {
            return Ok(profile);
        }
        let identity_request = protocol::identity_request(fp10::DEFAULT_DEVICE_ID)
            .map_err(|error| error.to_string())?;
        let identity = self
            .midi
            .exchange(&identity_request, |bytes| Identity::decode(bytes).ok())?;
        let (codec, request) = fp10::setup_query(identity).map_err(|error| {
            self.unsupported = true;
            error.to_string()
        })?;
        let identification = self.exchange(codec, request, |bytes, _| {
            Ok(Fp10::identify(identity, bytes))
        })?;
        let profile = identification.map_err(|error| {
            self.unsupported = true;
            error.to_string()
        })?;
        self.profile = Some(profile);
        Ok(profile)
    }

    fn exchange<T>(
        &self,
        codec: Codec<'_, 4>,
        request: Rq1<4>,
        decode: impl Fn(&[u8], protocol::Data<'_, 4>) -> Result<T, piano_sysex::Error>,
    ) -> Result<T, String> {
        let mut frame = [0; 64];
        let bytes = codec
            .encode(Message::Request(request), &mut frame)
            .map_err(|error| error.to_string())?;
        self.midi
            .exchange(bytes, |bytes| {
                let Message::Data(data) = codec.decode(bytes).ok()? else {
                    return None;
                };
                request.matches(data).then(|| decode(bytes, data))
            })?
            .map_err(|error| error.to_string())
    }

    fn read<T>(&self, profile: Fp10, read: fp10::Read<T>) -> Result<T, String> {
        self.exchange(profile.codec(), read.request(), |_, data| {
            read.response(data)?.ok_or(piano_sysex::Error::Unrelated)
        })
    }

    fn send(&self, profile: Fp10, write: fp10::Write) -> Result<(), String> {
        let mut frame = [0; 64];
        let bytes = profile
            .codec()
            .encode(write.message(), &mut frame)
            .map_err(|error| error.to_string())?;
        self.midi.send(bytes)
    }

    fn read_state(&mut self) -> Reply {
        let result: Reply = (|| {
            self.unsupported = false;
            let profile = self.profile()?;
            let playback = self.read(profile, fp10::read_playback())?;
            let settings = self.read(profile, fp10::read_settings())?;
            if playback.meter != settings.meter {
                return Err("Meter changed between instrument reads.".into());
            }
            let tempo_unit = match playback.unit {
                NoteUnit::Half => "half",
                NoteUnit::DottedQuarter => "dotted-quarter",
                NoteUnit::Quarter => "quarter",
                NoteUnit::Eighth => "eighth",
                _ => return Err("Unrecognized tempo note unit.".into()),
            };
            Ok(State {
                bpm: playback.bpm,
                running: playback.running,
                beat: METERS
                    .into_iter()
                    .find(|meter| meter_pair(meter) == playback.meter.signature())
                    .ok_or("Unrecognized meter.")?,
                tempo_unit,
                volume: settings.volume.level(),
                accented: settings.accent,
            })
        })();
        self.practice
            .lock()
            .unwrap()
            .observe(result.as_ref().ok().copied());
        self.observed.lock().unwrap().piano = match &result {
            Ok(state) => PianoStatus::Ready {
                metronome: Metronome {
                    bpm: state.bpm,
                    tempo_unit: state.tempo_unit.into(),
                    beat: state.beat.into(),
                    volume: state.volume,
                    running: state.running,
                    accented: state.accented,
                },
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
        let profile = self.profile()?;
        if !self.read(profile, fp10::read_remote())? {
            self.send(profile, fp10::set_remote(true))?;
            if !self.read(profile, fp10::read_remote())? {
                return Err("piano did not enable remote control".into());
            }
        }

        // Read again after the handshake so relative adjustments and toggles
        // use the latest piano state. The USB toggle has no conditional form.
        let before = self.read_state()?;
        let Some(change) = command.plan(before)? else {
            return Ok(before);
        };
        self.send(profile, change.write()?)?;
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
    practice: Arc<Mutex<Practice>>,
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
        profile: None,
        unsupported: false,
        practice,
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
                        piano.practice.lock().unwrap().observe(None);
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

    #[test]
    fn planning_uses_fresh_state_and_avoids_redundant_writes() {
        let state = State {
            running: true,
            bpm: 85,
            tempo_unit: "quarter",
            beat: "4/4",
            volume: 5,
            accented: false,
        };
        for command in [
            Command::Status,
            Command::Running(true),
            Command::Tempo(85),
            Command::AdjustTempo(0),
            Command::Beat(4),
            Command::Volume(5),
        ] {
            assert_eq!(command.plan(state).unwrap(), None);
        }
        assert_eq!(
            Command::Toggle.plan(state).unwrap(),
            Some(Change::Running(false))
        );
        assert_eq!(
            Command::AdjustTempo(5).plan(state).unwrap(),
            Some(Change::Tempo(90))
        );
        assert_eq!(
            Command::AdjustTempo(-5).plan(state).unwrap(),
            Some(Change::Tempo(80))
        );
        assert!(Command::AdjustTempo(-86).plan(state).is_err());
    }
}
