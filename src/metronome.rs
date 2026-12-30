use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use pianissimo::roland::{self, Address, State};
use serde_json::{json, Value};

use crate::{midi::SysEx, practice::Practice};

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
                if !(1..=999).contains(&bpm) {
                    return Err("relative tempo is outside 1–999 BPM".into());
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
            Self::Beat(index) => state.beat == roland::BEATS[usize::from(index)],
            Self::Volume(value) => state.volume == value,
        }
    }

    fn packet(self) -> Vec<u8> {
        match self {
            Self::Running(_) => roland::write(roland::TOGGLE, &[0]),
            Self::Tempo(bpm) => roland::write(roland::TEMPO, &roland::tempo_bytes(bpm)),
            Self::Beat(index) => roland::write(roland::SETTINGS, &[index]),
            Self::Volume(value) => roland::write(roland::VOLUME, &[value]),
        }
    }
}

struct Piano {
    midi: SysEx,
    identified: bool,
    practice: Arc<Mutex<Practice>>,
}

impl Piano {
    fn check_identity(&mut self) -> Result<(), String> {
        if !self.identified {
            self.identified = self
                .midi
                .exchange(&roland::IDENTITY_REQUEST, roland::fp10_identity)?;
        }
        if self.identified {
            Ok(())
        } else {
            Err("instrument did not identify as a Roland FP-10".into())
        }
    }

    fn read<const N: usize>(&self, address: Address) -> Result<[u8; N], String> {
        self.midi
            .exchange(&roland::read(address, N as u8), |bytes| {
                let (reply_address, data) = roland::decode(bytes)?;
                if reply_address == address {
                    data.try_into().ok()
                } else {
                    None
                }
            })
            .map_err(|error| format!("reading {address:02x?}: {error}"))
    }

    fn read_state(&mut self) -> Reply {
        let result = (|| {
            self.check_identity()?;
            let playback = self.read(roland::PLAYBACK)?;
            let settings = self.read(roland::SETTINGS)?;
            State::decode(playback, settings)
                .ok_or_else(|| "piano returned inconsistent or unsupported metronome values".into())
        })();
        self.practice
            .lock()
            .unwrap()
            .observe(result.as_ref().ok().copied());
        result
    }

    fn execute(&mut self, command: Command) -> Reply {
        let before = self.read_state()?;
        if command.plan(before)?.is_none() {
            return Ok(before);
        }

        // Closing the remote gate makes this FP-10 re-convert the native
        // tempo and can lose precision. Leave it open until the piano resets.
        match self.read::<1>(roland::REMOTE)? {
            [1] => {}
            [0] => {
                self.midi.send(&roland::write(roland::REMOTE, &[1]))?;
                if self.read::<1>(roland::REMOTE)? != [1] {
                    return Err("piano did not enable remote control".into());
                }
            }
            _ => return Err("piano returned an invalid remote-control flag".into()),
        }

        // Read again after the handshake so relative adjustments and toggles
        // use the latest piano state. The USB toggle has no conditional form.
        let before = self.read_state()?;
        let Some(change) = command.plan(before)? else {
            return Ok(before);
        };
        self.midi.send(&change.packet())?;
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

pub fn run(midi: SysEx, practice: Arc<Mutex<Practice>>, requests: mpsc::Receiver<Request>) {
    // A diagnostic can take this same flock while the daemon keeps recording.
    let access_lock = open_access_lock();
    if let Err(error) = &access_lock {
        crate::log(&format!("metronome MIDI lock unavailable: {error}"));
    }
    let mut piano = Piano {
        midi,
        identified: false,
        practice,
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
