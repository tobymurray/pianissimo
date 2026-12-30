use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use jiff::ZonedDateTime;
use midly::{
    num::{u14, u15, u24, u28, u4},
    Format, Header, MetaMessage, MidiMessage, PitchBend, Smf, Timing, TrackEvent, TrackEventKind,
};

use crate::{log, practice::Timeline};
use pianissimo_domain::ExerciseLink;

pub struct Take {
    pub start: Instant,
    pub start_wall: ZonedDateTime,
    pub stop: Instant,
    pub stop_wall: ZonedDateTime,
    events: Vec<Event>,
}

// ---- Standard MIDI File timing -------------------------------------------
// 480 ticks/beat at 120 bpm (500_000 us/beat) => 960 ticks per real second,
// which preserves the real-time feel on playback.
const TICKS_PER_BEAT: u16 = 480;
const TEMPO_US_PER_BEAT: u32 = 500_000;
const TICKS_PER_SECOND: f64 = 960.0;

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
    Stopped(Take),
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
    held: BTreeSet<u8>,          // notes currently down (excludes the toggle key)
    low_since: Option<Instant>,  // when the record-toggle key went down, if it's down
    low_blocked: bool,           // another note arrived -> not a gesture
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
            low_since: None,
            low_blocked: false,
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
                    self.held.insert(self.high_note);
                    self.events.push(Event { at, channel, msg });
                }
            } else if is_note_off(&msg) {
                self.high_since = None;
                if self.recording {
                    self.held.remove(&self.high_note);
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
                self.held.insert(n);
            }
        } else if is_note_off(&msg) {
            if let Some(n) = note {
                self.held.remove(&n);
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
        self.rec_start = now;
        self.rec_start_wall = ZonedDateTime::now();
        log("recording STARTED");
    }

    pub fn stop(&mut self, now: Instant) -> Toggle {
        if !self.recording {
            return Toggle::None;
        }
        // Stamp the closing housekeeping at the end of the *musical* content so
        // trailing silence (the stop gesture's 3s hold, plus any pause before
        // it) is trimmed off. During a normal gesture-stop nothing is held (the
        // gesture requires the low key *alone*), so this lands right after the
        // last note-off. If notes are somehow still down -- e.g. an abrupt
        // shutdown mid-phrase -- close them at `now` so they keep real duration.
        let last_event = self.events.iter().map(|e| e.at).max();
        let close_at = if self.held.is_empty() {
            last_event.unwrap_or(now)
        } else {
            now
        };
        // Release anything still held so playback has no hanging notes.
        for &n in self.held.iter() {
            self.events.push(Event {
                at: close_at,
                channel: 0,
                msg: MidiMessage::NoteOff {
                    key: n.into(),
                    vel: 0.into(),
                },
            });
        }
        // Lift the sustain pedal too, just in case.
        self.events.push(Event {
            at: close_at,
            channel: 0,
            msg: MidiMessage::Controller {
                controller: 64.into(),
                value: 0.into(),
            },
        });
        self.held.clear();
        self.recording = false;

        let has_music = self.events.iter().any(|e| is_note_on(&e.msg));
        if !has_music {
            log("recording STOPPED (empty, nothing saved)");
            self.events.clear();
            return Toggle::StoppedEmpty;
        }
        Toggle::Stopped(Take {
            start: self.rec_start,
            start_wall: self.rec_start_wall.clone(),
            stop: now,
            stop_wall: ZonedDateTime::now(),
            events: std::mem::take(&mut self.events),
        })
    }
}

