//! Clocks, repetitions, and comments of the current practice session.
use std::time::{Duration, Instant};

use jiff::Timestamp;
use pianissimo_domain::{
    normalize_comment, validate_comment, validate_repetitions, CompletionStatus, ExerciseRecord,
    Lesson, LessonSelection, PracticeAction, PracticePhase, PracticeState, SessionRecord,
    SessionStatus, SESSION_SCHEMA_VERSION,
};

const PLAYING_IDLE: Duration = Duration::from_secs(30);

#[derive(Clone, Default)]
struct Progress {
    exercise_id: String,
    title: String,
    phase: PracticePhase,
    target: u16,
    /// Chosen after the session finished, whose own record keeps its target.
    next_target: Option<u16>,
    completed: u16,
    /// Repetitions completed in earlier passes through the exercise.
    earlier: u32,
    active: Duration,
    played: bool,
    last_take: u32,
    comment: Option<String>,
}

pub struct NewSession {
    pub id: String,
    pub started_at: Timestamp,
}

#[derive(Clone)]
struct Session {
    id: String,
    started_at: Timestamp,
    start: Instant,
    end: Option<Instant>,
}

impl Session {
    fn elapsed(&self, now: Instant) -> Duration {
        self.end
            .unwrap_or(now)
            .saturating_duration_since(self.start)
    }
}

#[derive(Clone, Default)]
pub struct Practice {
    exercises: Vec<Progress>,
    selected: usize,
    session: Option<Session>,
    input_since: Option<Instant>,
    last_key: Option<Instant>,
    manually_paused: bool,
}

impl Practice {
    pub fn new(selection: &LessonSelection) -> Self {
        let exercises = selection.lesson.as_ref().map_or_else(Vec::new, |lesson| {
            lesson
                .exercises
                .iter()
                .map(|exercise| Progress {
                    exercise_id: exercise.id.clone().unwrap_or_default(),
                    title: exercise.title.clone(),
                    target: exercise.repetitions,
                    ..Progress::default()
                })
                .collect()
        });
        Self {
            exercises,
            selected: selection.exercise_index,
            ..Self::default()
        }
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session.as_ref().map(|session| session.id.as_str())
    }

