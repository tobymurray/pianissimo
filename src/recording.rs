use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use jiff::{Timestamp, ZonedDateTime};
use midly::{
    num::{u14, u15, u24, u28, u4},
    Format, Header, MetaMessage, MidiMessage, PitchBend, Smf, Timing, TrackEvent, TrackEventKind,
};

use crate::{
    log,
    metronome_log::{self, Observations},
};
use pianissimo_domain::{
    normalize_comment, RecorderReleases, RecordingId, TakeMetadata, TakePractice, MIDI_TICK_US,
    TAKE_SCHEMA_VERSION,
};

pub struct Take {
    pub start: Instant,
    pub start_wall: ZonedDateTime,
    pub stop: Instant,
    pub reference: crate::reference_playback::TakeReference,
    events: Vec<Event>,
    pedals_at_start: BTreeMap<u8, u8>,
    released: RecorderReleases,
}

// ---- Standard MIDI File timing -------------------------------------------
// The tempo event is fixed at 120 bpm and only sets the length of a tick. A
// fine tick keeps rounding far below MIDI's own transmission time (about 1 ms
// for a note at the standard serial rate).
const TEMPO_US_PER_BEAT: u32 = 500_000;
const TICKS_PER_BEAT: u16 = (TEMPO_US_PER_BEAT / MIDI_TICK_US) as u16;
const MAX_DELTA: u32 = (1 << 28) - 1;

/// Damper, sostenuto, and soft pedal: the pedal controllers the FP-10 transmits.
const PEDALS: [u8; 3] = [64, 66, 67];

/// A captured MIDI event: when it happened plus the parsed channel message.
struct Event {
    at: Instant,
    channel: u8,
    msg: MidiMessage,
}

/// Parse a raw MIDI channel message into (channel, MidiMessage).
/// Returns None for system/realtime messages we don't record.
pub fn parse(data: &[u8]) -> Option<(u8, MidiMessage)> {
    if data.is_empty() || data[0] < 0x80 || data[0] >= 0xF0 {
        return None; // need a channel-voice status byte
    }
    let status = data[0] & 0xF0;
    let channel = data[0] & 0x0F;
    let d1 = data.get(1).copied().unwrap_or(0) & 0x7F;
    let d2 = data.get(2).copied().unwrap_or(0) & 0x7F;
    let msg = match status {
        0x80 => MidiMessage::NoteOff {
            key: d1.into(),
            vel: d2.into(),
        },
        0x90 => MidiMessage::NoteOn {
            key: d1.into(),
            vel: d2.into(),
        },
        0xA0 => MidiMessage::Aftertouch {
            key: d1.into(),
            vel: d2.into(),
        },
        0xB0 => MidiMessage::Controller {
            controller: d1.into(),
            value: d2.into(),
        },
        0xC0 => MidiMessage::ProgramChange { program: d1.into() },
        0xD0 => MidiMessage::ChannelAftertouch { vel: d1.into() },
        0xE0 => MidiMessage::PitchBend {
            bend: PitchBend(u14::from(((d2 as u16) << 7) | d1 as u16)),
        },
        _ => return None,
    };
    Some((channel, msg))
}

/// note-on with non-zero velocity (note-on vel 0 counts as note-off)
fn is_note_on(msg: &MidiMessage) -> bool {
    matches!(msg, MidiMessage::NoteOn { vel, .. } if vel.as_int() > 0)
}
fn is_note_off(msg: &MidiMessage) -> bool {
    matches!(msg, MidiMessage::NoteOff { .. })
        || matches!(msg, MidiMessage::NoteOn { vel, .. } if vel.as_int() == 0)
}
fn note_of(msg: &MidiMessage) -> Option<u8> {
    match msg {
        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => Some(key.as_int()),
        _ => None,
    }
}

