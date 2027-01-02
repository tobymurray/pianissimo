//! A simulated FP-10 for testing the recorder without the instrument.
//!
//! Appears as an ALSA MIDI port, answers the SysEx queries Pianissimo sends, and
//! plays what it reads from standard input, one command per line:
//!
//!   on NOTE VELOCITY | off NOTE VELOCITY | pedal CONTROLLER VALUE | wait MILLISECONDS
//!   metronome start|stop       as if pressed on the piano's panel
//!   done                       reports that everything before it was played
//!
//! It prints `ready`, then `sent MICROSECONDS STATUS DATA1 DATA2` for each message
//! and `metronome MICROSECONDS` for each press, which gives tests the true timing
//! to compare a recording against. Reference traffic is logged as `received`
//! and echoed to exercise the recorder’s input isolation.
use std::{
    error::Error,
    ffi::CString,
    io::BufRead,
    sync::mpsc,
    time::{Duration, Instant},
};

use alsa::seq::{EvCtrl, EvNote, Event, EventType, PortCap, PortType, Seq};
use piano_sysex::protocol::{Address, Codec, Data, Message};

const IDENTITY: &[u8] = &[
    0xf0, 0x7e, 0x10, 0x06, 0x02, 0x41, 0x19, 0x03, 0, 0, 0x30, 0x01, 0, 0, 0xf7,
];
const METERS: [(u8, u8); 13] = [
    (2, 2),
    (3, 2),
    (2, 4),
    (3, 4),
    (4, 4),
    (5, 4),
    (6, 4),
    (7, 4),
    (3, 8),
    (6, 8),
    (8, 8),
    (9, 8),
    (12, 8),
];

struct Piano {
    running: bool,
    bpm: u16,
    meter: u8,
    volume: u8,
    remote: bool,
}

impl Piano {
    fn read(&self, address: [u8; 4]) -> Option<Vec<u8>> {
        let (numerator, denominator) = METERS[usize::from(self.meter)];
        let unit = match (numerator, denominator) {
            (_, 2) => 3,
            (_, 4) => 5,
            (6 | 9 | 12, 8) => 4,
            _ => 7,
        };
        Some(match address {
            [1, 0, 0, 0] => {
                let mut setup = b"CP043_0001_GL".to_vec();
                setup.resize(32, b' ');
                setup
            }
            [1, 0, 1, 7] => vec![
                unit,
                (self.bpm >> 7) as u8,
                (self.bpm & 0x7f) as u8,
                numerator,
                denominator,
                2,
                1,
                1,
                self.running.into(),
            ],
            [1, 0, 2, 0x1f] => vec![self.meter, 0, self.volume, 0, 1],
            [1, 0, 3, 6] => vec![self.remote.into()],
            _ => return None,
        })
    }

    fn write(&mut self, address: [u8; 4], data: &[u8]) {
        match (address, data) {
            ([1, 0, 3, 6], [enabled]) => self.remote = *enabled == 1,
            _ if !self.remote => {}
            ([1, 0, 3, 9], [high, low]) => self.bpm = u16::from(*high) << 7 | u16::from(*low),
            ([1, 0, 5, 9], [0]) => self.running = !self.running,
            ([1, 0, 2, 0x1f], [meter]) => self.meter = *meter,
            ([1, 0, 2, 0x21], [volume]) => self.volume = *volume,
            _ => {}
        }
    }
}