/// Write captured events to a date-organised Standard MIDI File. Returns the path.
pub fn save(
    rec_dir: &Path,
    mut take: Take,
    practice: Option<Timeline>,
    exercise: Option<&ExerciseLink>,
) -> std::io::Result<PathBuf> {
    let start_wall = take.start_wall.datetime();
    let mut events = std::mem::take(&mut take.events);
    events.sort_by_key(|e| e.at); // stable order by capture time
                                  // Trim leading silence: rebase time onto the first *played note*. Any event
                                  // before it (e.g. a sustain press) clamps to tick 0 via saturating_duration.
    let t0 = events
        .iter()
        .find(|e| is_note_on(&e.msg))
        .or_else(|| events.first())
        .map(|e| e.at)
        .unwrap_or_else(Instant::now);

    let name = format!("FP-10 {}", start_wall.strftime("%Y-%m-%d %H:%M:%S")).into_bytes();

    let mut track: Vec<TrackEvent> = Vec::with_capacity(events.len() + 3);
    track.push(TrackEvent {
        delta: u28::from(0),
        kind: TrackEventKind::Meta(MetaMessage::Tempo(u24::from(TEMPO_US_PER_BEAT))),
    });
    track.push(TrackEvent {
        delta: u28::from(0),
        kind: TrackEventKind::Meta(MetaMessage::TrackName(&name)),
    });

    let mut prev_tick: u32 = 0;
    for e in &events {
        let secs = e.at.saturating_duration_since(t0).as_secs_f64();
        let tick = (secs * TICKS_PER_SECOND).round() as u32;
        let delta = tick.saturating_sub(prev_tick);
        prev_tick = tick;
        track.push(TrackEvent {
            delta: u28::from(delta),
            kind: TrackEventKind::Midi {
                channel: u4::from(e.channel),
                message: e.msg,
            },
        });
    }
    track.push(TrackEvent {
        delta: u28::from(0),
        kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
    });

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
    let (path, staging, mut file) = (0..)
        .find_map(|suffix| {
            let name = if suffix == 0 {
                stem.clone()
            } else {
                format!("{stem}-{suffix}")
            };
            let name = match exercise {
                Some(link) => format!("{name}__{}__{}", link.lesson_id, link.exercise_id),
                None => name,
            };
            let path = folder.join(format!("{name}.mid"));
            let staging = folder.join(format!(".pianissimo-{name}.mid.tmp"));
            if path.exists() || path.with_extension("json").exists() {
                return None;
            }
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staging)
            {
                Ok(file) => Some(Ok((path, staging, file))),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(e) => Some(Err(e)),
            }
        })
        .unwrap()?;

    let result = (|| {
        smf.write_std(&mut file)?;
        let mut sidecar = None;
        if let Some(practice) = practice {
            let target = path.with_extension("json");
            let temporary = staging.with_extension("json.tmp");
            let result = (|| {
                let file = std::fs::File::create(&temporary)?;
                let mut metadata = practice.json(&take, t0);
                if let Some(exercise) = exercise {
                    metadata["exercise"] = serde_json::to_value(exercise)?;
                }
                serde_json::to_writer_pretty(file, &metadata)?;
                std::fs::rename(&temporary, &target)
            })();
            match result {
                Ok(()) => sidecar = Some(target),
                Err(e) => {
                    let _ = std::fs::remove_file(&temporary);
                    log(&format!("practice metadata write failed: {e}"));
                }
            }
        }
        if let Err(e) = std::fs::rename(&staging, &path) {
            if let Some(sidecar) = sidecar {
                let _ = std::fs::remove_file(sidecar);
            }
            return Err(e);
        }
        Ok(path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(staging);
    }
    result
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

    #[test]
    fn recording_keeps_local_timestamp_in_path_and_track_name() {
        let start: ZonedDateTime = "2026-12-31T23:58:07-05:00[America/Toronto]"
            .parse()
            .unwrap();
        let rec_dir =
            std::env::temp_dir().join(format!("pianissimo-timestamp-{}", std::process::id()));
        std::fs::create_dir(&rec_dir).unwrap();
        let path = save(
            &rec_dir,
            Take {
                start: Instant::now(),
                stop: Instant::now(),
                start_wall: start.clone(),
                stop_wall: start,
                events: Vec::new(),
            },
            None,
            None,
        )
        .unwrap();
        let contents = std::fs::read(&path).unwrap();
        std::fs::remove_dir_all(&rec_dir).unwrap();

        assert_eq!(
            path,
            rec_dir.join("2026/2026-12-31/2026-12-31_23-58-07.mid")
        );
        let smf = Smf::parse(&contents).unwrap();
        assert_eq!(
            smf.tracks[0][1].kind,
            TrackEventKind::Meta(MetaMessage::TrackName(b"FP-10 2026-12-31 23:58:07")),
        );
    }

    #[test]
    fn trims_gestures_and_preserves_midi_timing_and_practice_offsets() {
        let rec_dir = std::env::temp_dir().join(format!("pianissimo-trim-{}", std::process::id()));
        std::fs::create_dir(&rec_dir).unwrap();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut rec = Recorder::new(21, 108, Duration::from_millis(300));
        let mut practice = crate::practice::Practice::default();
        let state = crate::metronome::State {
            running: false,
            bpm: 85,
            tempo_unit: piano_sysex::fp10::NoteUnit::Quarter,
            beat: piano_sysex::fp10::Meter::new(4, 4).unwrap(),
            volume: piano_sysex::fp10::Volume::new(5).unwrap(),
            accented: true,
        };
        practice.observe(Some(state));
        let note_on = |key: u8| MidiMessage::NoteOn {
            key: key.into(),
            vel: 80.into(),
        };
        let note_off = |key: u8| MidiMessage::NoteOff {
            key: key.into(),
            vel: 0.into(),
        };
        rec.handle(at(0), 0, note_on(21));
        assert!(matches!(rec.poll_gesture(at(299)), Toggle::None));
        assert!(matches!(rec.poll_gesture(at(300)), Toggle::Started));
        practice.start();
        rec.handle(at(301), 0, note_off(21));
        rec.handle(
            at(450),
            0,
            MidiMessage::Controller {
                controller: 64.into(),
                value: 100.into(),
            },
        );
        rec.handle(at(800), 0, note_on(60));
        assert!(
            parse(&[0xf0, 0x41, 0x10, 0, 0, 0, 0x28, 0x12, 1, 0, 5, 9, 0, 0x71, 0xf7]).is_none()
        );
        practice.observe(Some(crate::metronome::State {
            running: true,
            ..state
        }));
        practice.observe(Some(crate::metronome::State {
            running: true,
            ..state
        }));
        rec.handle(at(1300), 0, note_off(60));
        rec.handle(at(2000), 0, note_on(21));
        let Toggle::Stopped(take) = rec.poll_gesture(at(2300)) else {
            panic!("take expected")
        };
        let path = save(&rec_dir, take, practice.stop(), None).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let smf = Smf::parse(&bytes).unwrap();
        let track = &smf.tracks[0];
        assert_eq!(
            track.iter().map(|e| e.delta.as_int()).collect::<Vec<_>>(),
            [0, 0, 0, 0, 480, 0, 0]
        );
        assert!(matches!(
            track[2].kind,
            TrackEventKind::Midi {
                message: MidiMessage::Controller { .. },
                ..
            }
        ));
        assert_eq!(
            track[3].kind,
            TrackEventKind::Midi {
                channel: 0.into(),
                message: note_on(60)
            }
        );
        assert_eq!(
            track[4].kind,
            TrackEventKind::Midi {
                channel: 0.into(),
                message: note_off(60)
            }
        );

        let dest = trash_file(&rec_dir, &path).unwrap();
        assert!(!path.exists() && !path.with_extension("json").exists());
        let metadata: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dest.with_extension("json")).unwrap()).unwrap();
        assert_eq!(metadata["elapsed_us"], 2_000_000);
        assert_eq!(metadata["midi_zero_offset_us"], 500_000);
        assert_eq!(metadata["metronome_at_start"]["bpm"], 85);
        assert_eq!(metadata["metronome_changes"].as_array().unwrap().len(), 1);
        assert_eq!(metadata["metronome_changes"][0]["state"]["running"], true);
        std::fs::remove_dir_all(&rec_dir).unwrap();
    }
}
