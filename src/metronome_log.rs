//! Metronome states observed around a take.
use std::time::Instant;

use pianissimo_domain::{MetronomeChange, MetronomeReading, TakeTiming, TimingSource};

use crate::metronome::State;

// Roland's MIDI implementation chart lists Clock and real-time Commands as not
// transmitted, and the private notifications only report settings. A change is
// therefore placed between two reads, and beats are never recorded.
pub const TIMING: TakeTiming = TakeTiming {
    midi_events: TimingSource::Measured,
    metronome_changes: TimingSource::Estimated,
    metronome_beats: TimingSource::Unavailable,
};

#[derive(Default)]
pub struct MetronomeLog {
    current: Option<Observation>,
    /// When the last successful read began.
    last_read: Option<Instant>,
    active: Option<Observations>,
}

#[derive(Clone, Copy)]
struct Observation {
    /// The state was still the previous one when the read before this began.
    not_before: Option<Instant>,
    at: Instant,
    state: Option<State>,
}

/// The state a take began with, then each different one read during the take.
#[derive(Default)]
pub struct Observations {
    initial: Option<Observation>,
    changes: Vec<Observation>,
}

impl MetronomeLog {
    /// Notes the result of a read that began at `asked` and has just completed.
    pub fn observe(&mut self, asked: Instant, state: Option<State>) {
        self.observe_at(asked, Instant::now(), state);
    }

    fn observe_at(&mut self, asked: Instant, at: Instant, state: Option<State>) {
        let next = Observation {
            not_before: self.last_read,
            at,
            state,
        };
        if state.is_some() {
            self.last_read = Some(asked);
        }
        let previous = self.current.replace(next);
        if let Some(active) = &mut self.active {
            if previous.and_then(|o| o.state) != state {
                active.changes.push(next);
            }
        }
    }

    pub fn start(&mut self) {
        self.active = Some(Observations {
            initial: self.current,
            changes: Vec::new(),
        });
    }

    pub fn stop(&mut self) -> Observations {
        self.active.take().unwrap_or_default()
    }
}

impl Observations {
    pub fn at_start(&self, start: Instant) -> Option<MetronomeReading> {
        let initial = self.initial?;
        Some(MetronomeReading {
            observed_at_us: offset(start, initial.at),
            state: initial.state?.snapshot(),
        })
    }

    pub fn changes(&self, start: Instant) -> Vec<MetronomeChange> {
        self.changes
            .iter()
            .map(|change| MetronomeChange {
                not_before_us: change.not_before.map(|at| offset(start, at)),
                observed_at_us: change.at.saturating_duration_since(start).as_micros() as u64,
                state: change.state.map(State::snapshot),
            })
            .collect()
    }
}

fn offset(start: Instant, at: Instant) -> i64 {
    match at.checked_duration_since(start) {
        Some(after) => after.as_micros() as i64,
        None => -(start.duration_since(at).as_micros() as i64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_change_lies_between_the_last_good_read_and_the_one_that_showed_it() {
        let origin = Instant::now();
        let at = |ms| origin + Duration::from_millis(ms);
        let state = |bpm| {
            Some(State {
                running: true,
                bpm,
                tempo_unit: piano_sysex::fp10::NoteUnit::Quarter,
                beat: piano_sysex::fp10::Meter::new(4, 4).unwrap(),
                volume: piano_sysex::fp10::Volume::new(5).unwrap(),
                accented: true,
            })
        };
        let mut log = MetronomeLog::default();
        log.observe_at(at(100), at(150), state(80));
        log.start();
        let start = at(200);
        log.observe_at(at(300), at(350), state(80));
        log.observe_at(at(500), at(550), state(92));
        // The piano may have changed at any time while it could not be read.
        log.observe_at(at(700), at(750), None);
        log.observe_at(at(900), at(950), None);
        log.observe_at(at(1100), at(1150), state(92));
        let observations = log.stop();
        let initial = observations.at_start(start).unwrap();
        assert_eq!((initial.observed_at_us, initial.state.bpm), (-50_000, 80));
        let changes: Vec<_> = observations
            .changes(start)
            .into_iter()
            .map(|change| {
                let bpm = change.state.map(|state| state.bpm);
                (change.not_before_us, change.observed_at_us, bpm)
            })
            .collect();
        assert_eq!(
            changes,
            [
                (Some(100_000), 350_000, Some(92)),
                (Some(300_000), 550_000, None),
                (Some(300_000), 950_000, Some(92)),
            ]
        );

        // The next take starts from the latest state and has no changes of its own.
        log.start();
        let next = log.stop();
        assert_eq!(next.at_start(at(1200)).unwrap().state.bpm, 92);
        assert!(next.changes(at(1200)).is_empty());

        // An unread piano has no state at the start, and no earlier bound.
        let mut log = MetronomeLog::default();
        log.observe_at(at(0), at(50), None);
        log.start();
        log.observe_at(at(300), at(350), state(80));
        let observations = log.stop();
        assert!(observations.at_start(at(100)).is_none());
        assert_eq!(observations.changes(at(100))[0].not_before_us, None);
    }
}