/// Result of polling the gesture timer.
pub enum Toggle {
    None,
    Started,
    /// Stopped with a recording to write (wall-clock start + events).
    Stopped(Box<Take>),
    /// Stopped, but nothing musical was captured.
    StoppedEmpty,
    /// Delete-last gesture fired (handled by the caller against its last-saved file).
    Delete,
}

pub struct Recorder {
    low_note: u8,
    high_note: u8,
    hold: Duration,
    recording: bool,
    events: Vec<Event>,
    rec_start: Instant,
    rec_start_wall: ZonedDateTime,
    held: BTreeSet<(u8, u8)>, // (channel, note) currently down (excludes the toggle key)
    pedals: BTreeMap<(u8, u8), u8>, // (channel, controller) currently down, with its value
    low_since: Option<Instant>, // when the record-toggle key went down, if it's down
    low_blocked: bool,        // another note arrived -> not a gesture
    pedals_at_start: BTreeMap<u8, u8>,
    low_buf: Option<Event>,      // buffered toggle-key note-on while recording
    high_since: Option<Instant>, // when the delete key went down, if it's down
    high_blocked: bool,          // another note arrived -> not a gesture
}

impl Recorder {
    pub fn new(low_note: u8, high_note: u8, hold: Duration) -> Self {
        Recorder {
            low_note,
            high_note,
            hold,
            recording: false,
            events: Vec::new(),
            rec_start: Instant::now(),
            rec_start_wall: ZonedDateTime::now(),
            held: BTreeSet::new(),
            pedals: BTreeMap::new(),
            low_since: None,
            low_blocked: false,
            pedals_at_start: BTreeMap::new(),
            low_buf: None,
            high_since: None,
            high_blocked: false,
        }
    }

    /// Handle one incoming message (called from the MIDI input thread).
    pub fn handle(&mut self, at: Instant, channel: u8, msg: MidiMessage) {
        let note = note_of(&msg);

        // --- record-toggle key: buffered so the trigger is never recorded ---
        if note == Some(self.low_note) {
            if is_note_on(&msg) {
                // Don't record yet -- this might be the start of a gesture.
                self.low_since = Some(at);
                self.low_blocked = false;
                self.low_buf = Some(Event { at, channel, msg });
                self.high_blocked = true; // low key down -> high key isn't "alone"
            } else if is_note_off(&msg) {
                if self.low_since.is_some() && self.recording {
                    // Released before completing the gesture -> a real note.
                    if let Some(on) = self.low_buf.take() {
                        self.events.push(on);
                    }
                    self.events.push(Event { at, channel, msg });
                }
                self.low_since = None;
                self.low_buf = None;
            }
            return;
        }

        // --- delete-last key: only acts when idle; a normal note while recording ---
        if note == Some(self.high_note) {
            if is_note_on(&msg) {
                self.high_since = Some(at);
                self.high_blocked = false;
                self.low_blocked = true; // high key down -> low key isn't "alone"
                if self.recording {
                    self.held.insert((channel, self.high_note));
                    self.events.push(Event { at, channel, msg });
                }
            } else if is_note_off(&msg) {
                self.high_since = None;
                if self.recording {
                    self.held.remove(&(channel, self.high_note));
                    self.events.push(Event { at, channel, msg });
                }
            }
            return;
        }

        // --- any other note or message: cancels both pending gestures ---
        if is_note_on(&msg) {
            self.low_blocked = true;
            self.high_blocked = true;
            if let Some(n) = note {
                self.held.insert((channel, n));
            }
        } else if is_note_off(&msg) {
            if let Some(n) = note {
                self.held.remove(&(channel, n));
            }
        } else if let MidiMessage::Controller { controller, value } = msg {
            // Tracked while idle too, so a take knows which pedals it began with.
            if PEDALS.contains(&controller.as_int()) {
                let pedal = (channel, controller.as_int());
                if value.as_int() == 0 {
                    self.pedals.remove(&pedal);
                } else {
                    self.pedals.insert(pedal, value.as_int());
                }
            }
        }
        if self.recording {
            self.events.push(Event { at, channel, msg });
        }
    }

