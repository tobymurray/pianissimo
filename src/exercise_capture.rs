use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use pianissimo_domain::{CaptureCommand, ExerciseLink};

use crate::{
    control::Observed,
    recording::{self, Recorder, Toggle},
};

pub struct Request {
    pub command: CaptureCommand,
    pub reply: mpsc::Sender<Result<(), String>>,
    pub deadline: Instant,
}

pub struct Capture {
    requests: mpsc::Receiver<Request>,
    pub active: Option<ExerciseLink>,
    pub review_path: Option<PathBuf>,
}

impl Capture {
    pub fn new() -> (Self, mpsc::SyncSender<Request>) {
        let (sender, requests) = mpsc::sync_channel(2);
        (
            Self {
                requests,
                active: None,
                review_path: None,
            },
            sender,
        )
    }

    pub fn next_request(&self) -> Option<Request> {
        self.requests
            .try_recv()
            .ok()
            .filter(|request| Instant::now() < request.deadline)
    }

    pub fn control(
        &mut self,
        command: &CaptureCommand,
        recorder: &mut Recorder,
        now: Instant,
    ) -> Result<Toggle, String> {
        match command {
            CaptureCommand::Start { exercise } => {
                let toggle = recorder.start_capture(now)?;
                self.active = Some(exercise.clone());
                self.review_path = None;
                Ok(toggle)
            }
            CaptureCommand::Stop { exercise } if self.active.as_ref() == Some(exercise) => {
                Ok(recorder.stop(now))
            }
            CaptureCommand::Stop { .. } => Err("That exercise is no longer recording.".into()),
            _ => unreachable!("Review commands run outside the MIDI lock."),
        }
    }

    /// Review applies only to the exact exercise take the recorder just published.
    pub fn review(
        &mut self,
        command: &CaptureCommand,
        rec_dir: &Path,
        last_saved: &mut Option<(PathBuf, Instant)>,
        observed: &Observed,
    ) -> Option<Result<(), String>> {
        let (id, discard) = match command {
            CaptureCommand::Keep { id } => (id, false),
            CaptureCommand::Discard { id } => (id, true),
            _ => return None,
        };
        let Some(path) = self
            .review_path
            .as_ref()
            .filter(|path| path.file_stem().and_then(|name| name.to_str()) == Some(id.as_str()))
        else {
            return Some(Err(
                "That exercise take is no longer awaiting review.".into()
            ));
        };
        if discard {
            match recording::trash_file(rec_dir, path) {
                Ok(dest) => {
                    crate::log(&format!("DISCARDED exercise take -> {}", dest.display()));
                    if last_saved.as_ref().is_some_and(|(last, _)| last == path) {
                        *last_saved = None;
                    }
                }
                Err(error) => return Some(Err(format!("Could not discard the take: {error}"))),
            }
        }
        self.review_path = None;
        let mut state = observed.lock().unwrap();
        state.exercise_capture = None;
        if discard {
            state.recordings_revision += 1;
        }
        Some(Ok(()))
    }

    pub fn wait_to_reconnect(
        &mut self,
        rec_dir: &Path,
        last_saved: &mut Option<(PathBuf, Instant)>,
        observed: &Observed,
    ) {
        let reconnect = Instant::now() + Duration::from_secs(2);
        while let Ok(request) = self
            .requests
            .recv_timeout(reconnect.saturating_duration_since(Instant::now()))
        {
            if Instant::now() < request.deadline {
                let result = self
                    .review(&request.command, rec_dir, last_saved, observed)
                    .unwrap_or_else(|| Err("Piano disconnected.".into()));
                let _ = request.reply.send(result);
            }
            if Instant::now() >= reconnect {
                break;
            }
        }
    }
}
