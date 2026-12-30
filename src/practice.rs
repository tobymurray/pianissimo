use std::time::Instant;

use jiff::Timestamp;
use pianissimo::roland::State;
use serde_json::{json, Value};

use crate::{metronome::state_json, recording::Take};

#[derive(Default)]
pub struct Practice {
    current: Option<Observation>,
    active: Option<Timeline>,
}

struct Observation {
    at: Instant,
    wall: Timestamp,
    state: Option<State>,
}

pub struct Timeline {
    initial: Option<State>,
    initial_observed_at: Option<Timestamp>,
    changes: Vec<Observation>,
}

impl Practice {
    pub fn observe(&mut self, state: Option<State>) {
        let at = Instant::now();
        let wall = Timestamp::now();
        let previous = self.current.replace(Observation { at, wall, state });
        if let Some(active) = &mut self.active {
            if previous.and_then(|o| o.state) != state {
                active.changes.push(Observation { at, wall, state });
            }
        }
    }

    pub fn start(&mut self) {
        self.active = Some(Timeline {
            initial: self.current.as_ref().and_then(|o| o.state),
            initial_observed_at: self
                .current
                .as_ref()
                .filter(|o| o.state.is_some())
                .map(|o| o.wall),
            changes: Vec::new(),
        });
    }

    pub fn stop(&mut self) -> Option<Timeline> {
        self.active.take()
    }
}

impl Timeline {
    pub fn json(&self, take: &Take, midi_zero: Instant) -> Value {
        let changes: Vec<_> = self
            .changes
            .iter()
            .map(|change| {
                json!({
                    "observed_at": change.wall.to_string(),
                    "offset_us": change.at.saturating_duration_since(take.start).as_micros(),
                    "state": change.state.map(state_json),
                })
            })
            .collect();
        json!({
            "version": 1,
            "recording_started_at": take.start_wall.timestamp().to_string(),
            "recording_stopped_at": take.stop_wall.timestamp().to_string(),
            "elapsed_us": take.stop.saturating_duration_since(take.start).as_micros(),
            "midi_zero_offset_us": midi_zero.saturating_duration_since(take.start).as_micros(),
            "metronome_at_start": self.initial.map(state_json),
            "metronome_at_start_observed_at": self.initial_observed_at.map(|t| t.to_string()),
            "metronome_changes": changes,
        })
    }
}