    /// Check whether a hold gesture has completed; act on it if so.
    pub fn poll_gesture(&mut self, now: Instant) -> Toggle {
        // Record-toggle (lowest key).
        if matches!(self.low_since, Some(t) if !self.low_blocked && now.saturating_duration_since(t) >= self.hold)
        {
            self.low_since = None;
            self.low_buf = None;
            return if self.recording {
                self.stop(now)
            } else {
                self.start(now);
                Toggle::Started
            };
        }
        // Delete-last (highest key) -- only when idle.
        if !self.recording
            && matches!(self.high_since, Some(t) if !self.high_blocked && now.saturating_duration_since(t) >= self.hold)
        {
            self.high_since = None;
            return Toggle::Delete;
        }
        Toggle::None
    }

    pub fn start_capture(&mut self, now: Instant) -> Result<Toggle, String> {
        if self.recording {
            return Err("The piano is already recording.".into());
        }
        self.low_since = None;
        self.low_buf = None;
        self.high_since = None;
        self.start(now);
        Ok(Toggle::Started)
    }

    fn start(&mut self, now: Instant) {
        self.recording = true;
        self.events.clear();
        self.held.clear();
        self.pedals_at_start = self
            .pedals
            .iter()
            .map(|((_, controller), value)| (*controller, *value))
            .collect();
        self.rec_start = now;
        self.rec_start_wall = ZonedDateTime::now();
        log("recording STARTED");
    }

    pub fn stop(&mut self, now: Instant) -> Toggle {
        if !self.recording {
            return Toggle::None;
        }
        // The gesture consumes its own key press, so a buffered one is a real note.
        if let Some(on) = self.low_buf.take() {
            self.held.insert((on.channel, self.low_note));
            self.events.push(on);
            self.low_since = None;
        }
        // Release whatever is still down so playback has no hanging notes. These
        // events happen now rather than at the last played one, and the metadata
        // names them because the pianist didn't play them.
        let mut released = RecorderReleases::default();
        for &(channel, note) in &self.held {
            released.notes.push(note);
            self.events.push(Event {
                at: now,
                channel,
                msg: MidiMessage::NoteOff {
                    key: note.into(),
                    vel: 0.into(),
                },
            });
        }
        for &(channel, controller) in self.pedals.keys() {
            released.pedals.push(controller);
            self.events.push(Event {
                at: now,
                channel,
                msg: MidiMessage::Controller {
                    controller: controller.into(),
                    value: 0.into(),
                },
            });
        }
        self.held.clear();
        self.recording = false;

        let has_music = self.events.iter().any(|e| is_note_on(&e.msg));
        if !has_music {
            log("recording STOPPED (empty, nothing saved)");
            self.events.clear();
            return Toggle::StoppedEmpty;
        }
        Toggle::Stopped(Box::new(Take {
            start: self.rec_start,
            start_wall: self.rec_start_wall.clone(),
            stop: now,
            reference: Default::default(),
            events: std::mem::take(&mut self.events),
            pedals_at_start: std::mem::take(&mut self.pedals_at_start),
            released,
        }))
    }
}

