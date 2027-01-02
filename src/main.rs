//! Auto-record MIDI from a Roland FP-10 (or any ALSA MIDI piano).
//!
//! Control gestures (hold the key *on its own* for ~3s; the piano chirps back
//! so you know what happened without looking at a screen):
//!
//!   - lowest key (A0, MIDI 21)   -> toggle recording on/off
//!     rising chirp  = STARTED,  falling chirp = STOPPED (file written)
//!   - highest key (C8, MIDI 108) -> delete the most recent recording
//!     low descending chirp = DELETED,  flat two-note chirp = nothing to delete
//!
//! Recordings are saved as Standard MIDI Files under:
//!   ~/recordings/YYYY/YYYY-MM-DD/YYYY-MM-DD_HH-MM-SS.mid
//!
//! The control gestures themselves are never written into the recording, and
//! leading and trailing silence are trimmed: the file starts at the first
//! captured event and ends at the last one. A key or pedal still down when
//! recording stops is released at that moment.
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

mod agent;
mod control;
mod exercise_capture;
mod metronome;
mod metronome_log;
mod midi;
mod recording;
mod reference_playback;

use std::env;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::ZonedDateTime;
use pianissimo_domain::ExerciseCapture;

use metronome_log::Observations;
use recording::{Recorder, Toggle};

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
            env::var(var)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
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
        Config {
            port_match,
            low_note,
            high_note,
            hold,
            delete_window,
            rec_dir,
        }
    }
}

fn log(msg: &str) {
    println!(
        "[{}] {msg}",
        ZonedDateTime::now().strftime("%Y-%m-%d %H:%M:%S")
    );
}

