//! One newline-delimited command and one JSON reply per local connection.
use std::collections::VecDeque;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pianissimo_domain::{
    CaptureCommand, ContextUpdate, KeyActivity, Recorder, RecorderObservation, STORED_LESSON_LIMIT,
};
use piano_sysex::fp10::{Meter, Tempo, Volume};
use serde_json::{json, Value};

use crate::metronome::{state_json, Command, Request};
use crate::SHUTDOWN;
use crate::{exercise_capture, reference_playback};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(6);
const IO_TIMEOUT: Duration = Duration::from_millis(500);
// A practice context embeds a complete exercise.
const MAX_LINE: usize = STORED_LESSON_LIMIT;

pub type Requests = Arc<Mutex<Option<mpsc::SyncSender<Request>>>>;
pub type Observed = Arc<Mutex<Recorder>>;

pub type Playing = Arc<Mutex<RecentKeys>>;

pub struct RecentKeys {
    generation: u128,
    sequence: u64,
    times: VecDeque<Instant>,
}

impl Default for RecentKeys {
    fn default() -> Self {
        Self {
            generation: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            sequence: 0,
            times: VecDeque::with_capacity(256),
        }
    }
}

impl RecentKeys {
    pub fn push(&mut self, at: Instant) {
        if self.times.len() == 256 {
            self.times.pop_front();
        }
        self.times.push_back(at);
        self.sequence += 1;
    }

    pub fn clear(&mut self) {
        self.times.clear();
    }

    fn snapshot(&self, now: Instant) -> KeyActivity {
        KeyActivity {
            generation: self.generation,
            last_sequence: self.sequence,
            ages_us: self
                .times
                .iter()
                .map(|at| now.saturating_duration_since(*at).as_micros() as u64)
                .collect(),
        }
    }
}

fn socket_path() -> io::Result<PathBuf> {
    if let Some(path) = std::env::var_os("PIANISSIMO_SOCKET") {
        let path = PathBuf::from(path);
        if path.is_absolute() && path.file_name().is_some() {
            return Ok(path);
        }
        return Err(io::Error::other(
            "PIANISSIMO_SOCKET must be an absolute path to a socket",
        ));
    }
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is unset"))?;
    Ok(PathBuf::from(home).join(".local/state/pianissimo/metronome.sock"))
}