/// Write captured events and their metadata to the date-organised library.
/// Returns the path of the MIDI file.
pub fn save(
    rec_dir: &Path,
    mut take: Take,
    observations: &Observations,
    practice: Option<&TakePractice>,
) -> std::io::Result<PathBuf> {
    let start_wall = take.start_wall.datetime();
    let mut events = std::mem::take(&mut take.events);
    events.sort_by_key(|e| e.at); // stable order by capture time

    // Trim leading silence but keep a pedal pressed before the first note in place.
    let midi_zero = events.first().map_or(take.start, |e| e.at);
    let name = format!("FP-10 {}", start_wall.strftime("%Y-%m-%d %H:%M:%S")).into_bytes();
    let track = midi_track(&events, midi_zero, &name);
    let smf = Smf {
        header: Header::new(
            Format::SingleTrack,
            Timing::Metrical(u15::from(TICKS_PER_BEAT)),
        ),
        tracks: vec![track],
    };

    let folder = rec_dir
        .join(start_wall.strftime("%Y").to_string())
        .join(start_wall.strftime("%Y-%m-%d").to_string());
    std::fs::create_dir_all(&folder)?;
    let stem = start_wall.strftime("%Y-%m-%d_%H-%M-%S").to_string();
    let (take_id, staging, mut file) = (0..)
        .find_map(|suffix| {
            let id = if suffix == 0 {
                stem.clone()
            } else {
                format!("{stem}-{suffix}")
            };
            let id = match practice.map(TakePractice::link) {
                Some(link) => format!("{id}__{}__{}", link.lesson_id, link.exercise_id),
                None => id,
            };
            // Discarded takes keep their ID, so it never names two recordings.
            for library in [&folder, &rec_dir.join(".trash")] {
                let path = library.join(format!("{id}.mid"));
                if path.exists() || path.with_extension("json").exists() {
                    return None;
                }
            }
            let staging = staging_path(&folder, &id, "mid");
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staging)
            {
                Ok(file) => Some(Ok((id, staging, file))),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(e) => Some(Err(e)),
            }
        })
        .unwrap()?;

    let path = folder.join(format!("{take_id}.mid"));
    let sidecar = path.with_extension("json");
    let elapsed_us = micros(take.start, take.stop);
    let started_at = take.start_wall.timestamp().as_microsecond();
    let metadata = TakeMetadata {
        schema_version: TAKE_SCHEMA_VERSION,
        session_id: practice.map(|practice| practice.session_id.clone()),
        take_id,
        take_number: practice.map(|practice| practice.take_number),
        lesson_id: practice.map(|practice| practice.lesson_id.clone()),
        lesson_title: practice.map(|practice| practice.lesson_title.clone()),
        exercise: practice.map(|practice| practice.exercise.clone()),
        recording_started_at: utc(started_at),
        // Follows the monotonic clock, so setting the system time during a
        // take cannot make it disagree with the elapsed time.
        recording_stopped_at: utc(started_at + elapsed_us as i64),
        elapsed_us,
        student_comments: None,
        completed_repetitions: practice.and_then(TakePractice::completed_repetitions),
        progress_at_start: practice.map(|practice| practice.at_start.clone()),
        progress_at_stop: practice.map(|practice| practice.at_stop.clone()),
        timing: metronome_log::TIMING,
        midi_zero_offset_us: micros(take.start, midi_zero),
        midi_tick_us: MIDI_TICK_US,
        pedals_at_start: take.pedals_at_start,
        released_by_recorder: take.released,
        metronome_at_start: observations.at_start(take.start),
        metronome_changes: observations.changes(take.start),
        metronome_beats_us: None,
        reference: take.reference.windows,
        reference_sources: take.reference.sources,
    };
    let result = (|| {
        smf.write_std(&mut file)?;
        // A performance is worth keeping even if its metadata cannot be written.
        if let Err(e) = write_metadata(&sidecar, &metadata) {
            log(&format!("take metadata write failed: {e}"));
        }
        std::fs::rename(&staging, &path)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(staging);
        let _ = std::fs::remove_file(sidecar);
        return Err(e);
    }
    Ok(path)
}

fn utc(microseconds: i64) -> String {
    let time = Timestamp::from_microsecond(microseconds).unwrap_or(Timestamp::MAX);
    format!("{time:.6}")
}

fn micros(from: Instant, to: Instant) -> u64 {
    to.saturating_duration_since(from).as_micros() as u64
}

