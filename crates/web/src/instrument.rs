use std::{io, path::Path, time::Duration};

use pianissimo_domain::{CaptureCommand, MetronomeCommand, Recorder};
use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};

async fn exchange(path: &Path, command: &str, wait: Duration) -> io::Result<String> {
    timeout(wait, async {
        let mut stream = UnixStream::connect(path).await?;
        stream.write_all(command.as_bytes()).await?;
        stream.write_all(b"\n").await?;
        let mut line = String::new();
        BufReader::new(stream.take(8192))
            .read_line(&mut line)
            .await?;
        Ok(line)
    })
    .await?
}

pub async fn observe(path: &Path) -> io::Result<Recorder> {
    let line = exchange(path, "observe", Duration::from_secs(2)).await?;
    serde_json::from_str(&line).map_err(io::Error::other)
}

#[derive(Deserialize)]
struct Reply {
    ok: bool,
    error: Option<String>,
}

async fn send(path: &Path, command: &str) -> Result<(), String> {
    let line = exchange(path, command, Duration::from_secs(7))
        .await
        .map_err(|error| format!("Recorder control socket: {error}"))?;
    let reply: Reply =
        serde_json::from_str(&line).map_err(|error| format!("Recorder response: {error}"))?;
    if reply.ok {
        Ok(())
    } else {
        Err(reply
            .error
            .unwrap_or_else(|| "The recorder rejected the command.".into()))
    }
}

pub async fn apply(path: &Path, command: MetronomeCommand) -> Result<(), String> {
    use MetronomeCommand::*;
    let command = match command {
        Running { running: true } => "start".into(),
        Running { running: false } => "stop".into(),
        Tempo { bpm } => format!("tempo {bpm}"),
        AdjustTempo { delta } => format!("tempo {delta:+}"),
        Meter { meter } => format!("beat {meter}"),
        Volume { volume } => format!("volume {volume}"),
        Target { bpm, meter } => {
            send(path, &format!("beat {meter}")).await?;
            format!("tempo {bpm}")
        }
    };
    send(path, &command).await
}

/// Runs under the instrument lock so defaults and manual writes share one queue.
pub async fn apply_exercise_tempo(app: &crate::state::App) {
    let pending = app.model().take_exercise_tempo();
    let Some(bpm) = pending else { return };
    let result = apply(&app.daemon, MetronomeCommand::Tempo { bpm }).await;
    if let Ok(observed) = observe(&app.daemon).await {
        app.model().observe_recorder(observed);
    }
    if let Err(message) = result {
        app.failed(
            "metronome",
            &format!("Could not set exercise tempo to {bpm} BPM: {message}"),
        );
    }
}

pub async fn capture(path: &Path, command: &CaptureCommand) -> Result<(), String> {
    let payload = serde_json::to_string(command).map_err(|error| error.to_string())?;
    send(path, &format!("capture {payload}")).await
}
