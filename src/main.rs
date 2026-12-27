//! Auto-record MIDI from a Roland FP-10 (or any ALSA MIDI piano).
//!
//! Control gestures (hold the key *on its own* for ~3s; the piano chirps back
//! so you know what happened without looking at a screen):
//!
//!   - lowest key (A0, MIDI 21)   -> toggle recording on/off
//!       rising chirp  = STARTED,  falling chirp = STOPPED (file written)
//!   - highest key (C8, MIDI 108) -> delete the most recent recording
//!       low descending chirp = DELETED,  flat two-note chirp = nothing to delete
//!
//! Recordings are saved as Standard MIDI Files under:
//!   ~/recordings/YYYY/YYYY-MM-DD/YYYY-MM-DD_HH-MM-SS.mid
//!
//! The control gestures themselves are never written into the recording, and
//! leading and trailing silence are trimmed: the file starts at the first
//! played note and ends at the last note-off (or last sounding event).
//!
//! Delete only removes the *most recent* file, and only within a short window
//! of it being saved (default 60s) -- older takes are locked in. Deleted files
//! are moved to ~/recordings/.trash/ rather than erased, so a misfire is
//! recoverable.
//!
//! Config via environment (all optional):
//!   PIANISSIMO_PORT_MATCH             substring of the MIDI port name  (default "Roland")
//!   PIANISSIMO_LOW_NOTE              record-toggle key                 (default 21 = A0)
//!   PIANISSIMO_HIGH_NOTE            delete-last key                    (default 108 = C8)
//!   PIANISSIMO_HOLD_SECONDS         how long to hold a gesture key     (default 3.0)
//!   PIANISSIMO_DELETE_WINDOW_SECONDS  how soon after saving a take it  (default 60.0)
//!                                can still be deleted
//!   PIANISSIMO_REC_DIR               output directory                  (default ~/recordings)

use std::collections::BTreeSet;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::{civil::DateTime, ZonedDateTime};
use midir::{Ignore, MidiInput, MidiInputPort, MidiOutput, MidiOutputConnection, MidiOutputPort};
use midly::{
    num::{u14, u15, u24, u28, u4},
    Format, Header, MetaMessage, MidiMessage, PitchBend, Smf, Timing, TrackEvent, TrackEventKind,
};

// ---- Standard MIDI File timing -------------------------------------------
// 480 ticks/beat at 120 bpm (500_000 us/beat) => 960 ticks per real second,
// which preserves the real-time feel on playback.
const TICKS_PER_BEAT: u16 = 480;
const TEMPO_US_PER_BEAT: u32 = 500_000;
const TICKS_PER_SECOND: f64 = 960.0;

const CHIRP_VELOCITY: u8 = 50; // gentle confirmation tone
const CHIRP_RISING: [u8; 3] = [84, 88, 91]; // C6 E6 G6  -> started
const CHIRP_FALLING: [u8; 3] = [91, 88, 84]; // G6 E6 C6  -> stopped
const CHIRP_DELETED: [u8; 3] = [48, 43, 36]; // C3 G2 C2  -> deleted (low, falling away)
const CHIRP_NOTHING: [u8; 2] = [60, 60]; // C4 C4      -> nothing recent to delete

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

struct Config {
    port_match: String,
    low_note: u8,
    high_note: u8,
    hold: Duration,
    delete_window: Duration,
    rec_dir: PathBuf,
}