fn midi_track<'a>(events: &[Event], zero: Instant, name: &'a [u8]) -> Vec<TrackEvent<'a>> {
    let meta = |delta: u32, message| TrackEvent {
        delta: u28::from(delta),
        kind: TrackEventKind::Meta(message),
    };
    let mut track = Vec::with_capacity(events.len() + 3);
    track.push(meta(0, MetaMessage::Tempo(u24::from(TEMPO_US_PER_BEAT))));
    track.push(meta(0, MetaMessage::TrackName(name)));
    let tick_us = u64::from(MIDI_TICK_US);
    let mut previous = 0;
    for e in events {
        // Round the absolute time so errors never accumulate.
        let tick = (micros(zero, e.at) + tick_us / 2) / tick_us;
        let mut delta = tick - previous;
        previous = tick;
        while delta > u64::from(MAX_DELTA) {
            // One delta holds under four hours. Bridge a longer pause with empty text.
            track.push(meta(MAX_DELTA, MetaMessage::Text(b"")));
            delta -= u64::from(MAX_DELTA);
        }
        track.push(TrackEvent {
            delta: u28::from(delta as u32),
            kind: TrackEventKind::Midi {
                channel: u4::from(e.channel),
                message: e.msg,
            },
        });
    }
    track.push(meta(0, MetaMessage::EndOfTrack));
    track
}

fn staging_path(folder: &Path, take_id: &str, extension: &str) -> PathBuf {
    folder.join(format!(".pianissimo-{take_id}.{extension}.tmp"))
}

