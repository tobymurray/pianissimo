//! FP-10 USB diagnostics using midir. See the package README for usage.
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use roland_piano::{
    Error,
    fp10::{
        self, Dashboard, Fp10, Meter, Playback, Read, RunningAction, Settings, Sound, Tempo,
        Update, Volume, Write,
    },
    protocol::{Codec, Data, Identity, Message, identity_request},
};
use std::{
    error::Error as StdError,
    io,
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn StdError>>;

struct Midi {
    _input: MidiInputConnection<()>,
    output: MidiOutputConnection,
    messages: Receiver<Vec<u8>>,
    last_send: Option<Instant>,
    trace: bool,
}

impl Midi {
    fn open() -> Result<Self> {
        let search = std::env::var("ROLAND_MIDI_PORT").unwrap_or_else(|_| "Roland".into());
        let mut input = MidiInput::new("roland-piano-in")?;
        input.ignore(Ignore::None);
        let output = MidiOutput::new("roland-piano-out")?;
        let input_ports: Vec<_> = input
            .ports()
            .into_iter()
            .filter_map(|port| Some((input.port_name(&port).ok()?, port)))
            .filter(|(name, _)| name.contains(&search))
            .collect();
        let output_ports: Vec<_> = output
            .ports()
            .into_iter()
            .filter_map(|port| Some((output.port_name(&port).ok()?, port)))
            .filter(|(name, _)| name.contains(&search))
            .collect();
        let ([(input_name, input_port)], [(output_name, output_port)]) =
            (input_ports.as_slice(), output_ports.as_slice())
        else {
            return Err(format!(
                "expected one input and output matching {search:?}, found {} and {}",
                input_ports.len(),
                output_ports.len()
            )
            .into());
        };
        println!("MIDI input {input_name}, output {output_name}");
        let (sender, messages) = mpsc::sync_channel(256);
        let input = input.connect(
            input_port,
            "roland-piano-in",
            move |_, msg, _| {
                if msg.first() == Some(&0xf0) {
                    let _ = sender.try_send(msg.to_vec());
                }
            },
            (),
        )?;
        let output = output.connect(output_port, "roland-piano-out")?;
        Ok(Self {
            _input: input,
            output,
            messages,
            last_send: None,
            trace: std::env::var_os("ROLAND_MIDI_TRACE").is_some(),
        })
    }

    fn send(&mut self, packet: &[u8], drain: bool) -> Result<()> {
        if let Some(last) = self.last_send {
            thread::sleep(Duration::from_millis(200).saturating_sub(last.elapsed()));
        }
        if drain {
            // Limit work even if a device keeps sending frames.
            for _ in 0..256 {
                let Ok(packet) = self.messages.try_recv() else {
                    break;
                };
                if self.trace {
                    println!("< queued {packet:02x?}");
                }
            }
        }
        if self.trace {
            println!("> {packet:02x?}");
        }
        self.output.send(packet)?;
        self.last_send = Some(Instant::now());
        Ok(())
    }

    fn receive(&self, deadline: Instant) -> Result<Vec<u8>> {
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "MIDI response timed out"))?;
        let packet = self.messages.recv_timeout(left)?;
        if self.trace {
            println!("< {packet:02x?}");
        }
        Ok(packet)
    }

    fn exchange<T>(
        &mut self,
        packet: &[u8],
        mut decode: impl FnMut(&[u8]) -> Result<Option<T>>,
    ) -> Result<T> {
        self.send(packet, true)?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let response = self.receive(deadline)?;
            if let Some(value) = decode(&response)? {
                return Ok(value);
            }
        }
    }

    fn identify(&mut self) -> Result<(Identity, Fp10)> {
        let id = self.exchange(&identity_request(fp10::DEFAULT_DEVICE_ID)?, |packet| {
            Ok(Identity::decode(packet).ok())
        })?;
        let (codec, request) = fp10::setup_query(id)?;
        let mut packet = [0; 64];
        let setup = self.exchange(
            codec.encode(Message::Request(request), &mut packet)?,
            |reply| {
                Ok(matching_data(codec, reply)
                    .filter(|data| request.matches(*data))
                    .map(|_| reply.to_vec()))
            },
        )?;
        Ok((id, Fp10::identify(id, &setup)?))
    }

    fn read<T>(&mut self, piano: Fp10, read: Read<T>) -> Result<T> {
        let codec = piano.codec();
        let mut packet = [0; 64];
        self.exchange(
            codec.encode(Message::Request(read.request()), &mut packet)?,
            |response| match matching_data(codec, response) {
                Some(data) => Ok(read.response(data)?),
                None => Ok(None),
            },
        )
    }

    fn write(&mut self, piano: Fp10, write: Write) -> Result<()> {
        let mut packet = [0; 64];
        self.send(piano.codec().encode(write.message(), &mut packet)?, false)
    }

    fn verified<T: Eq>(
        &mut self,
        piano: Fp10,
        write: Write,
        read: Read<T>,
        expected: T,
    ) -> Result<()> {
        self.write(piano, write)?;
        if self.read(piano, read)? != expected {
            return Err(Error::ReadbackMismatch.into());
        }
        Ok(())
    }

    fn scope<T>(
        &mut self,
        piano: Fp10,
        dashboard: bool,
        job: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let remote = self.read(piano, fp10::read_remote())?;
        let old_mode = if dashboard {
            Some(self.read(piano, fp10::read_dashboard())?)
        } else {
            None
        };
        let change_mode = old_mode.filter(|mode| *mode != Dashboard::NOTIFICATIONS);
        let result = (|| {
            if !remote {
                self.verified(piano, fp10::set_remote(true), fp10::read_remote(), true)?;
            }
            if change_mode.is_some() {
                self.verified(
                    piano,
                    fp10::set_dashboard(Dashboard::NOTIFICATIONS),
                    fp10::read_dashboard(),
                    Dashboard::NOTIFICATIONS,
                )?;
            }
            job(self)
        })();
        let restored_mode = change_mode.map_or(Ok(()), |mode| {
            self.verified(
                piano,
                fp10::set_dashboard(mode),
                fp10::read_dashboard(),
                mode,
            )
        });
        let restored_gate = if !remote {
            self.verified(piano, fp10::set_remote(false), fp10::read_remote(), false)
        } else {
            Ok(())
        };
        combine(combine(result, restored_mode), restored_gate)
    }

    fn running(&mut self, piano: Fp10, action: RunningAction) -> Result<()> {
        let plan = action.plan(self.read(piano, fp10::read_running())?);
        if let Some(write) = plan.command() {
            self.write(piano, write)?;
        }
        plan.verify(self.read(piano, fp10::read_running())?)?;
        Ok(())
    }

    fn snapshot(&mut self, piano: Fp10) -> Result<(Playback, Settings)> {
        for _ in 0..3 {
            let playback = self.read(piano, fp10::read_playback())?;
            let settings = self.read(piano, fp10::read_settings())?;
            if playback.meter == settings.meter {
                return Ok((playback, settings));
            }
        }
        Err(Error::UnexpectedValue.into())
    }

    fn tempo(&mut self, piano: Fp10, tempo: Tempo) -> Result<()> {
        self.write(piano, fp10::set_tempo(tempo))?;
        if self.read(piano, fp10::read_playback())?.bpm != tempo.bpm() {
            return Err(Error::ReadbackMismatch.into());
        }
        Ok(())
    }

    fn meter(&mut self, piano: Fp10, meter: Meter) -> Result<()> {
        self.write(piano, fp10::set_meter(meter))?;
        if self.snapshot(piano)?.0.meter != meter {
            return Err(Error::ReadbackMismatch.into());
        }
        Ok(())
    }

    fn volume(&mut self, piano: Fp10, volume: Volume) -> Result<()> {
        self.write(piano, fp10::set_volume(volume))?;
        if self.read(piano, fp10::read_settings())?.volume != volume {
            return Err(Error::ReadbackMismatch.into());
        }
        Ok(())
    }

    fn accent(&mut self, piano: Fp10, accented: bool) -> Result<()> {
        self.write(piano, fp10::set_accent(accented))?;
        if self.read(piano, fp10::read_settings())?.accent != accented {
            return Err(Error::ReadbackMismatch.into());
        }
        Ok(())
    }

    fn sound(&mut self, piano: Fp10, sound: Sound) -> Result<()> {
        self.verified(piano, fp10::set_sound(sound), fp10::read_sound(), sound)
    }

    fn listen(&mut self, piano: Fp10, seconds: u64) -> Result<()> {
        println!("Initial state: {:?}", self.snapshot(piano)?);
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < deadline {
            let packet = match self.receive(deadline) {
                Ok(packet) => packet,
                Err(err)
                    if matches!(err.downcast_ref(), Some(mpsc::RecvTimeoutError::Timeout))
                        || matches!(err.downcast_ref::<io::Error>(), Some(e) if e.kind() == io::ErrorKind::TimedOut) =>
                {
                    break;
                }
                Err(err) => return Err(err),
            };
            if let Some(data) = matching_data(piano.codec(), &packet) {
                match Update::decode(data) {
                    Ok(update) if update != Update::default() => println!("{update:?}"),
                    Ok(_) => {}
                    Err(err) => eprintln!("update {data:?}: {err}"),
                }
            }
        }
        println!("Final state: {:?}", self.snapshot(piano)?);
        Ok(())
    }

    fn exercise(&mut self, piano: Fp10) -> Result<()> {
        let original = self.snapshot(piano)?;
        let original_tempo = Tempo::new(original.0.bpm)?;
        let original_sound = self.read(piano, fp10::read_sound())?;
        let meter = if original.0.meter == Meter::new(4, 4)? {
            Meter::new(3, 4)?
        } else {
            Meter::new(4, 4)?
        };
        let volume = Volume::new(if original.1.volume.level() == 5 { 6 } else { 5 })?;
        self.scope(piano, true, |midi| {
            let result = (|| {
                midi.running(piano, RunningAction::Stop)?;
                midi.meter(piano, meter)?;
                for bpm in [Tempo::MIN, Tempo::MAX, 121] {
                    midi.tempo(piano, Tempo::new(bpm)?)?;
                }
                for level in [Volume::new(1)?, Volume::new(10)?, volume] {
                    midi.volume(piano, level)?;
                }
                midi.accent(piano, !original.1.accent)?;
                midi.sound(piano, Sound::new(original_sound.index() ^ 1)?)?;
                midi.running(piano, RunningAction::Start)?;
                midi.running(piano, RunningAction::Start)?;
                midi.running(piano, RunningAction::Stop)?;
                midi.running(piano, RunningAction::Toggle)?;
                midi.running(piano, RunningAction::Stop)?;
                println!("Verified exercise: {:?}", midi.snapshot(piano)?);
                Ok(())
            })();
            let mut restored = midi.sound(piano, original_sound);
            restored = combine(restored, midi.accent(piano, original.1.accent));
            restored = combine(restored, midi.meter(piano, original.0.meter));
            restored = combine(restored, midi.tempo(piano, original_tempo));
            restored = combine(restored, midi.volume(piano, original.1.volume));
            let action = if original.0.running {
                RunningAction::Start
            } else {
                RunningAction::Stop
            };
            restored = combine(restored, midi.running(piano, action));
            restored = combine(
                restored,
                midi.snapshot(piano).and_then(|state| {
                    if state != original {
                        return Err(format!("expected {original:?}, restored {state:?}").into());
                    }
                    println!("Verified restored state: {state:?}");
                    Ok(())
                }),
            );
            combine(result, restored)
        })
    }
}