impl Config {
    fn from_env() -> Self {
        let parse_note = |var: &str, default: u8| {
            env::var(var).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
        };
        let port_match = env::var("PIANISSIMO_PORT_MATCH").unwrap_or_else(|_| "Roland".into());
        let low_note = parse_note("PIANISSIMO_LOW_NOTE", 21); // A0
        let high_note = parse_note("PIANISSIMO_HIGH_NOTE", 108); // C8
        let hold = Duration::from_secs_f64(
            env::var("PIANISSIMO_HOLD_SECONDS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(3.0),
        );
        let delete_window = Duration::from_secs_f64(
            env::var("PIANISSIMO_DELETE_WINDOW_SECONDS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(60.0),
        );
        let rec_dir = env::var("PIANISSIMO_REC_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                let home = env::var("HOME").unwrap_or_else(|_| ".".into());
                PathBuf::from(home).join("recordings")
            });
        Config { port_match, low_note, high_note, hold, delete_window, rec_dir }
    }
}

fn log(msg: &str) {
    println!("[{}] {msg}", ZonedDateTime::now().strftime("%Y-%m-%d %H:%M:%S"));
}

/// A captured MIDI event: when it happened plus the parsed channel message.
struct Event {
    at: Instant,
    channel: u8,
    msg: MidiMessage,
}

/// Parse a raw MIDI channel message into (channel, MidiMessage).
/// Returns None for system/realtime messages we don't record.
fn parse(data: &[u8]) -> Option<(u8, MidiMessage)> {
    if data.is_empty() || data[0] < 0x80 || data[0] >= 0xF0 {
        return None; // need a channel-voice status byte
    }
    let status = data[0] & 0xF0;
    let channel = data[0] & 0x0F;
    let d1 = data.get(1).copied().unwrap_or(0) & 0x7F;
    let d2 = data.get(2).copied().unwrap_or(0) & 0x7F;
    let msg = match status {
        0x80 => MidiMessage::NoteOff { key: d1.into(), vel: d2.into() },
        0x90 => MidiMessage::NoteOn { key: d1.into(), vel: d2.into() },
        0xA0 => MidiMessage::Aftertouch { key: d1.into(), vel: d2.into() },
        0xB0 => MidiMessage::Controller { controller: d1.into(), value: d2.into() },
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
enum Toggle {
    None,
    Started,
    /// Stopped with a recording to write (wall-clock start + events).
    Stopped(DateTime, Vec<Event>),
    /// Stopped, but nothing musical was captured.
    StoppedEmpty,
    /// Delete-last gesture fired (handled by the caller against its last-saved file).
    Delete,
}

struct Recorder {
    low_note: u8,
    high_note: u8,
    hold: Duration,
    recording: bool,
    events: Vec<Event>,
    rec_start: Instant,
    rec_start_wall: DateTime,
    held: BTreeSet<u8>,          // notes currently down (excludes the toggle key)
    low_since: Option<Instant>,  // when the record-toggle key went down, if it's down
    low_blocked: bool,           // another note arrived -> not a gesture
    low_buf: Option<Event>,      // buffered toggle-key note-on while recording
    high_since: Option<Instant>, // when the delete key went down, if it's down
    high_blocked: bool,          // another note arrived -> not a gesture
}

impl Recorder {
    fn new(low_note: u8, high_note: u8, hold: Duration) -> Self {
        Recorder {
            low_note,
            high_note,
            hold,
            recording: false,
            events: Vec::new(),
            rec_start: Instant::now(),
            rec_start_wall: ZonedDateTime::now().datetime(),
            held: BTreeSet::new(),
            low_since: None,
            low_blocked: false,
            low_buf: None,
            high_since: None,
            high_blocked: false,
        }
    }

    /// Handle one incoming message (called from the MIDI input thread).
    fn handle(&mut self, at: Instant, channel: u8, msg: MidiMessage) {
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
    fn poll_gesture(&mut self, now: Instant) -> Toggle {
        // Record-toggle (lowest key).
        if matches!(self.low_since, Some(t) if !self.low_blocked && now - t >= self.hold) {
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
            && matches!(self.high_since, Some(t) if !self.high_blocked && now - t >= self.hold)
        {
            self.high_since = None;
            return Toggle::Delete;
        }
        Toggle::None
    }

    fn start(&mut self, now: Instant) {
        self.recording = true;
        self.events.clear();
        self.held.clear();
        self.rec_start = now;
        self.rec_start_wall = ZonedDateTime::now().datetime();
        log("recording STARTED");
    }

    fn stop(&mut self, now: Instant) -> Toggle {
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
                msg: MidiMessage::NoteOff { key: n.into(), vel: 0.into() },
            });
        }
        // Lift the sustain pedal too, just in case.
        self.events.push(Event {
            at: close_at,
            channel: 0,
            msg: MidiMessage::Controller { controller: 64.into(), value: 0.into() },
        });
        self.held.clear();
        self.recording = false;

        let has_music = self.events.iter().any(|e| is_note_on(&e.msg));
        if !has_music {
            log("recording STOPPED (empty, nothing saved)");
            self.events.clear();
            return Toggle::StoppedEmpty;
        }
        Toggle::Stopped(self.rec_start_wall, std::mem::take(&mut self.events))
    }
}

/// Write captured events to a date-organised Standard MIDI File. Returns the path.
fn write_smf(
    rec_dir: &Path,
    start_wall: DateTime,
    mut events: Vec<Event>,
) -> std::io::Result<PathBuf> {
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
            kind: TrackEventKind::Midi { channel: u4::from(e.channel), message: e.msg },
        });
    }
    track.push(TrackEvent { delta: u28::from(0), kind: TrackEventKind::Meta(MetaMessage::EndOfTrack) });

    let smf = Smf {
        header: Header::new(Format::SingleTrack, Timing::Metrical(u15::from(TICKS_PER_BEAT))),
        tracks: vec![track],
    };

    let folder = rec_dir
        .join(start_wall.strftime("%Y").to_string())
        .join(start_wall.strftime("%Y-%m-%d").to_string());
    std::fs::create_dir_all(&folder)?;
    let path = folder.join(format!("{}.mid", start_wall.strftime("%Y-%m-%d_%H-%M-%S")));
    smf.save(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_keeps_local_timestamp_in_path_and_track_name() {
        let start: ZonedDateTime = "2026-12-31T23:58:07-05:00[America/Toronto]".parse().unwrap();
        let rec_dir = env::temp_dir().join(format!("pianissimo-timestamp-{}", std::process::id()));
        std::fs::create_dir(&rec_dir).unwrap();
        let path = write_smf(&rec_dir, start.datetime(), Vec::new()).unwrap();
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
}

/// Move a recording into `<rec_dir>/.trash/` (recoverable). Returns the new path.
fn trash_file(rec_dir: &Path, path: &Path) -> std::io::Result<PathBuf> {
    let trash = rec_dir.join(".trash");
    std::fs::create_dir_all(&trash)?;
    let name = path
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("recording.mid"));
    let dest = trash.join(name);
    std::fs::rename(path, &dest)?; // same filesystem -> atomic
    Ok(dest)
}

