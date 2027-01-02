//! Timed reference MIDI on the recorder's existing connection.
use std::{
    collections::BTreeMap,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use pianissimo_domain::reference::{
    self, DaemonCommand, Hand, Options, Passage, Phase, State, Window,
};

use crate::{control::Observed, midi::Output};

pub const FIRST_CHANNEL: u8 = 1;
pub const LAST_CHANNEL: u8 = 3;
const COUNT_CHANNEL: u8 = LAST_CHANNEL;
const UPDATE: Duration = Duration::from_millis(25);

pub type Requests = Arc<Mutex<Option<mpsc::SyncSender<Request>>>>;

pub struct Request {
    pub command: DaemonCommand,
    pub reply: mpsc::Sender<Result<State, String>>,
    pub deadline: Instant,
}

#[derive(Default)]
pub struct History {
    open: Option<Span>,
    closed: Vec<Span>,
    recording: bool,
}

#[derive(Clone)]
struct Span {
    source: Arc<reference::Source>,
    options: Options,
    loop_number: u32,
    start: Instant,
    end: Option<Instant>,
    from: u64,
    count_in: bool,
}

impl History {
    pub fn begin(&mut self) {
        self.recording = true;
        self.closed.clear();
    }

    fn close(&mut self, at: Instant) {
        if let Some(mut span) = self.open.take() {
            if self.recording && at > span.start {
                span.end = Some(at);
                self.closed.push(span);
            }
        }
    }

    pub fn take(
        &mut self,
        start: Instant,
        end: Instant,
        exercise: Option<&pianissimo_domain::Exercise>,
    ) -> TakeReference {
        self.recording = false;
        let mut closed = std::mem::take(&mut self.closed);
        closed.extend(self.open.iter().cloned());
        let mut sources = Vec::<Arc<reference::Source>>::new();
        let windows = closed.into_iter().filter_map(|span| {
            let from = start.max(span.start);
            let to = end.min(span.end.unwrap_or(end));
            if from >= to { return None; }
            let embedded = exercise.is_some_and(|exercise| {
                exercise.id.as_deref() == Some(&span.source.exercise_id) &&
                    matches!(&exercise.content, Some(pianissimo_domain::Content::MusicXml { xml, .. }) if *xml == span.source.xml)
            });
            let source_index = (!embedded).then(|| {
                sources.iter().position(|source| Arc::ptr_eq(source, &span.source) || **source == *span.source)
                    .unwrap_or_else(|| {
                        sources.push(span.source.clone());
                        sources.len() - 1
                    })
            });
            Some(Window {
                interpretation_version: reference::INTERPRETATION_VERSION,
                exercise_id: span.source.exercise_id.clone(),
                source_index,
                loop_number: span.loop_number,
                start_us: micros(from.duration_since(start)),
                end_us: micros(to.duration_since(start)),
                reference_from_us: span.from + if span.count_in { 0 } else {
                    micros(from.duration_since(span.start)) * u64::from(span.options.speed_percent) / 100
                },
                count_in: span.count_in,
                count_in_started_us: span.count_in.then(|| {
                    if start > span.start { -(micros(start.duration_since(span.start)) as i64) }
                    else { micros(span.start.duration_since(start)) as i64 }
                }),
                options: span.options,
            })
        }).collect();
        TakeReference {
            windows,
            sources: sources
                .into_iter()
                .map(|source| (*source).clone())
                .collect(),
        }
    }
}

#[derive(Default)]
pub struct TakeReference {
    pub windows: Vec<Window>,
    pub sources: Vec<reference::Source>,
}

fn micros(duration: Duration) -> u64 {
    duration.as_micros() as u64
}

fn channel(hand: Hand) -> u8 {
    match hand {
        Hand::Right => FIRST_CHANNEL,
        Hand::Left => FIRST_CHANNEL + 1,
    }
}

#[derive(Clone, Copy)]
enum Message {
    Off,
    Pedal(bool),
    On(u8),
}

#[derive(Clone, Copy)]
struct Event {
    at: u64,
    channel: u8,
    pitch: u8,
    message: Message,
}

impl Event {
    fn key(&self) -> (u64, u8) {
        (
            self.at,
            match self.message {
                Message::Off => 0,
                Message::Pedal(_) => 1,
                Message::On(_) => 2,
            },
        )
    }
}

type SendMidi<'a> = &'a mut dyn FnMut(&[u8]) -> Result<(), String>;

struct Player {
    state: State,
    passage: Option<Passage>,
    source: Option<Arc<reference::Source>>,
    events: Vec<Event>,
    cursor: usize,
    epoch: Instant,
    from: u64,
    clicks: Vec<Event>,
    click_cursor: usize,
    count_end: Instant,
    pressed: BTreeMap<(u8, u8), usize>,
    pedals: [bool; 3],
}

impl Player {
    fn new(now: Instant) -> Self {
        Self {
            state: State::default(),
            passage: None,
            source: None,
            events: vec![],
            cursor: 0,
            epoch: now,
            from: 0,
            clicks: vec![],
            click_cursor: 0,
            count_end: now,
            pressed: BTreeMap::new(),
            pedals: [false; 3],
        }
    }

    fn options(&self) -> &Options {
        self.state
            .options
            .as_ref()
            .expect("active reference has options")
    }

    fn scaled(&self, us: u64) -> Duration {
        Duration::from_micros(us * 100 / u64::from(self.options().speed_percent))
    }

    fn due(&self, at: u64) -> Instant {
        self.epoch + self.scaled(at.saturating_sub(self.from))
    }

    fn position(&self, now: Instant) -> u64 {
        (self.from
            + micros(now.saturating_duration_since(self.epoch))
                * u64::from(self.options().speed_percent)
                / 100)
            .min(self.state.duration_us)
    }

    fn locate(&mut self, position: u64) {
        self.state.position_us = position;
        if let Some(passage) = &self.passage {
            let index = passage
                .order
                .partition_point(|measure| measure.end_us <= position)
                .min(passage.order.len() - 1);
            self.state.measure = Some(passage.order[index].source);
            self.state.occurrence = Some(index);
        }
    }

    fn send(&mut self, event: Event, send: SendMidi) -> Result<(), String> {
        let channel = event.channel;
        let pitch = event.pitch;
        match event.message {
            Message::On(velocity) => {
                let keys = self.pressed.entry((channel, pitch)).or_default();
                if *keys != 0 {
                    send(&[0x80 | channel, pitch, 0])?;
                }
                // Track before sending so an output error still triggers cleanup.
                *keys += 1;
                send(&[0x90 | channel, pitch, velocity])
            }
            Message::Off => {
                if let Some(keys) = self.pressed.get_mut(&(channel, pitch)) {
                    if *keys > 1 {
                        *keys -= 1;
                    } else {
                        send(&[0x80 | channel, pitch, 0])?;
                        self.pressed.remove(&(channel, pitch));
                    }
                }
                Ok(())
            }
            Message::Pedal(down) => {
                let pedal = &mut self.pedals[(channel - FIRST_CHANNEL) as usize];
                if down {
                    *pedal = true;
                }
                send(&[0xb0 | channel, 64, if down { 127 } else { 0 }])?;
                *pedal = down;
                Ok(())
            }
        }
    }

    fn silence(&mut self, send: SendMidi) {
        for ((channel, pitch), _) in std::mem::take(&mut self.pressed) {
            let _ = send(&[0x80 | channel, pitch, 0]);
        }
        for (index, down) in self.pedals.iter_mut().enumerate() {
            if std::mem::take(down) {
                let _ = send(&[0xb0 | (FIRST_CHANNEL + index as u8), 64, 0]);
            }
        }
    }

    fn publish_span(&self, at: Instant, count_in: bool, history: &Mutex<History>) {
        let mut history = history.lock().unwrap();
        history.close(at);
        history.open = Some(Span {
            source: self.source.as_ref().unwrap().clone(),
            options: self.options().clone(),
            loop_number: self.state.loop_number,
            start: at,
            end: None,
            from: self.from,
            count_in,
        });
    }

    fn begin(
        &mut self,
        at: Instant,
        from: u64,
        count_in: bool,
        history: &Mutex<History>,
        send: SendMidi,
    ) -> Result<(), String> {
        self.epoch = at;
        self.from = from;
        self.locate(from);
        self.clicks.clear();
        self.click_cursor = 0;
        if count_in {
            let passage = self.passage.as_ref().unwrap();
            let measure = &passage.order[self.state.occurrence.unwrap()];
            let beat = measure.beat_us;
            let beats = measure.beats;
            self.count_end = at + self.scaled(beat * u64::from(beats));
            if self.options().volume_percent > 0 {
                for index in 0..beats {
                    let pitch = if index == 0 { 84 } else { 79 };
                    let position = beat * u64::from(index);
                    let velocity = if index == 0 { 55 } else { 40 };
                    self.clicks.push(Event {
                        at: position,
                        channel: COUNT_CHANNEL,
                        pitch,
                        message: Message::On(self.velocity(velocity)),
                    });
                    self.clicks.push(Event {
                        at: position + (beat / 3).min(45_000),
                        channel: COUNT_CHANNEL,
                        pitch,
                        message: Message::Off,
                    });
                }
            }
            self.state.phase = Phase::CountIn;
            self.publish_span(at, true, history);
        } else {
            self.state.phase = Phase::Playing;
            self.publish_span(at, false, history);
            self.cursor = self.events.partition_point(|event| event.at < from);
            // Chase pedal and tied/sustained keys still held at the seek point.
            let passage = self.passage.as_ref().unwrap();
            let mut chase = Vec::new();
            if self.options().volume_percent > 0 {
                for hand in [Hand::Left, Hand::Right] {
                    if !hand.enabled(self.options().hands) {
                        continue;
                    }
                    if passage
                        .pedals
                        .iter()
                        .rev()
                        .find(|pedal| pedal.hand == hand && pedal.at_us < from)
                        .is_some_and(|pedal| pedal.down)
                    {
                        chase.push(Event {
                            at: from,
                            channel: channel(hand),
                            pitch: 0,
                            message: Message::Pedal(true),
                        });
                    }
                }
                for note in &passage.notes {
                    if note.hand.enabled(self.options().hands)
                        && note.start_us < from
                        && from < note.end_us
                    {
                        chase.push(Event {
                            at: from,
                            channel: channel(note.hand),
                            pitch: note.pitch,
                            message: Message::On(self.velocity(note.velocity)),
                        });
                    }
                }
            }
            for event in chase {
                self.send(event, send)?;
            }
        }
        Ok(())
    }

    fn velocity(&self, score_velocity: u8) -> u8 {
        ((u16::from(score_velocity) * u16::from(self.options().volume_percent) + 50) / 100).max(1)
            as u8
    }

    fn rebuild(&mut self) {
        self.events.clear();
        let options = self.state.options.as_ref().unwrap();
        if options.volume_percent == 0 {
            return;
        }
        let passage = self.passage.as_ref().unwrap();
        for note in &passage.notes {
            if !note.hand.enabled(options.hands) {
                continue;
            }
            let channel = channel(note.hand);
            let velocity = ((u16::from(note.velocity) * u16::from(options.volume_percent) + 50)
                / 100)
                .max(1) as u8;
            self.events.extend([
                Event {
                    at: note.start_us,
                    channel,
                    pitch: note.pitch,
                    message: Message::On(velocity),
                },
                Event {
                    at: note.end_us,
                    channel,
                    pitch: note.pitch,
                    message: Message::Off,
                },
            ]);
        }
        self.events.extend(
            passage
                .pedals
                .iter()
                .filter(|pedal| pedal.hand.enabled(options.hands))
                .map(|pedal| Event {
                    at: pedal.at_us,
                    channel: channel(pedal.hand),
                    pitch: 0,
                    message: Message::Pedal(pedal.down),
                }),
        );
        self.events.sort_by_key(Event::key);
    }

    fn stop(&mut self, now: Instant, history: &Mutex<History>, send: SendMidi) {
        history.lock().unwrap().close(now);
        self.silence(send);
        self.state = State::default();
        self.passage = None;
        self.source = None;
        self.events.clear();
    }

    fn command(
        &mut self,
        command: DaemonCommand,
        history: &Mutex<History>,
        send: SendMidi,
    ) -> Result<(), String> {
        match command {
            DaemonCommand::Play {
                exercise_id,
                xml,
                options,
            } => {
                options.validate()?;
                self.stop(Instant::now(), history, send);
                let reference = reference::interpret(&xml, options.fallback_bpm)?;
                if reference.numeric_tempo.is_none() && options.fallback_bpm.is_none() {
                    return Err("Choose the starting quarter-note BPM for this score.".into());
                }
                let passage = reference.passage(options.first, options.last)?;
                self.state.duration_us = passage.duration_us;
                self.state.exercise_id = Some(exercise_id.clone());
                self.source = Some(Arc::new(reference::Source { exercise_id, xml }));
                let count_in = options.count_in;
                self.state.options = Some(options);
                self.passage = Some(passage);
                self.rebuild();
                self.begin(Instant::now(), 0, count_in, history, send)
            }
            DaemonCommand::Pause if self.state.active() => {
                let now = Instant::now();
                if self.state.phase == Phase::Playing {
                    self.locate(self.position(now));
                }
                history.lock().unwrap().close(now);
                self.silence(send);
                self.state.phase = Phase::Paused;
                Ok(())
            }
            DaemonCommand::Resume if self.state.phase == Phase::Paused => {
                self.begin(Instant::now(), self.state.position_us, false, history, send)
            }
            DaemonCommand::Stop => {
                self.stop(Instant::now(), history, send);
                Ok(())
            }
            DaemonCommand::Configure {
                exercise_id,
                speed_percent,
                volume_percent,
                hands,
                looping,
                count_in,
            } if self.state.exercise_id.as_deref() == Some(&exercise_id) => {
                let options = Options {
                    speed_percent,
                    volume_percent,
                    hands,
                    looping,
                    count_in,
                    ..self.options().clone()
                };
                options.validate()?;
                if self.options() == &options {
                    return Ok(());
                }
                let now = Instant::now();
                let active = self.state.active();
                let counting = self.state.phase == Phase::CountIn;
                let position = if self.state.phase == Phase::Playing {
                    self.position(now)
                } else {
                    self.state.position_us
                };
                self.silence(send);
                self.state.options = Some(options);
                self.rebuild();
                if active {
                    self.begin(now, position, counting && count_in, history, send)?;
                }
                Ok(())
            }
            DaemonCommand::Seek { measure } => {
                let passage = self
                    .passage
                    .as_ref()
                    .ok_or("Start reference playback first.")?;
                let position = passage
                    .order
                    .iter()
                    .find(|entry| entry.source == measure)
                    .ok_or("This measure is outside the selected performance.")?
                    .start_us;
                let now = Instant::now();
                self.silence(send);
                if self.state.active() {
                    self.begin(now, position, false, history, send)
                } else {
                    self.locate(position);
                    Ok(())
                }
            }
            _ => Err("The playback state has changed.".into()),
        }
    }

    fn tick(
        &mut self,
        now: Instant,
        history: &Mutex<History>,
        send: SendMidi,
    ) -> Result<(), String> {
        if self.state.phase == Phase::CountIn {
            while let Some(event) = self
                .clicks
                .get(self.click_cursor)
                .copied()
                .filter(|event| self.epoch + self.scaled(event.at) <= now)
            {
                self.send(event, send)?;
                self.click_cursor += 1;
            }
            if now < self.count_end {
                return Ok(());
            }
            self.silence(send);
            self.begin(self.count_end, self.from, false, history, send)?;
        }
        if self.state.phase != Phase::Playing {
            return Ok(());
        }
        while let Some(event) = self
            .events
            .get(self.cursor)
            .copied()
            .filter(|event| self.due(event.at) <= now)
        {
            self.send(event, send)?;
            self.cursor += 1;
        }
        let position = self.position(now);
        self.locate(position);
        if position == self.state.duration_us {
            let end = self.due(self.state.duration_us);
            if self.options().looping {
                self.silence(send);
                self.state.loop_number = self.state.loop_number.saturating_add(1);
                self.begin(end, 0, self.options().count_in, history, send)?;
            } else {
                self.stop(end, history, send);
            }
        }
        Ok(())
    }

    fn wait(&self, now: Instant) -> Duration {
        let next = match self.state.phase {
            Phase::Playing => Some(
                self.due(
                    self.events
                        .get(self.cursor)
                        .map_or(self.state.duration_us, |event| event.at),
                ),
            ),
            Phase::CountIn => Some(
                self.clicks
                    .get(self.click_cursor)
                    .map_or(self.count_end, |event| self.epoch + self.scaled(event.at)),
            ),
            _ => None,
        };
        next.map_or(UPDATE, |next| {
            next.saturating_duration_since(now).min(UPDATE)
        })
    }
}

pub fn start(
    output: Output,
    observed: Observed,
    history: Arc<Mutex<History>>,
    requests: &Requests,
) -> std::io::Result<thread::JoinHandle<()>> {
    let (sender, receiver) = mpsc::sync_channel::<Request>(1);
    let worker = thread::Builder::new()
        .name("pianissimo-reference".into())
        .spawn(move || {
            let mut player = Player::new(Instant::now());
            let mut send = |bytes: &[u8]| output.reference(bytes);
            // The instrument may have stayed powered while the USB cable was out.
            for channel in FIRST_CHANNEL..=LAST_CHANNEL {
                for controller in [64, 123, 120] {
                    let _ = send(&[0xb0 | channel, controller, 0]);
                }
            }
            loop {
                let panel_click = player.state.active()
                    && observed
                        .lock()
                        .unwrap()
                        .piano
                        .metronome()
                        .is_some_and(|click| click.running);
                let result = if panel_click {
                    Err("Reference stopped because the piano metronome was started.".into())
                } else {
                    player.tick(Instant::now(), &history, &mut send)
                };
                if let Err(error) = result {
                    player.stop(Instant::now(), &history, &mut send);
                    player.state.error = Some(error);
                }
                {
                    let mut observed = observed.lock().unwrap();
                    observed.reference = player.state.clone();
                }
                match receiver.recv_timeout(player.wait(Instant::now())) {
                    Ok(request) if Instant::now() < request.deadline => {
                        let result = player.command(request.command, &history, &mut send);
                        if let Err(error) = &result {
                            if error.starts_with("MIDI send failed") {
                                player.stop(Instant::now(), &history, &mut send);
                                player.state.error = Some(error.clone());
                            }
                        }
                        observed.lock().unwrap().reference = player.state.clone();
                        let _ = request.reply.send(result.map(|()| player.state.clone()));
                    }
                    Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            player.stop(Instant::now(), &history, &mut send);
            observed.lock().unwrap().reference = player.state;
        })?;
    *requests.lock().unwrap() = Some(sender);
    Ok(worker)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pianissimo_domain::Hands;

    const SCORE: &str = include_str!("../tests/fixtures/reference-performance.musicxml");

    fn options() -> Options {
        Options {
            first: 0,
            last: 1,
            fallback_bpm: None,
            speed_percent: 50,
            volume_percent: 50,
            hands: Hands::Left,
            looping: true,
            count_in: false,
        }
    }

    fn setup(now: Instant, opts: Options) -> Player {
        let mut player = Player::new(now);
        let passage = reference::interpret(SCORE, None)
            .unwrap()
            .passage(opts.first, opts.last)
            .unwrap();
        player.state.duration_us = passage.duration_us;
        player.state.exercise_id = Some("duet".into());
        player.source = Some(Arc::new(reference::Source {
            exercise_id: "duet".into(),
            xml: SCORE.into(),
        }));
        player.state.options = Some(opts);
        player.passage = Some(passage);
        player.rebuild();
        player
    }

    #[test]
    fn schedules_selected_hand_at_half_speed_and_loops_on_the_original_clock() {
        let now = Instant::now();
        let history = Mutex::new(History::default());
        history.lock().unwrap().begin();
        let mut player = setup(now, options());
        let mut midi = Vec::new();
        let collect = |midi: &mut Vec<Vec<u8>>, bytes: &[u8]| {
            midi.push(bytes.to_vec());
            Ok(())
        };
        player
            .begin(now, 0, false, &history, &mut |b| collect(&mut midi, b))
            .unwrap();
        player
            .tick(now, &history, &mut |b| collect(&mut midi, b))
            .unwrap();
        assert_eq!(midi, [vec![0xb2, 64, 127], vec![0x92, 50, 26]]);
        midi.clear();
        player
            .tick(now + Duration::from_micros(4_999_999), &history, &mut |b| {
                collect(&mut midi, b)
            })
            .unwrap();
        assert!(midi.is_empty());
        player
            .tick(now + Duration::from_secs(5), &history, &mut |b| {
                collect(&mut midi, b)
            })
            .unwrap();
        assert!(midi.contains(&vec![0x82, 50, 0]));
        assert!(midi.contains(&vec![0x92, 43, 26]));
        player
            .tick(now + Duration::from_millis(9005), &history, &mut |b| {
                collect(&mut midi, b)
            })
            .unwrap();
        assert_eq!(player.epoch, now + Duration::from_secs(9));
        assert_eq!(player.state.loop_number, 1);
        let windows = history.lock().unwrap().take(
            now + Duration::from_secs(1),
            now + Duration::from_secs(10),
            None,
        );
        assert_eq!(windows.sources.len(), 1);
        let windows = windows.windows;
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].reference_from_us, 500_000);
        assert_eq!(windows[0].end_us, 8_000_000);
        assert_eq!(windows[1].start_us, 8_000_000);
    }

    #[test]
    fn count_in_seek_and_interruption_release_keys_and_pedal() {
        let now = Instant::now();
        let history = Mutex::new(History::default());
        let mut player = setup(
            now,
            Options {
                speed_percent: 100,
                ..options()
            },
        );
        let mut midi = Vec::new();
        let collect = |midi: &mut Vec<Vec<u8>>, bytes: &[u8]| {
            midi.push(bytes.to_vec());
            Ok(())
        };
        player
            .begin(now, 0, true, &history, &mut |b| collect(&mut midi, b))
            .unwrap();
        player
            .tick(now, &history, &mut |b| collect(&mut midi, b))
            .unwrap();
        assert_eq!(midi, [vec![0x93, 84, 28]]);
        player
            .command(DaemonCommand::Seek { measure: 1 }, &history, &mut |b| {
                collect(&mut midi, b)
            })
            .unwrap();
        assert_eq!(
            midi[1..],
            [vec![0x83, 84, 0], vec![0xb2, 64, 127], vec![0x92, 50, 26]]
        );
        player
            .command(DaemonCommand::Pause, &history, &mut |b| {
                collect(&mut midi, b)
            })
            .unwrap();
        assert_eq!(midi[4..], [vec![0x82, 50, 0], vec![0xb2, 64, 0]]);
        assert_eq!(player.state.phase, Phase::Paused);
        assert!(player.pressed.is_empty());
        player.stop(Instant::now(), &history, &mut |b| collect(&mut midi, b));
        assert_eq!(player.state, State::default());
    }
}
