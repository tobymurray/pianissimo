use std::cell::Cell;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use alsa::seq::{Addr, PortSubscribeIter, QuerySubsType, Seq};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};

use crate::{control::Playing, log, recording};

// The FP-10 queues or drops requests in a burst, including when tempo and
// toggle writes have yet to take effect. Pace SysEx only, away from recording.
const SYSEX_INTERVAL: Duration = Duration::from_millis(200);
const REPLY_TIMEOUT: Duration = Duration::from_millis(200);

pub struct Connection {
    _input: MidiInputConnection<()>,
    piano: Addr,
    output: Output,
}

#[derive(Clone)]
pub struct Output {
    connection: Arc<Mutex<MidiOutputConnection>>,
    reference_sent: Arc<Mutex<Option<Instant>>>,
}

pub struct SysEx {
    input: mpsc::Receiver<Vec<u8>>,
    last_sent: Cell<Option<Instant>>,
    output: Output,
}

impl Connection {
    pub fn open(
        needle: &str,
        recorder: Arc<Mutex<recording::Recorder>>,
        playing: Playing,
    ) -> Result<Option<(Self, SysEx)>, Box<dyn std::error::Error>> {
        let mut input = MidiInput::new("pianissimo-in")?;
        input.ignore(Ignore::None);
        let Some(port) = input
            .ports()
            .into_iter()
            .find(|p| input.port_name(p).is_ok_and(|n| n.contains(needle)))
        else {
            return Ok(None);
        };
        let port_id = port.id();
        let piano = port_id.parse()?;
        let name = input.port_name(&port)?;
        let out = MidiOutput::new("pianissimo-out")?;
        let out_port = out
            .ports()
            .into_iter()
            .find(|p| p.id() == port_id)
            .ok_or("piano present as input but not as output")?;
        let output = Output {
            connection: Arc::new(Mutex::new(out.connect(&out_port, "pianissimo-out")?)),
            reference_sent: Arc::default(),
        };
        let reference_sent = output.reference_sent.clone();
        let (tx, rx) = mpsc::sync_channel(64);
        let _input = input.connect(
            &port,
            "pianissimo-in",
            move |_, message, _| {
                // Stamp before waiting for the recorder so contention cannot shift a note.
                let at = Instant::now();
                if message.starts_with(&[0xf0]) {
                    if message.len() <= 256 {
                        let _ = tx.try_send(message.to_vec());
                    }
                } else if let Some((channel, msg)) = recording::parse(message) {
                    if (crate::reference_playback::FIRST_CHANNEL
                        ..=crate::reference_playback::LAST_CHANNEL)
                        .contains(&channel)
                        && reference_sent.lock().unwrap().is_some_and(|sent| {
                            at.saturating_duration_since(sent) < Duration::from_millis(500)
                        })
                    {
                        return;
                    }
                    if matches!(
                        msg,
                        midly::MidiMessage::NoteOn { .. } | midly::MidiMessage::NoteOff { .. }
                    ) {
                        playing.lock().unwrap().push(at);
                    }
                    recorder.lock().unwrap().handle(at, channel, msg);
                }
            },
            (),
        )?;
        log(&format!("connected: '{name}'"));
        let sysex = SysEx {
            input: rx,
            last_sent: Cell::new(None),
            output: output.clone(),
        };
        Ok(Some((
            Self {
                _input,
                piano,
                output,
            },
            sysex,
        )))
    }

    pub fn port_present(&self) -> bool {
        // Port numbers can be reused after a fast USB reconnect. Check the
        // actual subscriptions, which ALSA drops when the instrument goes away.
        let Ok(probe) = Seq::open(None, Some(alsa::Direction::Capture), true) else {
            return true;
        };
        let is_recorder = |addr: Addr, expected: &str| {
            probe
                .get_any_client_info(addr.client)
                .is_ok_and(|client| client.get_name().is_ok_and(|name| name == expected))
        };
        PortSubscribeIter::new(&probe, self.piano, QuerySubsType::READ)
            .any(|link| is_recorder(link.get_dest(), "pianissimo-in"))
            && PortSubscribeIter::new(&probe, self.piano, QuerySubsType::WRITE)
                .any(|link| is_recorder(link.get_sender(), "pianissimo-out"))
    }

    pub fn output(&self) -> Output {
        self.output.clone()
    }

    pub fn chirp(&self, notes: &[u8]) {
        for &n in notes {
            let _ = self.output.send(&[0x90, n, 50]);
            std::thread::sleep(Duration::from_millis(110));
            let _ = self.output.send(&[0x80, n, 0]);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Output {
    pub fn reference(&self, bytes: &[u8]) -> Result<(), String> {
        *self.reference_sent.lock().unwrap() = Some(Instant::now());
        self.send(bytes)
    }

    fn send(&self, bytes: &[u8]) -> Result<(), String> {
        self.connection
            .lock()
            .unwrap()
            .send(bytes)
            .map_err(|e| format!("MIDI send failed: {e}"))
    }
}

impl SysEx {
    pub fn send(&self, frame: &[u8]) -> Result<(), String> {
        if let Some(last) = self.last_sent.get() {
            std::thread::sleep(SYSEX_INTERVAL.saturating_sub(last.elapsed()));
        }
        self.output.send(frame)?;
        self.last_sent.set(Some(Instant::now()));
        Ok(())
    }

    pub fn exchange<T>(
        &self,
        frame: &[u8],
        parse: impl Fn(&[u8]) -> Option<T>,
    ) -> Result<T, String> {
        // Drop older unsolicited packets. There is one outstanding read per USB session.
        for _ in 0..64 {
            if self.input.try_recv().is_err() {
                break;
            }
        }
        self.send(frame)?;
        let deadline = Instant::now() + REPLY_TIMEOUT;
        while Instant::now() < deadline {
            match self
                .input
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(bytes) => {
                    if let Some(data) = parse(&bytes) {
                        return Ok(data);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("MIDI disconnected".into()),
                Err(mpsc::RecvTimeoutError::Timeout) => break,
            }
        }
        Err("timed out waiting for a valid piano response".into())
    }
}
