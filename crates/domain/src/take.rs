//! The metadata file published beside every MIDI recording.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Exercise, ExerciseLink, Metronome, PracticeState};

pub const TAKE_SCHEMA_VERSION: u32 = 3;
/// Resolution of recorded MIDI files. The tempo event only fixes the length of
/// a tick and says nothing about the tempo of the music.
pub const MIDI_TICK_US: u32 = 50;

/// Every `_us` offset counts microseconds from the start of the recording on one
/// monotonic clock. The practice fields are null for a recording made outside a
/// practice session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeMetadata {
    pub schema_version: u32,
    pub session_id: Option<String>,
    /// Also the file name of the recording, without its extension.
    pub take_id: String,
    /// Counts takes of this exercise within the session, including discarded ones.
    pub take_number: Option<u32>,
    pub lesson_id: Option<String>,
    pub lesson_title: Option<String>,
    /// The complete exercise as prescribed when the recording started.
    pub exercise: Option<Exercise>,
    pub recording_started_at: String,
    pub recording_stopped_at: String,
    pub elapsed_us: u64,
    pub student_comments: Option<String>,
    /// Repetitions the student marked complete during the recording. Unknown if
    /// they marked none, because they can play on without touching the screen.
    pub completed_repetitions: Option<u32>,
    pub progress_at_start: Option<PracticeProgress>,
    pub progress_at_stop: Option<PracticeProgress>,
    pub timing: TakeTiming,
    /// Offset of MIDI tick zero, which is the first captured event.
    pub midi_zero_offset_us: u64,
    pub midi_tick_us: u32,
    /// Pedal controllers already down when the recording started, with their values.
    pub pedals_at_start: BTreeMap<u8, u8>,
    pub released_by_recorder: RecorderReleases,
    /// Null if the piano could not be read.
    pub metronome_at_start: Option<MetronomeReading>,
    pub metronome_changes: Vec<MetronomeChange>,
    /// Beat times reported by the instrument. Null if it reports none.
    pub metronome_beats_us: Option<Vec<u64>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference: Vec<crate::reference::Window>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_sources: Vec<crate::reference::Source>,
}

impl TakeMetadata {
    pub fn link(&self) -> Option<ExerciseLink> {
        let title = self.lesson_title.as_ref()?;
        Some(ExerciseLink::new(
            self.lesson_id.as_ref()?,
            title,
            self.exercise.as_ref()?,
        ))
    }
}

/// The exercise as prescribed and the student's progress through it.
#[derive(Debug, Clone, PartialEq)]
pub struct TakePractice {
    pub session_id: String,
    pub take_number: u32,
    pub lesson_id: String,
    pub lesson_title: String,
    pub exercise: Exercise,
    pub at_start: PracticeProgress,
    pub at_stop: PracticeProgress,
}

impl TakePractice {
    pub fn link(&self) -> ExerciseLink {
        ExerciseLink::new(&self.lesson_id, &self.lesson_title, &self.exercise)
    }

    pub fn completed_repetitions(&self) -> Option<u32> {
        self.at_stop
            .completed_repetitions
            .checked_sub(self.at_start.completed_repetitions)
            .filter(|marked| *marked > 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PracticeProgress {
    pub target_repetitions: u16,
    /// Repetitions the student marked complete since the session began.
    pub completed_repetitions: u32,
    pub session_elapsed_us: u64,
    pub active_practice_us: u64,
}

impl From<&PracticeState> for PracticeProgress {
    fn from(state: &PracticeState) -> Self {
        Self {
            target_repetitions: state.repetitions_target,
            completed_repetitions: state.repetitions_total,
            session_elapsed_us: state.session_us,
            active_practice_us: state.active_us,
        }
    }
}

/// How the offsets in a take were obtained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeTiming {
    pub midi_events: TimingSource,
    pub metronome_changes: TimingSource,
    pub metronome_beats: TimingSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimingSource {
    /// Stamped when the event itself arrived.
    Measured,
    /// Bounded by reads of the instrument before and after the event.
    Estimated,
    Unavailable,
}

/// Events appended because a key or pedal was still down when recording stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecorderReleases {
    pub notes: Vec<u8>,
    pub pedals: Vec<u8>,
}

/// The last state read before the recording started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetronomeReading {
    /// Zero or negative.
    pub observed_at_us: i64,
    pub state: Metronome,
}

/// A state that differs from the one read before it. The change itself happened
/// between `not_before_us` and `observed_at_us`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetronomeChange {
    /// Start of the last successful read before this one. Negative if that was
    /// before the recording, and null if there was none.
    pub not_before_us: Option<i64>,
    pub observed_at_us: u64,
    /// Null when the piano could no longer be read.
    pub state: Option<Metronome>,
}

/// What the recorder needs to link its next take to the current practice session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeContext {
    pub session_id: String,
    pub lesson_id: String,
    pub lesson_title: String,
    pub exercise: Exercise,
    pub practice: PracticeState,
    /// Highest number already used for this exercise in the session.
    pub last_take_number: u32,
}

impl TakeContext {
    pub fn link(&self) -> ExerciseLink {
        ExerciseLink::new(&self.lesson_id, &self.lesson_title, &self.exercise)
    }
}

/// Sent to the recorder whenever the practice session changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextUpdate {
    /// Echoed in the recorder snapshot so the sender can tell when to send again.
    pub token: String,
    pub context: Option<TakeContext>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn the_documented_example_has_every_field_of_the_schema() {
        let guide = include_str!("../../../docs/session-export.md");
        let example = guide.split("```json\n").nth(1).unwrap();
        let example: Value = serde_json::from_str(example.split("```").next().unwrap()).unwrap();
        let metadata: TakeMetadata = serde_json::from_value(example.clone()).unwrap();
        assert_eq!(metadata.schema_version, TAKE_SCHEMA_VERSION);
        assert_eq!(metadata.midi_tick_us, MIDI_TICK_US);
        assert_eq!(metadata.link().unwrap().exercise_id, "four-steady-beats");
        let mut written = serde_json::to_value(&metadata).unwrap();
        written["exercise"] = example["exercise"].clone();
        assert_eq!(written, example);
    }
}