    fn running(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.end.is_none())
    }

    pub fn select(&mut self, index: usize, now: Instant) {
        if self.selected != index {
            self.pause(now);
            self.selected = index;
        }
    }

    pub fn snapshot(&self, now: Instant) -> PracticeState {
        let running = self.running();
        let progress = self.exercises.get(self.selected);
        PracticeState {
            session_id: self.session_id().map(Into::into),
            phase: progress.map_or(PracticePhase::Ready, |p| p.phase),
            session_us: micros(
                self.session
                    .as_ref()
                    .map_or(Duration::ZERO, |s| s.elapsed(now)),
            ),
            active_us: micros(self.active()),
            exercise_active_us: progress.map_or(0, |progress| micros(progress.active)),
            recent_playing_us: self.last_key.map_or(0, |last| {
                micros(PLAYING_IDLE.saturating_sub(now.saturating_duration_since(last)))
            }),
            session_running: running,
            session_finished: self.session.is_some() && !running,
            repetitions_target: progress.map_or(0, |p| p.next_target.unwrap_or(p.target)),
            repetitions_completed: progress.map_or(0, |p| p.completed),
            repetitions_total: progress.map_or(0, Progress::repetitions),
            comment: progress.and_then(|p| p.comment.clone()),
        }
    }

    pub fn record(&self, lesson: &Lesson, now: Instant) -> Option<SessionRecord> {
        let session = self.session.as_ref()?;
        let elapsed = session.elapsed(now);
        Some(SessionRecord {
            schema_version: SESSION_SCHEMA_VERSION,
            session_id: session.id.clone(),
            lesson_id: lesson.recording_id(),
            lesson_title: lesson.title.clone(),
            status: if session.end.is_some() {
                SessionStatus::Finished
            } else {
                SessionStatus::InProgress
            },
            started_at: utc(session.started_at),
            // Follows the monotonic clock, so it always agrees with the elapsed time.
            ended_at: session
                .end
                .and_then(|_| session.started_at.checked_add(elapsed).ok())
                .map(utc),
            elapsed_us: micros(elapsed),
            active_practice_us: micros(self.active()),
            exercises: self
                .exercises
                .iter()
                .map(|progress| ExerciseRecord {
                    exercise_id: progress.exercise_id.clone(),
                    title: progress.title.clone(),
                    active_practice_us: micros(progress.active),
                    target_repetitions: progress.target,
                    completed_repetitions: progress.repetitions(),
                    completion_status: progress.completion(),
                    student_comments: progress.comment.clone(),
                    takes_recorded: progress.last_take,
                })
                .collect(),
        })
    }

    pub fn last_take_number(&self) -> u32 {
        self.exercises
            .get(self.selected)
            .map_or(0, |progress| progress.last_take)
    }

    pub fn apply(
        &mut self,
        action: PracticeAction,
        now: Instant,
        new_session: impl FnOnce() -> NewSession,
    ) -> Result<(), String> {
        use PracticeAction::*;
        use PracticePhase as Phase;
        let phase = self
            .exercises
            .get(self.selected)
            .ok_or("Load a lesson before starting practice.")?
            .phase;
        match &action {
            FinishSession => {
                if !self.running() {
                    return Err("There is no running session.".into());
                }
                self.finish(now);
                return Ok(());
            }
            Comment {
                exercise_id,
                comment,
            } => {
                validate_comment(comment)?;
                if self.session.is_none() {
                    return Err("Start practicing before adding a comment.".into());
                }
                let progress = self
                    .exercises
                    .iter_mut()
                    .find(|progress| progress.exercise_id == *exercise_id)
                    .ok_or("That exercise is not part of this session.")?;
                progress.comment = normalize_comment(comment);
                return Ok(());
            }
            _ => {}
        }
        let finished = self.session.is_some() && !self.running();
        if finished && matches!(action, Start) {
            self.open(new_session(), now);
            self.resume(now);
            return Ok(());
        }
        if finished && !matches!(action, Repetitions { .. }) {
            return Err("Start a new session to continue practicing.".into());
        }
        let progress = &mut self.exercises[self.selected];
        match (action, progress.phase) {
            (Repetitions { count }, _) => {
                validate_repetitions(count)?;
                if finished {
                    progress.next_target = Some(count);
                    return Ok(());
                }
                if count <= progress.completed {
                    return Err(
                        "Set a target greater than the repetitions already completed.".into(),
                    );
                }
                progress.target = count;
                if progress.phase == Phase::Complete {
                    progress.phase = Phase::BetweenRepetitions;
                }
            }
            (Start, Phase::Ready | Phase::Complete | Phase::BetweenRepetitions)
            | (Resume, Phase::Paused) => {
                if progress.phase == Phase::Complete {
                    progress.earlier += u32::from(progress.completed);
                    progress.completed = 0;
                    progress.phase = Phase::Ready;
                }
                if self.session.is_none() {
                    self.open(new_session(), now);
                }
                self.resume(now);
            }
            (Pause, Phase::Active) => {
                self.manually_paused = true;
                self.pause(now);
            }
            (Complete, Phase::Active | Phase::Paused) => {
                self.pause(now);
                let progress = &mut self.exercises[self.selected];
                progress.completed += 1;
                progress.phase = if progress.completed == progress.target {
                    Phase::Complete
                } else {
                    Phase::BetweenRepetitions
                };
                if self
                    .exercises
                    .iter()
                    .all(|progress| progress.phase == Phase::Complete)
                {
                    self.finish(now);
                }
            }
            _ => {
                return Err(format!(
                    "That action is unavailable while practice is {phase:?}."
                ))
            }
        }
        Ok(())
    }

    /// Recording counts as practice, so the student needs no separate start.
    pub fn begin_take(&mut self, now: Instant, new_session: impl FnOnce() -> NewSession) {
        if !self.running() {
            self.open(new_session(), now);
        }
        self.resume(now);
    }

    /// Covers takes started at the piano. Returns whether anything changed.
    pub fn take_started(&mut self, exercise_id: &str, now: Instant) -> bool {
        let selected = self
            .exercises
            .get(self.selected)
            .is_some_and(|progress| progress.exercise_id == exercise_id);
        self.running() && selected && self.resume(now)
    }

    /// Returns whether the take belongs to this session.
    pub fn take_saved(&mut self, session_id: &str, exercise_id: &str, number: u32) -> bool {
        if self.session_id() != Some(session_id) {
            return false;
        }
        let progress = self
            .exercises
            .iter_mut()
            .find(|progress| progress.exercise_id == exercise_id);
        if let Some(progress) = progress {
            progress.last_take = progress.last_take.max(number);
        }
        true
    }

    /// Stops both clocks. Does nothing without a running session.
    pub fn finish(&mut self, now: Instant) {
        self.pause(now);
        if let Some(session) = &mut self.session {
            session.end.get_or_insert(now);
        }
    }

    fn open(&mut self, session: NewSession, now: Instant) {
        for progress in &mut self.exercises {
            *progress = Progress {
                exercise_id: std::mem::take(&mut progress.exercise_id),
                title: std::mem::take(&mut progress.title),
                target: progress.next_target.unwrap_or(progress.target),
                ..Progress::default()
            };
        }
        self.session = Some(Session {
            id: session.id,
            started_at: session.started_at,
            start: now,
            end: None,
        });
        self.manually_paused = false;
        self.stop_playing(now);
    }

    fn resume(&mut self, now: Instant) -> bool {
        let Some(progress) = self.exercises.get_mut(self.selected) else {
            return false;
        };
        if matches!(
            progress.phase,
            PracticePhase::Active | PracticePhase::Complete
        ) {
            return false;
        }
        progress.phase = PracticePhase::Active;
        self.manually_paused = false;
        self.stop_playing(now);
        true
    }

    fn pause(&mut self, now: Instant) {
        if let Some(progress) = self.exercises.get_mut(self.selected) {
            if progress.phase == PracticePhase::Active {
                progress.phase = PracticePhase::Paused;
            }
        }
        self.stop_playing(now);
    }

    pub fn stop_playing(&mut self, now: Instant) -> bool {
        self.input_since = Some(now);
        self.break_playing()
    }

    pub fn break_playing(&mut self) -> bool {
        self.last_key.take().is_some()
    }

    pub fn key_activity(&mut self, at: Instant) -> bool {
        if !self.running()
            || self.manually_paused
            || self.input_since.is_some_and(|since| at < since)
            || self.last_key.is_some_and(|last| at < last)
        {
            return false;
        }
        let progress = &mut self.exercises[self.selected];
        if let Some(last) = self.last_key.replace(at) {
            let gap = at - last;
            if gap < PLAYING_IDLE {
                progress.active += gap;
            }
        }
        progress.played = true;
        if progress.phase != PracticePhase::Complete {
            progress.phase = PracticePhase::Active;
        }
        true
    }

    fn active(&self) -> Duration {
        self.exercises.iter().map(|progress| progress.active).sum()
    }
}

