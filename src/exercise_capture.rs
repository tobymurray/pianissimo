//! Links takes to the practice session and handles review of saved takes.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use pianissimo_domain::{
    CaptureCommand, ContextUpdate, ExerciseLink, PracticePhase, PracticeProgress, PracticeState,
    TakeContext, TakePractice,
};

use crate::{
    control::Observed,
    recording::{self, Recorder, Toggle},
};

pub enum Command {
    Capture(CaptureCommand),
    Context(Box<ContextUpdate>),
}

pub struct Request {
    pub command: Command,
    pub reply: mpsc::Sender<Result<(), String>>,
    pub received: Instant,
    pub deadline: Instant,
}

/// Practice clocks keep running after the web service last reported them.
struct Progress {
    state: PracticeState,
    at: Instant,
}

impl Progress {
    fn now(&self, now: Instant) -> PracticeState {
        let elapsed = now.saturating_duration_since(self.at).as_micros() as u64;
        self.state.clone().after(elapsed)
    }
}

struct ActiveTake {
    context: TakeContext,
    number: u32,
    at_start: PracticeProgress,
    progress: Progress,
}

pub struct Capture {
    requests: mpsc::Receiver<Request>,
    context: Option<(TakeContext, Instant)>,
    active: Option<ActiveTake>,
    /// Highest take number saved here, by session and exercise.
    numbers: HashMap<(String, String), u32>,
    pub review_path: Option<PathBuf>,
}