/// Replaces a metadata file in one step, so readers never see a partial one.
fn write_metadata(target: &Path, metadata: &TakeMetadata) -> std::io::Result<()> {
    let folder = target.parent().unwrap_or(Path::new("."));
    let staging = staging_path(folder, &metadata.take_id, "json");
    let result = (|| {
        serde_json::to_writer_pretty(std::fs::File::create(&staging)?, metadata)?;
        std::fs::rename(&staging, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(staging);
    }
    result
}

/// Replaces the student's comment in the metadata of a published take.
pub fn set_comment(rec_dir: &Path, id: &str, comment: &str) -> Result<(), String> {
    let date = RecordingId::parse(id).ok_or("Invalid take ID.")?.date();
    let path = rec_dir
        .join(&date[..4])
        .join(date)
        .join(format!("{id}.json"));
    if !path.with_extension("mid").is_file() || !path.is_file() {
        return Err("That take has no metadata to hold a comment.".into());
    }
    let mut metadata: TakeMetadata = std::fs::read(&path)
        .map_err(|e| e.to_string())
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        .map_err(|e| format!("Could not read the take metadata: {e}"))?;
    metadata.student_comments = normalize_comment(comment);
    write_metadata(&path, &metadata).map_err(|e| format!("Could not save the comment: {e}"))
}

/// Move a recording into `<rec_dir>/.trash/` (recoverable). Returns the new path.
pub fn trash_file(rec_dir: &Path, path: &Path) -> std::io::Result<PathBuf> {
    let trash = rec_dir.join(".trash");
    std::fs::create_dir_all(&trash)?;
    let name = path
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("recording.mid"));
    let mut dest = trash.join(name);
    let stem = dest.file_stem().unwrap().to_string_lossy().into_owned();
    let mut suffix = 1;
    while dest.exists() || dest.with_extension("json").exists() {
        dest = trash.join(format!("{stem}-{suffix}.mid"));
        suffix += 1;
    }
    let sidecar = path.with_extension("json");
    let dest_sidecar = dest.with_extension("json");
    let moved_sidecar = match std::fs::rename(&sidecar, &dest_sidecar) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    if let Err(e) = std::fs::rename(path, &dest) {
        if moved_sidecar {
            std::fs::rename(dest_sidecar, sidecar)?;
        }
        return Err(e);
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note_on(key: u8, vel: u8) -> MidiMessage {
        MidiMessage::NoteOn {
            key: key.into(),
            vel: vel.into(),
        }
    }

    fn note_off(key: u8, vel: u8) -> MidiMessage {
        MidiMessage::NoteOff {
            key: key.into(),
            vel: vel.into(),
        }
    }

    fn pedal(value: u8) -> MidiMessage {
        MidiMessage::Controller {
            controller: 64.into(),
            value: value.into(),
        }
    }

    fn recorder() -> Recorder {
        Recorder::new(21, 108, Duration::from_millis(300))
    }

    fn take(toggle: Toggle) -> Take {
        match toggle {
            Toggle::Stopped(take) => *take,
            _ => panic!("take expected"),
        }
    }

    /// Reads back channel messages with their time after MIDI zero.
    fn timed_messages(path: &Path) -> Vec<(u64, MidiMessage)> {
        let bytes = std::fs::read(path).unwrap();
        let smf = Smf::parse(&bytes).unwrap();
        assert_eq!(smf.header.timing, Timing::Metrical(10_000.into()));
        let mut ticks = 0;
        smf.tracks[0]
            .iter()
            .filter_map(|event| {
                ticks += u64::from(event.delta.as_int());
                match event.kind {
                    TrackEventKind::Midi { message, .. } => {
                        Some((ticks * u64::from(MIDI_TICK_US), message))
                    }
                    _ => None,
                }
            })
            .collect()
    }

    fn metadata(path: &Path) -> TakeMetadata {
        serde_json::from_slice(&std::fs::read(path.with_extension("json")).unwrap()).unwrap()
    }

    #[test]
    fn recording_keeps_local_timestamp_in_path_and_track_name() {
        let rec_dir = tempfile::tempdir().unwrap();
        let start: ZonedDateTime = "2026-12-31T23:58:07-05:00[America/Toronto]"
            .parse()
            .unwrap();
        let now = Instant::now();
        let take = Take {
            start: now,
            stop: now,
            reference: Default::default(),
            start_wall: start,
            events: Vec::new(),
            pedals_at_start: BTreeMap::new(),
            released: RecorderReleases::default(),
        };
        let path = save(rec_dir.path(), take, &Observations::default(), None).unwrap();
        assert_eq!(
            path,
            rec_dir
                .path()
                .join("2026/2026-12-31/2026-12-31_23-58-07.mid")
        );
        let contents = std::fs::read(&path).unwrap();
        let smf = Smf::parse(&contents).unwrap();
        assert_eq!(
            smf.tracks[0][1].kind,
            TrackEventKind::Meta(MetaMessage::TrackName(b"FP-10 2026-12-31 23:58:07")),
        );
        assert_eq!(
            metadata(&path).recording_started_at,
            "2027-01-01T04:58:07.000000Z"
        );
    }

    #[test]
    fn trims_gestures_and_places_metronome_observations_on_the_take_clock() {
        let rec_dir = tempfile::tempdir().unwrap();
        let mut metronome = crate::metronome_log::MetronomeLog::default();
        let state = crate::metronome::State {
            running: false,
            bpm: 85,
            tempo_unit: piano_sysex::fp10::NoteUnit::Quarter,
            beat: piano_sysex::fp10::Meter::new(4, 4).unwrap(),
            volume: piano_sysex::fp10::Volume::new(5).unwrap(),
            accented: true,
        };
        metronome.observe(Instant::now(), Some(state));
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut rec = recorder();
        rec.handle(at(0), 0, note_on(21, 80));
        assert!(matches!(rec.poll_gesture(at(299)), Toggle::None));
        assert!(matches!(rec.poll_gesture(at(300)), Toggle::Started));
        metronome.start();
        rec.handle(at(301), 0, note_off(21, 0));
        rec.handle(at(800), 0, note_on(60, 80));
        assert!(
            parse(&[0xf0, 0x41, 0x10, 0, 0, 0, 0x28, 0x12, 1, 0, 5, 9, 0, 0x71, 0xf7]).is_none()
        );
        let running = crate::metronome::State {
            running: true,
            ..state
        };
        metronome.observe(Instant::now(), Some(running));
        metronome.observe(Instant::now(), Some(running));
        rec.handle(at(1300), 0, note_off(60, 0));
        rec.handle(at(2000), 0, note_on(21, 80));
        let take = take(rec.poll_gesture(at(2300)));
        let path = save(rec_dir.path(), take, &metronome.stop(), None).unwrap();
        assert_eq!(
            timed_messages(&path),
            [(0, note_on(60, 80)), (500_000, note_off(60, 0))]
        );

        let dest = trash_file(rec_dir.path(), &path).unwrap();
        assert!(!path.exists() && !path.with_extension("json").exists());
        let metadata = metadata(&dest);
        assert_eq!(
            metadata.take_id,
            path.file_stem().unwrap().to_str().unwrap()
        );
        assert_eq!(metadata.elapsed_us, 2_000_000);
        assert_eq!(metadata.midi_zero_offset_us, 500_000);
        assert_eq!(metadata.released_by_recorder, RecorderReleases::default());
        assert!(metadata.exercise.is_none() && metadata.session_id.is_none());
        let before = metadata.metronome_at_start.unwrap();
        assert!(before.observed_at_us < 0);
        assert_eq!(before.state, state.snapshot());
        let [change] = &metadata.metronome_changes[..] else {
            panic!("expected one change")
        };
        assert_eq!(change.state, Some(running.snapshot()));
        assert_eq!(metadata.metronome_beats_us, None);
    }

    #[test]
    fn midi_keeps_raw_timing_velocities_and_pedal_positions() {
        let rec_dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let at = |us| t + Duration::from_micros(us);
        let mut rec = recorder();
        rec.start_capture(t).unwrap();
        // An early pedal keeps its distance from the first note.
        let played = [
            (1_000_000, pedal(37)),
            (1_250_350, note_on(60, 1)),
            (1_263_700, note_on(64, 127)),
            (1_263_750, pedal(90)),
            (1_901_250, note_off(64, 93)),
            (1_901_300, pedal(0)),
            (2_000_050, note_off(60, 12)),
        ];
        for (us, message) in played {
            rec.handle(at(us), 0, message);
        }
        let take = take(rec.stop(at(9_000_000)));
        let path = save(rec_dir.path(), take, &Observations::default(), None).unwrap();
        let metadata = metadata(&path);
        assert_eq!(metadata.midi_zero_offset_us, 1_000_000);
        assert_eq!(metadata.elapsed_us, 9_000_000);
        let time = |text: &str| text.parse::<Timestamp>().unwrap().as_microsecond();
        assert_eq!(
            time(&metadata.recording_stopped_at) - time(&metadata.recording_started_at),
            9_000_000
        );
        assert_eq!(
            timed_messages(&path),
            played.map(|(us, message)| (us - 1_000_000, message))
        );
    }

    #[test]
    fn keys_and_pedals_still_down_are_released_at_the_stop_and_reported() {
        let rec_dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut rec = recorder();
        rec.handle(at(0), 0, pedal(101));
        rec.start_capture(at(100)).unwrap();
        rec.handle(at(200), 0, note_on(60, 70));
        // The lowest key is only a gesture when it's held alone for long enough.
        rec.handle(at(300), 0, note_on(21, 66));
        let take = take(rec.stop(at(500)));
        let path = save(rec_dir.path(), take, &Observations::default(), None).unwrap();
        assert_eq!(
            timed_messages(&path),
            [
                (0, note_on(60, 70)),
                (100_000, note_on(21, 66)),
                (300_000, note_off(21, 0)),
                (300_000, note_off(60, 0)),
                (300_000, pedal(0)),
            ]
        );
        let midi = metadata(&path);
        assert_eq!(midi.pedals_at_start, BTreeMap::from([(64, 101)]));
        assert_eq!(midi.released_by_recorder.notes, [21, 60]);
        assert_eq!(midi.released_by_recorder.pedals, [64]);
    }

    #[test]
    fn a_pause_longer_than_one_midi_delta_keeps_later_notes_in_place() {
        let rec_dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let hours = |hours: u64| t + Duration::from_secs(hours * 3600);
        let mut rec = recorder();
        rec.start_capture(t).unwrap();
        rec.handle(hours(0), 0, note_on(60, 70));
        rec.handle(hours(9), 0, note_off(60, 0));
        let path = save(
            rec_dir.path(),
            take(rec.stop(hours(9))),
            &Observations::default(),
            None,
        )
        .unwrap();
        assert_eq!(timed_messages(&path)[1].0, 9 * 3600 * 1_000_000);
    }

    #[test]
    fn comments_replace_metadata_and_discarded_ids_are_never_reused() {
        let rec_dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let start_wall = ZonedDateTime::now();
        let progress = |json| serde_json::from_value(json).unwrap();
        let practice = TakePractice {
            session_id: "2026-12-30_10-15-00".into(),
            take_number: 3,
            lesson_id: "warm-up".into(),
            lesson_title: "Warm-up".into(),
            exercise: serde_json::from_value(serde_json::json!({
                "id": "chords", "title": "Chords", "instructions": "Gently.",
                "content": {"type": "chords", "symbols": ["C"]},
                "tempo": 72, "meter": "4/4", "repetitions": 4,
                "assessment": {"bars": 1, "events": [{"bar": 1, "beat": 1, "pitches": [48, 52, 55]}]}
            }))
            .unwrap(),
            at_start: progress(serde_json::json!({
                "target_repetitions": 4, "completed_repetitions": 1,
                "session_elapsed_us": 0, "active_practice_us": 0
            })),
            at_stop: progress(serde_json::json!({
                "target_repetitions": 4, "completed_repetitions": 3,
                "session_elapsed_us": 9_000_000, "active_practice_us": 8_000_000
            })),
        };
        let record = || {
            let mut rec = recorder();
            rec.start_capture(t).unwrap();
            rec.handle(t, 0, note_on(60, 70));
            rec.handle(t, 0, note_off(60, 0));
            let mut take = take(rec.stop(t));
            take.start_wall = start_wall.clone();
            save(
                rec_dir.path(),
                take,
                &Observations::default(),
                Some(&practice),
            )
            .unwrap()
        };
        let id = |path: &Path| path.file_stem().unwrap().to_str().unwrap().to_string();
        let first = record();
        assert!(id(&first).ends_with("__warm-up__chords"));
        let saved = metadata(&first);
        assert_eq!(saved.link(), Some(practice.link()));
        assert_eq!(saved.exercise.as_ref(), Some(&practice.exercise));
        assert_eq!(saved.session_id.as_deref(), Some("2026-12-30_10-15-00"));
        assert_eq!(saved.take_number, Some(3));
        assert_eq!(saved.completed_repetitions, Some(2));
        assert_eq!(saved.progress_at_stop, Some(practice.at_stop.clone()));

        let before = metadata(&first);
        set_comment(rec_dir.path(), &id(&first), "  Rushed the F chord.\n").unwrap();
        let commented = metadata(&first);
        assert_eq!(
            commented.student_comments.as_deref(),
            Some("Rushed the F chord.")
        );
        assert_eq!(
            TakeMetadata {
                student_comments: None,
                ..commented
            },
            before
        );
        set_comment(rec_dir.path(), &id(&first), " ").unwrap();
        assert!(metadata(&first).student_comments.is_none());

        trash_file(rec_dir.path(), &first).unwrap();
        assert!(set_comment(rec_dir.path(), &id(&first), "Gone").is_err());
        assert_ne!(id(&record()), id(&first));
    }
}