fn run_session(
    cfg: &Config,
    requests: &control::Requests,
    observed: &control::Observed,
    playing: &control::Playing,
    reference_requests: &reference_playback::Requests,
    last_saved: &mut Option<(PathBuf, Instant)>,
    capture: &mut exercise_capture::Capture,
) -> Result<(), Box<dyn std::error::Error>> {
    let recorder = Arc::new(Mutex::new(Recorder::new(
        cfg.low_note,
        cfg.high_note,
        cfg.hold,
    )));
    let Some((connection, sysex)) =
        midi::Connection::open(&cfg.port_match, recorder.clone(), playing.clone())?
    else {
        return Ok(());
    };
    let metronome_log = Arc::new(Mutex::new(metronome_log::MetronomeLog::default()));
    observed.lock().unwrap().piano = pianissimo_domain::Piano::Connecting;
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let worker_log = metronome_log.clone();
    let worker_observed = observed.clone();
    let worker = std::thread::Builder::new()
        .name("pianissimo-metronome".into())
        .spawn(move || metronome::run(sysex, worker_log, worker_observed, receiver));
    if worker.is_ok() {
        *requests.lock().unwrap() = Some(sender);
    } else if let Err(error) = &worker {
        log(&format!("metronome worker failed to start: {error}"));
    }

    let reference_history = Arc::new(Mutex::new(reference_playback::History::default()));
    let reference_worker = reference_playback::start(
        connection.output(),
        observed.clone(),
        reference_history.clone(),
        reference_requests,
    );
    if let Err(error) = &reference_worker {
        log(&format!("reference worker failed to start: {error}"));
    }
    let mut last_check = Instant::now();
    loop {
        let shutdown = SHUTDOWN.load(Ordering::SeqCst);
        let disconnected = last_check.elapsed() > Duration::from_secs(2) && {
            last_check = Instant::now();
            !connection.port_present()
        };
        let request = if shutdown || disconnected {
            None
        } else {
            capture.next_request()
        };
        let mut request_result = Ok(());
        let command = request.and_then(|request| {
            match capture.handle(&request, &cfg.rec_dir, last_saved, observed) {
                Some(result) => {
                    let _ = request.reply.send(result);
                    None
                }
                None => match request.command {
                    exercise_capture::Command::Capture(command) => Some((command, request.reply)),
                    exercise_capture::Command::Context(_) => None,
                },
            }
        });
        let (toggle, observations) = {
            let mut metronome_log = metronome_log.lock().unwrap();
            let mut recorder = recorder.lock().unwrap();
            let now = Instant::now();
            let toggle = if shutdown || disconnected {
                recorder.stop(now)
            } else if let Some((command, _)) = &command {
                match capture.control(command, &mut recorder, now) {
                    Ok(toggle) => toggle,
                    Err(error) => {
                        request_result = Err(error);
                        Toggle::None
                    }
                }
            } else {
                recorder.poll_gesture(now)
            };
            let observations = match toggle {
                Toggle::Started => {
                    metronome_log.start();
                    reference_history.lock().unwrap().begin();
                    capture.begin(now);
                    Observations::default()
                }
                Toggle::Stopped(_) | Toggle::StoppedEmpty => metronome_log.stop(),
                _ => Observations::default(),
            };
            (toggle, observations)
        };
        match toggle {
            Toggle::None => {}
            Toggle::Started => {
                {
                    let mut observed = observed.lock().unwrap();
                    observed.recording = true;
                    if let Some(exercise) = capture.active_link() {
                        observed.exercise_capture = Some(ExerciseCapture::Recording { exercise });
                    }
                }
                if !observed.lock().unwrap().reference.active() {
                    connection.chirp(&CHIRP_RISING);
                }
            }
            Toggle::StoppedEmpty | Toggle::Stopped(_) => {
                let link = capture.active_link();
                let mut saved = false;
                let outcome = if let Toggle::Stopped(mut take) = toggle {
                    let practice = capture.finish(take.stop);
                    take.reference = reference_history.lock().unwrap().take(
                        take.start,
                        take.stop,
                        practice.as_ref().map(|practice| &practice.exercise),
                    );
                    match recording::save(&cfg.rec_dir, *take, &observations, practice.as_ref()) {
                        Ok(path) => {
                            log(&format!("recording STOPPED -> {}", path.display()));
                            *last_saved = Some((path.clone(), Instant::now()));
                            saved = true;
                            practice.map(|practice| {
                                let id = path.file_stem().unwrap().to_string_lossy().into_owned();
                                capture.saved(&practice, path);
                                ExerciseCapture::Saved {
                                    exercise: practice.link(),
                                    id,
                                    session_id: practice.session_id,
                                    take_number: practice.take_number,
                                }
                            })
                        }
                        Err(error) => {
                            let message = format!("Recording could not be saved: {error}");
                            log(&format!("write failed: {error}"));
                            request_result = Err(message.clone());
                            link.map(|exercise| ExerciseCapture::Failed { exercise, message })
                        }
                    }
                } else {
                    let now = Instant::now();
                    reference_history.lock().unwrap().take(now, now, None);
                    capture.finish(now);
                    link.map(|exercise| ExerciseCapture::Empty { exercise })
                };
                {
                    let mut observed = observed.lock().unwrap();
                    observed.recording = false;
                    if saved {
                        observed.recordings_revision += 1;
                    }
                    if outcome.is_some() {
                        observed.exercise_capture = outcome;
                    }
                }
                if !shutdown && !disconnected && !observed.lock().unwrap().reference.active() {
                    connection.chirp(&CHIRP_FALLING);
                }
            }
            Toggle::Delete => {
                let target = last_saved
                    .as_ref()
                    .filter(|(path, time)| time.elapsed() <= cfg.delete_window && path.exists());
                match target.map(|(path, _)| recording::trash_file(&cfg.rec_dir, path)) {
                    Some(Ok(dest)) => {
                        log(&format!("DELETED most recent -> {}", dest.display()));
                        let reviewed = target
                            .is_some_and(|(path, _)| capture.review_path.as_ref() == Some(path));
                        *last_saved = None;
                        {
                            let mut observed = observed.lock().unwrap();
                            observed.recordings_revision += 1;
                            if reviewed {
                                capture.review_path = None;
                                observed.exercise_capture = None;
                            }
                        }
                        connection.chirp(&CHIRP_DELETED);
                    }
                    Some(Err(e)) => {
                        log(&format!("delete failed: {e}"));
                        connection.chirp(&CHIRP_NOTHING);
                    }
                    None => {
                        log("delete gesture ignored (nothing saved within the delete window)");
                        connection.chirp(&CHIRP_NOTHING);
                    }
                }
            }
        }
        if let Some((_, reply)) = command {
            let _ = reply.send(request_result);
        }
        if disconnected {
            log("piano disconnected");
        }
        if shutdown || disconnected {
            requests.lock().unwrap().take();
            reference_requests.lock().unwrap().take();
            if let Ok(reference_worker) = reference_worker {
                let _ = reference_worker.join();
            }
            drop(connection);
            playing.lock().unwrap().clear();
            if let Ok(worker) = worker {
                let _ = worker.join();
            }
            let mut observed = observed.lock().unwrap();
            observed.piano = pianissimo_domain::Piano::Disconnected;
            observed.recording = false;
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    if let Some(mode) = args.first() {
        let result = match mode.as_str() {
            "metronome" => control::cli(&args[1..]),
            "lesson" | "practice" => agent::cli(&args),
            "--help" | "-h" => {
                println!(
                    "pianissimo [metronome status|start|stop|toggle|tempo BPM|beat N/D|volume N]"
                );
                println!("pianissimo lesson load FILE|status|next|previous|clear");
                println!("pianissimo practice status");
                Ok(())
            }
            _ => Err(format!("unknown command {mode}; see --help")),
        };
        if let Err(e) = result {
            eprintln!("pianissimo: {e}");
            std::process::exit(1);
        }
        return;
    }

    let cfg = Config::from_env();
    install_signal_handlers();
    let requests = control::Requests::default();
    let observed = control::Observed::default();
    let playing = control::Playing::default();
    let reference_requests = reference_playback::Requests::default();
    observed.lock().unwrap().piano = pianissimo_domain::Piano::Disconnected;
    let (mut capture, capture_sender) = exercise_capture::Capture::new();
    let _server = match control::Server::start(
        requests.clone(),
        capture_sender,
        observed.clone(),
        playing.clone(),
        reference_requests.clone(),
    ) {
        Ok(server) => Some(server),
        Err(e) => {
            log(&format!("metronome socket unavailable: {e}"));
            None
        }
    };
    let mut last_saved = None;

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
        if let Err(e) = run_session(
            &cfg,
            &requests,
            &observed,
            &playing,
            &reference_requests,
            &mut last_saved,
            &mut capture,
        ) {
            log(&format!("session error: {e}"));
        }
        if SHUTDOWN.load(Ordering::SeqCst) {
            break;
        }
        capture.wait_to_reconnect(&cfg.rec_dir, &mut last_saved, &observed);
    }
    // Fails any command still waiting for the recorder, which the control thread
    // would otherwise sit out before it can be joined.
    drop(capture);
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