impl Capture {
    pub fn new() -> (Self, mpsc::SyncSender<Request>) {
        let (sender, requests) = mpsc::sync_channel(2);
        (
            Self {
                requests,
                context: None,
                active: None,
                numbers: HashMap::new(),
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

    /// Starts or stops the recorder on behalf of the web interface.
    pub fn control(
        &self,
        command: &CaptureCommand,
        recorder: &mut Recorder,
        now: Instant,
    ) -> Result<Toggle, String> {
        match command {
            CaptureCommand::Start { exercise } => {
                if self.session().map(TakeContext::link).as_ref() != Some(exercise) {
                    return Err("That exercise is no longer being practiced.".into());
                }
                recorder.start_capture(now)
            }
            CaptureCommand::Stop { exercise } if self.active_link().as_ref() == Some(exercise) => {
                Ok(recorder.stop(now))
            }
            CaptureCommand::Stop { .. } => Err("That exercise is no longer recording.".into()),
            _ => unreachable!("Review commands run outside the MIDI lock."),
        }
    }

    fn session(&self) -> Option<&TakeContext> {
        self.context
            .as_ref()
            .map(|(context, _)| context)
            .filter(|context| context.practice.session_running)
    }

    pub fn active_link(&self) -> Option<ExerciseLink> {
        self.active.as_ref().map(|active| active.context.link())
    }

    /// Links the take that just started, whether the piano or the web interface
    /// started it. Without a running session the take stays unlinked.
    pub fn begin(&mut self, now: Instant) {
        self.active = None;
        let Some(context) = self.session().cloned() else {
            return;
        };
        let progress = Progress {
            state: context.practice.clone(),
            at: self.context.as_ref().map_or(now, |(_, at)| *at),
        };
        let saved = self.numbers.get(&number_key(&context)).copied();
        self.active = Some(ActiveTake {
            number: saved.unwrap_or(0).max(context.last_take_number) + 1,
            at_start: PracticeProgress::from(&progress.now(now)),
            progress,
            context,
        });
        self.review_path = None;
    }

    pub fn finish(&mut self, now: Instant) -> Option<TakePractice> {
        let active = self.active.take()?;
        let at_stop = PracticeProgress::from(&active.progress.now(now));
        Some(TakePractice {
            session_id: active.context.session_id,
            take_number: active.number,
            lesson_id: active.context.lesson_id,
            lesson_title: active.context.lesson_title,
            exercise: active.context.exercise,
            at_start: active.at_start,
            at_stop,
        })
    }

    /// Discarded takes keep their number, so record it as soon as a take is saved.
    pub fn saved(&mut self, practice: &TakePractice, path: PathBuf) {
        let exercise = practice.exercise.id.clone().unwrap_or_default();
        self.numbers.insert(
            (practice.session_id.clone(), exercise),
            practice.take_number,
        );
        self.review_path = Some(path);
    }

    fn set_context(&mut self, context: Option<TakeContext>, at: Instant) {
        if let Some(active) = &mut self.active {
            match &context {
                Some(next) if next.session_id == active.context.session_id => {
                    let mut state = next.practice.clone();
                    // The repetitions belong to the recorded exercise after navigation.
                    if next.exercise.id != active.context.exercise.id {
                        state.repetitions_target = active.progress.state.repetitions_target;
                        state.repetitions_total = active.progress.state.repetitions_total;
                    }
                    active.progress = Progress { state, at };
                }
                _ => {
                    let mut state = active.progress.now(at);
                    state.session_running = false;
                    state.phase = PracticePhase::Paused;
                    active.progress = Progress { state, at };
                }
            }
        }
        if let Some(context) = &context {
            self.numbers
                .retain(|(session, _), _| *session == context.session_id);
        }
        self.context = context.map(|context| (context, at));
    }

    /// Handles requests that leave the recorder alone. Returns `None` for the others.
    pub fn handle(
        &mut self,
        request: &Request,
        rec_dir: &Path,
        last_saved: &mut Option<(PathBuf, Instant)>,
        observed: &Observed,
    ) -> Option<Result<(), String>> {
        match &request.command {
            Command::Context(update) => {
                self.set_context(update.context.clone(), request.received);
                observed.lock().unwrap().context_token = Some(update.token.clone());
                Some(Ok(()))
            }
            Command::Capture(CaptureCommand::Comment { id, comment }) => {
                let result = recording::set_comment(rec_dir, id, comment);
                if result.is_ok() {
                    observed.lock().unwrap().recordings_revision += 1;
                }
                Some(result)
            }
            Command::Capture(CaptureCommand::Keep { id }) => {
                Some(self.review(id, false, rec_dir, last_saved, observed))
            }
            Command::Capture(CaptureCommand::Discard { id }) => {
                Some(self.review(id, true, rec_dir, last_saved, observed))
            }
            Command::Capture(CaptureCommand::Start { .. } | CaptureCommand::Stop { .. }) => None,
        }
    }

    /// Review applies only to the exact exercise take the recorder just published.
    fn review(
        &mut self,
        id: &str,
        discard: bool,
        rec_dir: &Path,
        last_saved: &mut Option<(PathBuf, Instant)>,
        observed: &Observed,
    ) -> Result<(), String> {
        let path = self
            .review_path
            .as_ref()
            .filter(|path| path.file_stem().and_then(|name| name.to_str()) == Some(id))
            .ok_or("That exercise take is no longer awaiting review.")?;
        if discard {
            let dest = recording::trash_file(rec_dir, path)
                .map_err(|error| format!("Could not discard the take: {error}"))?;
            crate::log(&format!("DISCARDED exercise take -> {}", dest.display()));
            if last_saved.as_ref().is_some_and(|(last, _)| last == path) {
                *last_saved = None;
            }
        }
        self.review_path = None;
        let mut state = observed.lock().unwrap();
        state.exercise_capture = None;
        if discard {
            state.recordings_revision += 1;
        }
        Ok(())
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
                    .handle(&request, rec_dir, last_saved, observed)
                    .unwrap_or_else(|| Err("Piano disconnected.".into()));
                let _ = request.reply.send(result);
            }
            if Instant::now() >= reconnect {
                break;
            }
        }
    }
}

fn number_key(context: &TakeContext) -> (String, String) {
    (
        context.session_id.clone(),
        context.exercise.id.clone().unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn context(exercise: &str, practice: PracticeState, last_take_number: u32) -> TakeContext {
        TakeContext {
            session_id: "2026-12-30_10-15-00".into(),
            lesson_id: "warm-up".into(),
            lesson_title: "Warm-up".into(),
            exercise: serde_json::from_value(
                json!({"id": exercise, "title": exercise, "repetitions": 4}),
            )
            .unwrap(),
            practice,
            last_take_number,
        }
    }

    fn practicing(session_us: u64, active_us: u64, repetitions: u32) -> PracticeState {
        PracticeState {
            session_id: Some("2026-12-30_10-15-00".into()),
            phase: PracticePhase::Active,
            session_us,
            active_us,
            session_running: true,
            repetitions_target: 4,
            repetitions_total: repetitions,
            ..PracticeState::default()
        }
    }

    #[test]
    fn progress_follows_the_recorded_exercise_until_its_session_ends() {
        let (mut capture, _requests) = Capture::new();
        let t = Instant::now();
        let at = |seconds| t + Duration::from_secs(seconds);
        capture.set_context(
            Some(context("scale", practicing(60_000_000, 40_000_000, 1), 0)),
            at(0),
        );
        capture.begin(at(5));
        // Another repetition, then navigation to a different, idle exercise.
        capture.set_context(
            Some(context("scale", practicing(70_000_000, 50_000_000, 2), 0)),
            at(10),
        );
        let paused = PracticeState {
            phase: PracticePhase::Ready,
            ..practicing(80_000_000, 60_000_000, 0)
        };
        capture.set_context(Some(context("chords", paused, 0)), at(20));
        // Loading another lesson ends the session and freezes both clocks.
        capture.set_context(None, at(30));
        let practice = capture.finish(at(45)).unwrap();
        assert_eq!(practice.link().exercise_id, "scale");
        assert_eq!(practice.at_start.session_elapsed_us, 65_000_000);
        assert_eq!(practice.at_start.active_practice_us, 40_000_000);
        assert_eq!(practice.at_start.completed_repetitions, 1);
        assert_eq!(practice.at_stop.session_elapsed_us, 90_000_000);
        assert_eq!(practice.at_stop.active_practice_us, 60_000_000);
        assert_eq!(practice.at_stop.completed_repetitions, 2);
        assert_eq!(practice.completed_repetitions(), Some(1));
        assert!(capture.finish(at(46)).is_none());
    }

    #[test]
    fn numbers_continue_after_a_discard_and_after_either_service_restarts() {
        let (mut capture, _requests) = Capture::new();
        let now = Instant::now();
        let scale = |last| Some(context("scale", practicing(0, 0, 0), last));
        let mut next = |update| {
            capture.set_context(update, now);
            capture.begin(now);
            let practice = capture.finish(now).unwrap();
            capture.saved(&practice, PathBuf::new());
            practice.take_number
        };
        assert_eq!(next(scale(0)), 1);
        // The web service has yet to observe the first take.
        assert_eq!(next(scale(0)), 2);
        assert_eq!(next(Some(context("chords", practicing(0, 0, 0), 0))), 1);
        // A restarted recorder relies on the number the web service remembers.
        assert_eq!(next(scale(7)), 8);
    }

    #[test]
    fn takes_outside_a_running_session_stay_unlinked() {
        let (mut capture, _requests) = Capture::new();
        let now = Instant::now();
        capture.begin(now);
        assert!(capture.active_link().is_none());
        let finished = PracticeState {
            session_running: false,
            session_finished: true,
            ..practicing(0, 0, 4)
        };
        capture.set_context(Some(context("scale", finished, 0)), now);
        capture.begin(now);
        assert!(capture.finish(now).is_none());
    }

    #[test]
    fn repetitions_in_a_take_are_unknown_until_the_student_marks_one() {
        let (mut capture, _requests) = Capture::new();
        let now = Instant::now();
        capture.set_context(Some(context("scale", practicing(0, 0, 2), 0)), now);
        capture.begin(now);
        let unmarked = capture.finish(now).unwrap();
        assert_eq!(unmarked.at_stop.completed_repetitions, 2);
        assert_eq!(unmarked.completed_repetitions(), None);
    }
}