fn matching_data<'a>(codec: Codec<'_, 4>, packet: &'a [u8]) -> Option<Data<'a, 4>> {
    match codec.decode(packet) {
        Ok(Message::Data(data)) => Some(data),
        _ => None,
    }
}

fn combine<T>(primary: Result<T>, restoration: Result<()>) -> Result<T> {
    match (primary, restoration) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(err), Ok(())) => Err(err),
        (Ok(_), Err(err)) => Err(format!("restoration failed: {err}").into()),
        (Err(err), Err(restore)) => {
            Err(format!("{err}; restoration also failed: {restore}").into())
        }
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut midi = Midi::open()?;
    let (id, piano) = midi.identify()?;
    println!("FP-10 confirmed by identity and setup identifier: {id:?}");
    match args.as_slice() {
        [] | ["discover"] => {}
        ["status"] => println!("{:?}", midi.snapshot(piano)?),
        ["listen", seconds] => {
            let seconds = seconds.parse::<u64>()?;
            if !(1..=3600).contains(&seconds) { return Err("listen duration must be 1–3600 seconds".into()); }
            midi.scope(piano, true, |midi| midi.listen(piano, seconds))?;
        }
        ["tempo", value] => {
            let tempo = Tempo::new(value.parse()?)?;
            midi.scope(piano, false, |midi| midi.tempo(piano, tempo))?;
        }
        ["meter", value] => {
            let (n, d) = value.split_once('/').ok_or("expected N/D")?;
            let meter = Meter::new(n.parse()?, d.parse()?)?;
            midi.scope(piano, false, |midi| midi.meter(piano, meter))?;
        }
        ["volume", value] => {
            let volume = Volume::new(value.parse()?)?;
            midi.scope(piano, false, |midi| midi.volume(piano, volume))?;
        }
        [action @ ("start" | "stop" | "toggle")] => {
            let action = match *action {
                "start" => RunningAction::Start,
                "stop" => RunningAction::Stop,
                _ => RunningAction::Toggle,
            };
            midi.scope(piano, false, |midi| midi.running(piano, action))?;
        }
        ["exercise"] => midi.exercise(piano)?,
        ["accent", value @ ("on" | "off")] => {
            midi.scope(piano, false, |midi| midi.accent(piano, *value == "on"))?;
        }
        ["sound", value] => {
            let sound = Sound::new(value.parse()?)?;
            midi.scope(piano, false, |midi| midi.sound(piano, sound))?;
        }
        _ => return Err("expected discover | status | listen SECONDS | tempo BPM | meter N/D | volume LEVEL | start | stop | toggle | accent on|off | sound INDEX | exercise".into()),
    }
    Ok(())
}
