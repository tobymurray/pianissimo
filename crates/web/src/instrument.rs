use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

use pianissimo_domain::{CaptureCommand, MetronomeCommand, Recorder, RecorderObservation};
use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::{interval, timeout, MissedTickBehavior},
};

use crate::state::App;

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

pub async fn observe(path: &Path) -> io::Result<RecorderObservation> {
    let line = exchange(path, "observe", Duration::from_secs(2)).await?;
    serde_json::from_str(&line).map_err(io::Error::other)
}

/// Collect any last notes from the current exercise before changing context.
pub async fn collect_playing(app: &App) {
    if !app
        .model()
        .practice
        .snapshot(Instant::now())
        .session_running
    {
        return;
    }
    let Ok(_guard) = app.instrument_lock.try_lock() else {
        return;
    };
    if let Ok(Ok(observation)) = timeout(Duration::from_millis(120), observe(&app.daemon)).await {
        app.model().observe_instrument(observation);
    }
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
pub async fn apply_exercise_tempo(app: &App) {
    let pending = app.model().take_exercise_tempo();
    let Some(bpm) = pending else { return };
    let result = apply(&app.daemon, MetronomeCommand::Tempo { bpm }).await;
    if let Ok(observed) = observe(&app.daemon).await {
        app.model().observe_instrument(observed);
    }
    if let Err(message) = result {
        app.failed(
            "metronome",
            &format!("Could not set exercise tempo to {bpm} BPM: {message}"),
        );
    }
}

pub async fn reference(
    path: &Path,
    command: &pianissimo_domain::reference::DaemonCommand,
) -> Result<(), String> {
    let payload = serde_json::to_string(command).map_err(|error| error.to_string())?;
    send(path, &format!("reference {payload}")).await
}

/// Called under the instrument lock before committing a different exercise.
pub async fn stop_reference(app: &App) -> Result<(), String> {
    if app.model().recorder.reference.exercise_id.is_some() {
        reference(
            &app.daemon,
            &pianissimo_domain::reference::DaemonCommand::Stop,
        )
        .await?;
        let observation = observe(&app.daemon)
            .await
            .map_err(|error| error.to_string())?;
        app.model().observe_instrument(observation);
    }
    Ok(())
}

pub async fn capture(path: &Path, command: &CaptureCommand) -> Result<(), String> {
    let payload = serde_json::to_string(command).map_err(|error| error.to_string())?;
    send(path, &format!("capture {payload}")).await
}

/// Tells the recorder about the session so it can link takes started at the
/// piano. Runs under the instrument lock, and does nothing when up to date.
pub async fn sync_context(app: &App) -> Result<(), String> {
    let Some(update) = app.model().stale_context() else {
        return Ok(());
    };
    let payload = serde_json::to_string(&update).map_err(|error| error.to_string())?;
    send(&app.daemon, &format!("context {payload}")).await?;
    app.model().recorder.context_token = Some(update.token);
    Ok(())
}

/// Follows the recorder and keeps it and the session files up to date.
pub async fn follow(app: App) {
    let mut ticks = interval(Duration::from_millis(300));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut missed = 0_u8;
    loop {
        tokio::select! {
            _ = ticks.tick() => {}
            _ = app.session_changed.notified() => {}
        }
        if let Ok(_guard) = app.instrument_lock.try_lock() {
            match observe(&app.daemon).await {
                Ok(next) => {
                    missed = 0;
                    app.model().observe_instrument(next);
                    // The recorder's snapshot shows whether to try again.
                    let _ = sync_context(&app).await;
                    apply_exercise_tempo(&app).await;
                }
                Err(error) => {
                    missed = missed.saturating_add(1);
                    if missed >= 2
                        || matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        )
                    {
                        app.model().observe_recorder(Recorder::default());
                    }
                }
            }
            app.model().end_idle_session(Instant::now());
            // Under the lock, so a take that fails to start leaves no session behind.
            if app.model().session_unsaved() {
                if let Err(error) = app.save_sessions().await {
                    eprintln!("pianissimo-web: saving the session: {error}");
                    app.failed("session", "The practice session could not be saved.");
                }
            }
        }
    }
}