impl Progress {
    fn repetitions(&self) -> u32 {
        self.earlier + u32::from(self.completed)
    }

    fn completion(&self) -> CompletionStatus {
        if self.repetitions() >= u32::from(self.target) {
            CompletionStatus::Completed
        } else if !self.played && self.repetitions() == 0 && self.last_take == 0 {
            CompletionStatus::NotStarted
        } else {
            CompletionStatus::Partial
        }
    }
}

fn micros(duration: Duration) -> u64 {
    duration.as_micros() as u64
}

fn utc(time: Timestamp) -> String {
    format!("{time:.6}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use PracticeAction::*;

    fn selection() -> LessonSelection {
        let mut lesson: Lesson = serde_json::from_value(serde_json::json!({
            "schema_version": 1, "title": "Test", "exercises": [
                {"id": "first", "title": "First", "repetitions": 2},
                {"id": "second", "title": "Second"}
            ]
        }))
        .unwrap();
        lesson.assign_ids();
        LessonSelection {
            lesson: Some(lesson),
            exercise_index: 0,
        }
    }

    fn session(id: &str) -> NewSession {
        NewSession {
            id: id.into(),
            started_at: "2026-12-30T15:00:00Z".parse().unwrap(),
        }
    }

    #[test]
    fn session_runs_across_pauses_repetitions_and_exercise_navigation() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let selection = selection();
        let mut practice = Practice::new(&selection);
        for (action, seconds) in [
            (Start, 0),
            (Pause, 2),
            (Resume, 5),
            (Complete, 6),
            (Start, 9),
            (Complete, 10),
        ] {
            practice
                .apply(action, at(seconds), || session("one"))
                .unwrap();
            if matches!(seconds, 0 | 5 | 9) {
                practice.key_activity(at(seconds));
                practice.key_activity(at(seconds + 1));
            }
        }
        assert!(practice.snapshot(at(11)).session_running);
        assert_eq!(practice.snapshot(at(11)).repetitions_completed, 2);
        practice.select(1, at(12));
        practice
            .apply(Start, at(13), || unreachable!("session is running"))
            .unwrap();
        practice.key_activity(at(13));
        practice.key_activity(at(14));
        practice.select(0, at(14));
        practice.select(1, at(15));
        assert_eq!(practice.snapshot(at(15)).phase, PracticePhase::Paused);
        practice
            .apply(Resume, at(17), || unreachable!("session is running"))
            .unwrap();
        practice.key_activity(at(17));
        practice.key_activity(at(18));
        practice
            .apply(Complete, at(18), || unreachable!("session is running"))
            .unwrap();
        let end = practice.snapshot(at(25));
        assert_eq!(end.session_us, 18_000_000);
        assert_eq!(end.active_us, 5_000_000);
        assert!(end.session_finished);
        assert_eq!(end.repetitions_completed, 1);

        let record = practice
            .record(selection.lesson.as_ref().unwrap(), at(25))
            .unwrap();
        assert_eq!(record.status, SessionStatus::Finished);
        assert_eq!(
            record.ended_at.as_deref(),
            Some("2026-12-30T15:00:18.000000Z")
        );
        assert_eq!(record.active_practice_us, 5_000_000);
        let exercises: Vec<_> = record
            .exercises
            .iter()
            .map(|exercise| (exercise.active_practice_us, exercise.completion_status))
            .collect();
        assert_eq!(
            exercises,
            [
                (3_000_000, CompletionStatus::Completed),
                (2_000_000, CompletionStatus::Completed)
            ]
        );
    }

    #[test]
    fn repeating_an_exercise_keeps_earlier_repetitions_until_a_new_session() {
        let now = Instant::now();
        let mut practice = Practice::new(&selection());
        let mut apply = |action| {
            practice.apply(action, now, || session("next")).unwrap();
            practice.snapshot(now)
        };
        for action in [Start, Complete, Start, Complete, Start] {
            apply(action);
        }
        let repeated = apply(Complete);
        assert_eq!(repeated.repetitions_completed, 1);
        assert_eq!(repeated.repetitions_total, 3);
        apply(Comment {
            exercise_id: "first".into(),
            comment: " Better today. ".into(),
        });
        let finished = apply(FinishSession);
        assert_eq!(finished.comment.as_deref(), Some("Better today."));
        let fresh = apply(Start);
        assert_eq!(fresh.repetitions_total, 0);
        assert_eq!(fresh.comment, None);
        assert_eq!(fresh.repetitions_target, 2);
    }

    #[test]
    fn recording_opens_a_session_and_resumes_a_paused_exercise() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut practice = Practice::new(&selection());
        assert!(!practice.take_started("first", at(0)), "no session to join");
        practice.begin_take(at(0), || session("one"));
        assert_eq!(practice.snapshot(at(0)).phase, PracticePhase::Active);
        practice.key_activity(at(0));
        practice.key_activity(at(3));
        practice
            .apply(Pause, at(3), || unreachable!("session is running"))
            .unwrap();
        assert!(practice.take_started("first", at(5)));
        assert!(!practice.take_started("first", at(6)), "already active");
        practice.key_activity(at(5));
        practice.key_activity(at(7));
        assert_eq!(practice.snapshot(at(7)).active_us, 5_000_000);

        assert!(practice.take_saved("one", "first", 1));
        assert!(!practice.take_saved("another", "first", 9));
        assert_eq!(practice.last_take_number(), 1);
        practice.finish(at(8));
        practice.begin_take(at(9), || session("two"));
        assert_eq!(practice.session_id(), Some("two"));
        assert_eq!(practice.last_take_number(), 0);
    }

    #[test]
    fn playing_clock_bridges_short_rests_and_resumes_without_controls() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut practice = Practice::new(&selection());
        practice.apply(Start, at(0), || session("one")).unwrap();
        assert_eq!(practice.snapshot(at(5)).active_us, 0);
        for second in [5, 7, 12] {
            assert!(practice.key_activity(at(second)));
        }
        assert_eq!(practice.snapshot(at(41)).recent_playing_us, 1_000_000);
        assert_eq!(practice.snapshot(at(42)).recent_playing_us, 0);
        assert_eq!(practice.snapshot(at(42)).active_us, 7_000_000);
        assert!(practice.key_activity(at(42)));
        assert!(practice.key_activity(at(44)));
        assert_eq!(practice.snapshot(at(44)).active_us, 9_000_000);

        practice.select(1, at(45));
        assert!(!practice.key_activity(at(44)));
        assert!(practice.key_activity(at(48)));
        assert!(practice.key_activity(at(51)));
        let second = practice.snapshot(at(51));
        assert_eq!(second.exercise_active_us, 3_000_000);
        assert_eq!(second.active_us, 12_000_000);

        practice.select(0, at(53));
        assert!(practice.key_activity(at(55)));
        assert!(practice.key_activity(at(56)));
        assert_eq!(practice.snapshot(at(56)).exercise_active_us, 10_000_000);
        practice.apply(Pause, at(57), || unreachable!()).unwrap();
        assert!(!practice.key_activity(at(58)));
        assert_eq!(practice.snapshot(at(58)).recent_playing_us, 0);
        assert_eq!(practice.snapshot(at(58)).active_us, 13_000_000);
    }

    #[test]
    fn completion_follows_the_target_the_session_had() {
        let start = Instant::now();
        let selection = selection();
        let mut practice = Practice::new(&selection);
        let status = |practice: &Practice| {
            let lesson = selection.lesson.as_ref().unwrap();
            let exercises = practice.record(lesson, start).unwrap().exercises;
            exercises
                .iter()
                .map(|exercise| exercise.completion_status)
                .collect::<Vec<_>>()
        };
        let apply = |practice: &mut Practice, action, seconds| {
            let now = start + Duration::from_secs(seconds);
            practice.apply(action, now, || session("one")).unwrap();
        };
        use CompletionStatus::*;
        apply(&mut practice, Start, 0);
        apply(&mut practice, Complete, 1);
        assert_eq!(status(&practice), [Partial, NotStarted]);
        apply(&mut practice, Start, 2);
        apply(&mut practice, Complete, 3);
        assert_eq!(status(&practice), [Completed, NotStarted]);
        apply(&mut practice, Repetitions { count: 3 }, 4);
        assert_eq!(status(&practice), [Partial, NotStarted]);
        // A recording alone also counts as a start.
        practice.take_saved("one", "second", 1);
        assert_eq!(status(&practice), [Partial, Partial]);

        apply(&mut practice, Start, 6);
        apply(&mut practice, Complete, 7);
        apply(&mut practice, FinishSession, 8);
        // This target is for the next session.
        apply(&mut practice, Repetitions { count: 9 }, 9);
        assert_eq!(practice.snapshot(start).repetitions_target, 9);
        assert_eq!(status(&practice), [Completed, Partial]);
        apply(&mut practice, Start, 10);
        assert_eq!(practice.snapshot(start).repetitions_target, 9);
        assert_eq!(status(&practice), [NotStarted, NotStarted]);
    }
}