fn chirp(out: &mut MidiOutputConnection, notes: &[u8]) {
    for &n in notes {
        let _ = out.send(&[0x90, n, CHIRP_VELOCITY]);
        std::thread::sleep(Duration::from_millis(110));
        let _ = out.send(&[0x80, n, 0]);
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn find_in(midi: &MidiInput, needle: &str) -> Option<MidiInputPort> {
    midi.ports()
        .into_iter()
        .find(|p| midi.port_name(p).map(|n| n.contains(needle)).unwrap_or(false))
}
fn find_out(midi: &MidiOutput, needle: &str) -> Option<MidiOutputPort> {
    midi.ports()
        .into_iter()
        .find(|p| midi.port_name(p).map(|n| n.contains(needle)).unwrap_or(false))
}

/// Run one connected session. Returns Ok when the piano disconnects (retry) or
/// when asked to shut down.
fn run_session(cfg: &Config) -> Result<(), Box<dyn std::error::Error>> {
    let mut midi_in = MidiInput::new("pianissimo-in")?;
    midi_in.ignore(Ignore::None);
    let in_port = match find_in(&midi_in, &cfg.port_match) {
        Some(p) => p,
        None => return Ok(()), // not connected yet; caller will retry
    };
    let in_name = midi_in.port_name(&in_port)?;

    let midi_out = MidiOutput::new("pianissimo-out")?;
    let out_port = find_out(&midi_out, &cfg.port_match)
        .ok_or("piano present as input but not as output")?;
    let mut out_conn = midi_out.connect(&out_port, "pianissimo-out")?;

    log(&format!("connected: '{in_name}'"));

    let rec = Arc::new(Mutex::new(Recorder::new(cfg.low_note, cfg.high_note, cfg.hold)));
    let rec_cb = Arc::clone(&rec);
    let _in_conn = midi_in.connect(
        &in_port,
        "pianissimo-in",
        move |_ts, message, _| {
            if let Some((channel, msg)) = parse(message) {
                rec_cb.lock().unwrap().handle(Instant::now(), channel, msg);
            }
        },
        (),
    )?;

    // The most recently saved file and when it was saved, for the delete gesture.
    let mut last_saved: Option<(PathBuf, Instant)> = None;
    let mut last_check = Instant::now();
    loop {
        if SHUTDOWN.load(Ordering::SeqCst) {
            if let Toggle::Stopped(start, events) = rec.lock().unwrap().stop(Instant::now()) {
                match write_smf(&cfg.rec_dir, start, events) {
                    Ok(p) => log(&format!("flushed on shutdown -> {}", p.display())),
                    Err(e) => log(&format!("write failed: {e}")),
                }
            }
            return Ok(());
        }

        let toggle = rec.lock().unwrap().poll_gesture(Instant::now());
        match toggle {
            Toggle::None => {}
            Toggle::Started => chirp(&mut out_conn, &CHIRP_RISING),
            Toggle::StoppedEmpty => chirp(&mut out_conn, &CHIRP_FALLING),
            Toggle::Stopped(start, events) => {
                match write_smf(&cfg.rec_dir, start, events) {
                    Ok(p) => {
                        log(&format!("recording STOPPED -> {}", p.display()));
                        last_saved = Some((p, Instant::now()));
                    }
                    Err(e) => log(&format!("write failed: {e}")),
                }
                chirp(&mut out_conn, &CHIRP_FALLING);
            }
            Toggle::Delete => {
                // Only the most recent file, and only within the delete window.
                let target = match &last_saved {
                    Some((p, t)) if t.elapsed() <= cfg.delete_window && p.exists() => Some(p.clone()),
                    _ => None,
                };
                match target {
                    Some(p) => match trash_file(&cfg.rec_dir, &p) {
                        Ok(dest) => {
                            log(&format!("DELETED most recent -> {}", dest.display()));
                            last_saved = None;
                            chirp(&mut out_conn, &CHIRP_DELETED);
                        }
                        Err(e) => {
                            log(&format!("delete failed: {e}"));
                            chirp(&mut out_conn, &CHIRP_NOTHING);
                        }
                    },
                    None => {
                        log("delete gesture ignored (nothing saved within the delete window)");
                        chirp(&mut out_conn, &CHIRP_NOTHING);
                    }
                }
            }
        }

        // Detect the piano going away (powered off / unplugged).
        if last_check.elapsed() > Duration::from_secs(2) {
            last_check = Instant::now();
            if let Ok(probe) = MidiInput::new("pianissimo-probe") {
                if find_in(&probe, &cfg.port_match).is_none() {
                    log("piano disconnected");
                    return Ok(());
                }
            }
        }

        std::thread::sleep(Duration::from_millis(5));
    }
}

fn main() {
    let cfg = Config::from_env();
    install_signal_handlers();

    log(&format!(
        "pianissimo starting; saving to {} (hold {:.0}s: note {} = record toggle, \
         note {} = delete last within {:.0}s)",
        cfg.rec_dir.display(),
        cfg.hold.as_secs_f64(),
        cfg.low_note,
        cfg.high_note,
        cfg.delete_window.as_secs_f64()
    ));

    while !SHUTDOWN.load(Ordering::SeqCst) {
        if let Err(e) = run_session(&cfg) {
            log(&format!("session error: {e}"));
        }
        if SHUTDOWN.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_secs(2)); // pause before reconnecting
    }
    log("pianissimo stopped");
}

extern "C" fn on_signal(_sig: i32) {
    SHUTDOWN.store(true, Ordering::SeqCst); // atomic store is async-signal-safe
}

fn install_signal_handlers() {
    extern "C" {
        #[link_name = "signal"]
        fn libc_signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
    }
    unsafe {
        libc_signal(2, on_signal); // SIGINT
        libc_signal(15, on_signal); // SIGTERM
    }
}