pub struct Server {
    path: PathBuf,
    _lock: File,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    pub fn start(
        requests: Requests,
        capture: mpsc::SyncSender<exercise_capture::Request>,
        observed: Observed,
        playing: Playing,
        reference: reference_playback::Requests,
    ) -> io::Result<Self> {
        let path = socket_path()?;
        let parent = path.parent().unwrap();
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path.with_extension("lock"))?;
        lock.try_lock()?;
        match fs::symlink_metadata(&path) {
            Ok(entry) if entry.file_type().is_socket() => match UnixStream::connect(&path) {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "socket already in use",
                    ))
                }
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(&path)?,
                Err(e) => return Err(e),
            },
            Ok(_) => {
                return Err(io::Error::other(
                    "socket path already exists and is not a socket",
                ))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let thread = std::thread::Builder::new()
            .name("pianissimo-control".into())
            .spawn(move || {
                while !SHUTDOWN.load(std::sync::atomic::Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ =
                                serve(stream, &requests, &capture, &observed, &playing, &reference);
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(e) => {
                            crate::log(&format!("metronome socket failed: {e}"));
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            path,
            _lock: lock,
            thread: Some(thread),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        SHUTDOWN.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

fn parse(line: &str) -> Result<Command, String> {
    let words: Vec<_> = line.split_ascii_whitespace().collect();
    let command =
        match words.as_slice() {
            ["status"] => Command::Status,
            ["start"] => Command::Running(true),
            ["stop"] => Command::Running(false),
            ["toggle"] => Command::Toggle,
            ["tempo", value] if value.starts_with(['+', '-']) => Command::AdjustTempo(
                value
                    .parse()
                    .map_err(|_| "tempo adjustment must be a signed integer")?,
            ),
            ["tempo", value] => Command::Tempo(
                value
                    .parse()
                    .ok()
                    .and_then(|bpm| Tempo::new(bpm).ok())
                    .ok_or_else(|| format!("tempo must be {}–{} BPM", Tempo::MIN, Tempo::MAX))?,
            ),
            ["beat", value] => Command::Beat(
                value
                    .split_once('/')
                    .and_then(|(numerator, denominator)| {
                        let meter =
                            Meter::new(numerator.parse().ok()?, denominator.parse().ok()?).ok()?;
                        let (n, d) = meter.signature();
                        (format!("{n}/{d}") == *value).then_some(meter)
                    })
                    .ok_or("unsupported FP-10 beat; expected a supported meter in N/D form")?,
            ),
            ["volume", value] => Command::Volume(
                value
                    .parse()
                    .ok()
                    .and_then(|level| Volume::new(level).ok())
                    .ok_or("volume must be 1–10")?,
            ),
            _ => return Err(
                "expected status, start, stop, toggle, tempo BPM|+N|-N, beat N/D, or volume 1–10"
                    .into(),
            ),
        };
    Ok(command)
}

fn read_command(stream: &mut UnixStream) -> Result<String, String> {
    let deadline = Instant::now() + IO_TIMEOUT;
    let mut line = Vec::new();
    let mut chunk = [0; 8192];
    while line.len() < MAX_LINE && Instant::now() < deadline {
        stream
            .set_read_timeout(Some(
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))
            .map_err(|e| e.to_string())?;
        let count = match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("reading command: {e}")),
        };
        // Each connection carries one command, so nothing follows the newline.
        let end = chunk[..count].iter().position(|byte| *byte == b'\n');
        line.extend_from_slice(&chunk[..end.unwrap_or(count)]);
        if end.is_some() {
            return String::from_utf8(line).map_err(|_| "command must be UTF-8".into());
        }
    }
    Err("command too long or incomplete".into())
}

fn serve(
    mut stream: UnixStream,
    requests: &Requests,
    capture: &mpsc::SyncSender<exercise_capture::Request>,
    observed: &Observed,
    playing: &Playing,
    reference: &reference_playback::Requests,
) -> io::Result<()> {
    let line = read_command(&mut stream);
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    if line.as_deref().is_ok_and(|line| line == "observe") {
        let recorder = observed.lock().unwrap().clone();
        let key_activity = Some(playing.lock().unwrap().snapshot(Instant::now()));
        let response = RecorderObservation {
            recorder,
            key_activity,
        };
        return writeln!(stream, "{}", serde_json::to_string(&response)?);
    }
    let recorder_command = line.as_deref().ok().and_then(|line| {
        Some(match line.split_once(' ')? {
            ("capture", payload) => capture_command(payload),
            ("context", payload) => context_command(payload),
            _ => return None,
        })
    });
    if let Some(command) = recorder_command {
        let result = command.and_then(|command| send_to_recorder(capture, command));
        let reply = match result {
            Ok(()) => json!({"ok": true}),
            Err(message) => json!({"ok": false, "error": message}),
        };
        return writeln!(stream, "{reply}");
    }
    if let Some(payload) = line
        .as_deref()
        .ok()
        .and_then(|line| line.strip_prefix("reference "))
    {
        let result = send_reference(payload, reference, requests, observed);
        let reply = match result {
            Ok(state) => json!({"ok": true, "state": state}),
            Err(message) => json!({"ok": false, "error": message}),
        };
        return writeln!(stream, "{reply}");
    }
    let result = line.and_then(|line| parse(&line)).and_then(|command| {
        if matches!(command, Command::Running(true) | Command::Toggle)
            && observed.lock().unwrap().reference.active()
        {
            return Err("Stop the reference before starting the piano metronome.".into());
        }
        send_metronome(requests, command)
    });
    let reply = match result {
        Ok(state) => json!({"ok": true, "state": state_json(state)}),
        Err(message) => json!({"ok": false, "error": message}),
    };
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    writeln!(stream, "{reply}")
}

fn send_metronome(requests: &Requests, command: Command) -> crate::metronome::Reply {
    let queue = requests
        .lock()
        .unwrap()
        .clone()
        .ok_or("piano disconnected")?;
    let (reply, response) = mpsc::channel();
    queue
        .try_send(Request {
            command,
            reply,
            deadline: Instant::now() + COMMAND_TIMEOUT,
        })
        .map_err(|_| "Metronome busy or piano disconnected.")?;
    response
        .recv_timeout(COMMAND_TIMEOUT)
        .map_err(|_| "Piano disconnected or metronome command timed out.")?
}

fn send_reference(
    payload: &str,
    requests: &reference_playback::Requests,
    metronome: &Requests,
    observed: &Observed,
) -> Result<pianissimo_domain::reference::State, String> {
    use pianissimo_domain::reference::DaemonCommand;
    let command: DaemonCommand =
        serde_json::from_str(payload).map_err(|error| error.to_string())?;
    let queue = requests
        .lock()
        .unwrap()
        .clone()
        .ok_or("Piano disconnected.")?;
    let needs_click_stop = matches!(command, DaemonCommand::Play { .. } | DaemonCommand::Resume)
        && observed
            .lock()
            .unwrap()
            .piano
            .metronome()
            .is_some_and(|click| click.running);
    if needs_click_stop {
        send_metronome(metronome, Command::Running(false))?;
    }
    let (reply, response) = mpsc::channel();
    queue
        .try_send(reference_playback::Request {
            command,
            reply,
            deadline: Instant::now() + COMMAND_TIMEOUT,
        })
        .map_err(|_| "Reference player busy or piano disconnected.")?;
    response
        .recv_timeout(COMMAND_TIMEOUT)
        .map_err(|_| "Piano disconnected or playback command timed out.")?
}

fn capture_command(payload: &str) -> Result<exercise_capture::Command, String> {
    let command: CaptureCommand = serde_json::from_str(payload)
        .map_err(|error| format!("Invalid capture command: {error}"))?;
    command.validate()?;
    Ok(exercise_capture::Command::Capture(command))
}

fn context_command(payload: &str) -> Result<exercise_capture::Command, String> {
    let update: ContextUpdate = serde_json::from_str(payload)
        .map_err(|error| format!("Invalid practice context: {error}"))?;
    if let Some(context) = &update.context {
        // The IDs become part of a file name.
        context.link().validate()?;
    }
    Ok(exercise_capture::Command::Context(Box::new(update)))
}

fn send_to_recorder(
    queue: &mpsc::SyncSender<exercise_capture::Request>,
    command: exercise_capture::Command,
) -> Result<(), String> {
    let (reply, response) = mpsc::channel();
    let received = Instant::now();
    queue
        .try_send(exercise_capture::Request {
            command,
            reply,
            received,
            deadline: received + COMMAND_TIMEOUT,
        })
        .map_err(|_| "The recorder is busy or offline.")?;
    response
        .recv_timeout(COMMAND_TIMEOUT)
        .map_err(|_| "The capture command timed out.")?
}

pub fn cli(args: &[String]) -> Result<(), String> {
    let line = args.join(" ");
    parse(&line)?;
    let path = socket_path().map_err(|e| e.to_string())?;
    let mut stream =
        UnixStream::connect(&path).map_err(|e| format!("connecting to {}: {e}", path.display()))?;
    stream
        .set_read_timeout(Some(COMMAND_TIMEOUT + IO_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|e| e.to_string())?;
    writeln!(stream, "{line}").map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(stream)
        .take(4096)
        .read_line(&mut reply)
        .map_err(|e| e.to_string())?;
    let reply: Value =
        serde_json::from_str(&reply).map_err(|e| format!("invalid daemon reply: {e}"))?;
    if reply["ok"] == true {
        println!("{}", reply["state"]);
        Ok(())
    } else {
        Err(reply["error"]
            .as_str()
            .unwrap_or("invalid daemon reply")
            .to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_relative_tempo_and_checks_arguments() {
        assert_eq!(parse("tempo +5").unwrap(), Command::AdjustTempo(5));
        assert_eq!(parse("tempo -5").unwrap(), Command::AdjustTempo(-5));
        assert_eq!(
            parse("tempo 85").unwrap(),
            Command::Tempo(Tempo::new(85).unwrap())
        );
        assert_eq!(
            parse("beat 4/4").unwrap(),
            Command::Beat(Meter::new(4, 4).unwrap())
        );
        assert!(parse("beat 11/20").is_err());
        assert!(parse("beat 04/4").is_err());
        assert!(parse("tempo 10").is_ok());
        assert!(parse("tempo 500").is_ok());
        assert!(parse("tempo 9").is_err());
        assert!(parse("tempo 501").is_err());
        assert!(parse("volume 0").is_err());
        assert!(parse("start now").is_err());
    }
}
