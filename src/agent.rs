//! Agent commands use the web service's private Unix-domain HTTP listener.
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    time::Duration,
};

use pianissimo_domain::{API, LESSON_LIMIT, STORED_LESSON_LIMIT};

pub fn cli(args: &[String]) -> Result<(), String> {
    let mut body = Vec::new();
    let (method, path) = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["lesson", "load", file] => {
            if *file == "-" {
                std::io::stdin()
                    .take(LESSON_LIMIT as u64 + 1)
                    .read_to_end(&mut body)
            } else {
                File::open(file)
                    .map_err(|e| format!("opening {file}: {e}"))?
                    .take(LESSON_LIMIT as u64 + 1)
                    .read_to_end(&mut body)
            }
            .map_err(|e| format!("reading lesson: {e}"))?;
            if body.len() > LESSON_LIMIT {
                return Err("lesson exceeds 512 KiB".into());
            }
            ("PUT", "/lesson")
        }
        ["lesson", "status"] => ("GET", "/lesson"),
        ["lesson", "next"] => {
            body = br#"{"direction":"next"}"#.to_vec();
            ("POST", "/lesson/navigation")
        }
        ["lesson", "previous"] => {
            body = br#"{"direction":"previous"}"#.to_vec();
            ("POST", "/lesson/navigation")
        }
        ["lesson", "clear"] => ("DELETE", "/lesson"),
        ["practice", "status"] => ("GET", "/practice"),
        _ => {
            return Err("use lesson load FILE|status|next|previous|clear or practice status".into())
        }
    };
    let socket = match std::env::var_os("PIANISSIMO_WEB_SOCKET") {
        Some(path) => path.into(),
        None => PathBuf::from(std::env::var_os("HOME").ok_or("HOME is unset")?)
            .join(".local/state/pianissimo/web.sock"),
    };
    let mut stream = UnixStream::connect(&socket)
        .map_err(|e| format!("connecting to the web service at {}: {e}", socket.display()))?;
    let timeout = Some(Duration::from_secs(10));
    stream
        .set_read_timeout(timeout)
        .and_then(|_| stream.set_write_timeout(timeout))
        .map_err(|e| e.to_string())?;
    write!(stream, "{method} {API}{path} HTTP/1.0\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
        .and_then(|_| stream.write_all(&body)).map_err(|e| e.to_string())?;
    let mut response = String::new();
    stream
        .take(STORED_LESSON_LIMIT as u64)
        .read_to_string(&mut response)
        .map_err(|e| e.to_string())?;
    let (head, body) = response
        .split_once("\r\n\r\n")
        .ok_or("invalid HTTP response")?;
    if head
        .split_ascii_whitespace()
        .nth(1)
        .is_some_and(|status| status.starts_with('2'))
    {
        println!("{body}");
        Ok(())
    } else {
        let message =
            serde_json::from_str::<pianissimo_domain::ApiError>(body).map(|error| error.message);
        Err(message.unwrap_or_else(|_| body.trim().to_string()))
    }
}