fn send(seq: &Seq, port: i32, mut event: Event) -> Result<(), Box<dyn Error>> {
    event.set_source(port);
    event.set_subs();
    event.set_direct();
    seq.event_output_direct(&mut event)?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let name = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "Simulated FP-10".into());
    let name = CString::new(name)?;
    let seq = Seq::open(None, None, true)?;
    seq.set_client_name(&name)?;
    let port = seq.create_simple_port(
        &name,
        PortCap::READ | PortCap::SUBS_READ | PortCap::WRITE | PortCap::SUBS_WRITE,
        PortType::MIDI_GENERIC | PortType::APPLICATION,
    )?;
    let codec = Codec::<4>::new(0x10, &[0, 0, 0, 0x28])?;
    let mut piano = Piano {
        running: false,
        bpm: 108,
        meter: 4,
        volume: 5,
        remote: false,
    };
    let (lines, commands) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    println!("ready");
    let start = Instant::now();
    let mut resume = start;
    loop {
        while seq.input().event_input_pending(true)? > 0 {
            let event = seq.input().event_input()?.into_owned();
            let Some(bytes) = event.get_ext() else {
                let message = match event.get_type() {
                    EventType::Noteon | EventType::Noteoff => {
                        event.get_data::<EvNote>().map(|note| {
                            let status = if event.get_type() == EventType::Noteon {
                                0x90
                            } else {
                                0x80
                            };
                            (status | note.channel, note.note, note.velocity)
                        })
                    }
                    EventType::Controller => event
                        .get_data::<EvCtrl>()
                        .map(|ctrl| (0xb0 | ctrl.channel, ctrl.param as u8, ctrl.value as u8)),
                    _ => None,
                };
                if let Some((status, data1, data2)) = message {
                    if (1..=3).contains(&(status & 0x0f)) {
                        println!(
                            "received {} {status} {data1} {data2}",
                            start.elapsed().as_micros()
                        );
                        send(&seq, port, event)?;
                    }
                }
                continue;
            };
            let reply = if bytes.starts_with(&[0xf0, 0x7e]) {
                Some(IDENTITY.to_vec())
            } else {
                match codec.decode(bytes) {
                    Ok(Message::Request(request)) => {
                        piano.read(request.address().bytes()).map(|data| {
                            let mut frame = vec![0; 64];
                            let data = Data::new(request.address(), &data).expect("7-bit data");
                            let length = codec
                                .encode(Message::Data(data), &mut frame)
                                .expect("frame fits")
                                .len();
                            frame.truncate(length);
                            frame
                        })
                    }
                    Ok(Message::Data(data)) => {
                        let address: Address<4> = data.address();
                        piano.write(address.bytes(), data.bytes());
                        None
                    }
                    Err(_) => None,
                }
            };
            if let Some(reply) = reply {
                send(&seq, port, Event::new_ext(EventType::Sysex, reply))?;
            }
        }
        let now = Instant::now();
        if now < resume {
            std::thread::sleep((resume - now).min(Duration::from_micros(500)));
            continue;
        }
        let line = match commands.try_recv() {
            Ok(line) => line,
            Err(mpsc::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_micros(500));
                // Waits count from the previous command, so a script never drifts.
                resume = resume.max(Instant::now());
                continue;
            }
            Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
        };
        let words: Vec<_> = line.split_ascii_whitespace().collect();
        let number = |index: usize| -> Result<u8, Box<dyn Error>> {
            Ok(words.get(index).ok_or("missing number")?.parse()?)
        };
        let (status, event) = match words.first().copied() {
            Some(kind @ ("on" | "off")) => {
                let (kind, status) = if kind == "on" {
                    (EventType::Noteon, 0x90)
                } else {
                    (EventType::Noteoff, 0x80)
                };
                let note = EvNote {
                    channel: 0,
                    note: number(1)?,
                    velocity: number(2)?,
                    off_velocity: 0,
                    duration: 0,
                };
                (status, Event::new(kind, &note))
            }
            Some("pedal") => {
                let control = EvCtrl {
                    channel: 0,
                    param: number(1)?.into(),
                    value: number(2)?.into(),
                };
                (0xb0, Event::new(EventType::Controller, &control))
            }
            Some("wait") => {
                resume += Duration::from_millis(words.get(1).ok_or("missing time")?.parse()?);
                continue;
            }
            Some("metronome") => {
                piano.running = words.get(1) == Some(&"start");
                println!("metronome {}", start.elapsed().as_micros());
                continue;
            }
            Some("done") => {
                println!("done");
                continue;
            }
            _ => return Err(format!("unknown command: {line}").into()),
        };
        let at = start.elapsed().as_micros();
        send(&seq, port, event)?;
        println!("sent {at} {status} {} {}", number(1)?, number(2)?);
    }
}
