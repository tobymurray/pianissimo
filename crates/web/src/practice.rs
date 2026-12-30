use std::time::{Duration, Instant};

use pianissimo_domain::{
    validate_repetitions, LessonSelection, PracticeAction, PracticePhase, PracticeState,
};

#[derive(Default)]
struct Progress {
    phase: PracticePhase,
    target: u16,
    completed: u16,
}

#[derive(Default)]
pub struct Practice {
    exercises: Vec<Progress>,
    selected: usize,
    session_start: Option<Instant>,
    session_end: Option<Instant>,
    active_start: Option<Instant>,
    active: Duration,
}

impl Practice {
    pub fn new(selection: &LessonSelection) -> Self {
        let exercises = selection.lesson.as_ref().map_or_else(Vec::new, |lesson| {
            lesson
                .exercises
                .iter()
                .map(|exercise| Progress {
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

    pub fn select(&mut self, index: usize, now: Instant) {
        if self.active_start.is_some() {
            self.stop_active(now);
            self.exercises[self.selected].phase = PracticePhase::Paused;
        }
        self.selected = index;
    }

    pub fn snapshot(&self, now: Instant) -> PracticeState {
        let session = self.session_start.map_or(Duration::ZERO, |start| {
            self.session_end
                .unwrap_or(now)
                .saturating_duration_since(start)
        });
        let active = self.active
            + self
                .active_start
                .map_or(Duration::ZERO, |start| now.saturating_duration_since(start));
        let progress = self.exercises.get(self.selected);
        PracticeState {
            phase: progress.map_or(PracticePhase::Ready, |p| p.phase),
            session_ms: session.as_millis() as u64,
            active_ms: active.as_millis() as u64,
            session_running: self.session_start.is_some() && self.session_end.is_none(),
            session_finished: self.session_end.is_some(),
            repetitions_target: progress.map_or(0, |p| p.target),
            repetitions_completed: progress.map_or(0, |p| p.completed),
        }
    }

    pub fn apply(&mut self, action: PracticeAction, now: Instant) -> Result<(), String> {
        use PracticeAction::*;
        use PracticePhase as Phase;
        let phase = self
            .exercises
            .get(self.selected)
            .ok_or("Load a lesson before starting practice.")?
            .phase;
        if matches!(action, FinishSession) {
            if self.session_start.is_none() || self.session_end.is_some() {
                return Err("There is no running session.".into());
            }
            if self.active_start.is_some() {
                self.stop_active(now);
                self.exercises[self.selected].phase = Phase::Paused;
            }
            self.session_end = Some(now);
            return Ok(());
        }
        if self.session_end.is_some() && matches!(action, Start) {
            self.session_start = None;
            self.session_end = None;
            self.active = Duration::ZERO;
            for progress in &mut self.exercises {
                progress.phase = Phase::Ready;
                progress.completed = 0;
            }
        } else if self.session_end.is_some() && !matches!(action, Repetitions { .. }) {
            return Err("Start a new session to continue practicing.".into());
        }
        let progress = &mut self.exercises[self.selected];
        match (action, progress.phase) {
            (Repetitions { count }, _) => {
                validate_repetitions(count)?;
                if self.session_end.is_none() && count <= progress.completed {
                    return Err(
                        "Set a target greater than the repetitions already completed.".into(),
                    );
                }
                progress.target = count;
                if progress.phase == Phase::Complete
                    && count > progress.completed
                    && self.session_end.is_none()
                {
                    progress.phase = Phase::BetweenRepetitions;
                }
            }
            (Start, Phase::Ready | Phase::Complete | Phase::BetweenRepetitions)
            | (Resume, Phase::Paused) => {
                if progress.phase == Phase::Complete {
                    progress.completed = 0;
                }
                self.session_start.get_or_insert(now);
                self.active_start = Some(now);
                progress.phase = Phase::Active;
            }
            (Pause, Phase::Active) => {
                progress.phase = Phase::Paused;
                self.stop_active(now);
            }
            (Complete, Phase::Active | Phase::Paused) => {
                progress.completed += 1;
                progress.phase = if progress.completed == progress.target {
                    Phase::Complete
                } else {
                    Phase::BetweenRepetitions
                };
                self.stop_active(now);
                if self
                    .exercises
                    .iter()
                    .all(|progress| progress.phase == Phase::Complete)
                {
                    self.session_end = Some(now);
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

    fn stop_active(&mut self, now: Instant) {
        if let Some(start) = self.active_start.take() {
            self.active += now.saturating_duration_since(start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_runs_across_pauses_repetitions_and_exercise_navigation() {
        use PracticeAction::*;
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut practice = Practice {
            exercises: vec![
                Progress {
                    target: 2,
                    ..Progress::default()
                },
                Progress {
                    target: 1,
                    ..Progress::default()
                },
            ],
            ..Practice::default()
        };
        for (action, seconds) in [
            (Start, 0),
            (Pause, 2),
            (Resume, 5),
            (Complete, 6),
            (Start, 9),
            (Complete, 10),
        ] {
            practice.apply(action, at(seconds)).unwrap();
        }
        assert!(practice.snapshot(at(11)).session_running);
        assert_eq!(practice.snapshot(at(11)).repetitions_completed, 2);
        practice.select(1, at(12));
        practice.apply(Start, at(13)).unwrap();
        practice.select(0, at(14));
        practice.select(1, at(15));
        assert_eq!(practice.snapshot(at(15)).phase, PracticePhase::Paused);
        practice.apply(Resume, at(17)).unwrap();
        practice.apply(Complete, at(18)).unwrap();
        let end = practice.snapshot(at(25));
        assert_eq!(end.session_ms, 18_000);
        assert_eq!(end.active_ms, 6_000);
        assert!(end.session_finished);
        assert_eq!(end.repetitions_completed, 1);
    }
}
