//! One newline-delimited command and one JSON reply per local connection.
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use pianissimo_domain::{CaptureCommand, Recorder};
use piano_sysex::fp10::{Meter, Tempo, Volume};
use serde_json::{json, Value};

use crate::exercise_capture;
use crate::metronome::{state_json, Command, Request};
use crate::SHUTDOWN;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(6);
const IO_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_LINE: usize = 2048;

pub type Requests = Arc<Mutex<Option<mpsc::SyncSender<Request>>>>;
pub type Observed = Arc<Mutex<Recorder>>;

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
                            let _ = serve(stream, &requests, &capture, &observed);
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
    while line.len() < MAX_LINE && Instant::now() < deadline {
        stream
            .set_read_timeout(Some(
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))
            .map_err(|e| e.to_string())?;
        let mut byte = [0];
        stream
            .read_exact(&mut byte)
            .map_err(|e| format!("reading command: {e}"))?;
        if byte[0] == b'\n' {
            return String::from_utf8(line).map_err(|_| "command must be UTF-8".into());
        }
        line.push(byte[0]);
    }
    Err("command too long or incomplete".into())
}

fn serve(
    mut stream: UnixStream,
    requests: &Requests,
    capture: &mpsc::SyncSender<exercise_capture::Request>,
    observed: &Observed,
) -> io::Result<()> {
    let line = read_command(&mut stream);
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    if line.as_deref().is_ok_and(|line| line == "observe") {
        return writeln!(stream, "{}", json!(&*observed.lock().unwrap()));
    }
    if let Some(payload) = line
        .as_deref()
        .ok()
        .and_then(|line| line.strip_prefix("capture "))
    {
        let result = capture_command(capture, payload);
        let reply = match result {
            Ok(()) => json!({"ok": true}),
            Err(message) => json!({"ok": false, "error": message}),
        };
        return writeln!(stream, "{reply}");
    }
    let result = line.and_then(|line| parse(&line)).and_then(|command| {
        let queue = requests
            .lock()
            .unwrap()
            .clone()
            .ok_or("piano disconnected")?;
        let (reply, response) = mpsc::channel();
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        queue
            .try_send(Request {
                command,
                reply,
                deadline,
            })
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => "metronome busy",
                mpsc::TrySendError::Disconnected(_) => "piano disconnected",
            })?;
        response
            .recv_timeout(COMMAND_TIMEOUT)
            .map_err(|_| "piano disconnected or metronome command timed out")?
    });
    let reply = match result {
        Ok(state) => json!({"ok": true, "state": state_json(state)}),
        Err(message) => json!({"ok": false, "error": message}),
    };
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    writeln!(stream, "{reply}")
}

fn capture_command(
    queue: &mpsc::SyncSender<exercise_capture::Request>,
    payload: &str,
) -> Result<(), String> {
    let command: CaptureCommand = serde_json::from_str(payload)
        .map_err(|error| format!("Invalid capture command: {error}"))?;
    command.validate()?;
    let (reply, response) = mpsc::channel();
    queue
        .try_send(exercise_capture::Request {
            command,
            reply,
            deadline: Instant::now() + COMMAND_TIMEOUT,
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
