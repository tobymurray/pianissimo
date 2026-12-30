//! The persistent record of one practice session.
use serde::{Deserialize, Serialize};

pub const SESSION_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord<E = ExerciseRecord> {
    pub schema_version: u32,
    pub session_id: String,
    pub lesson_id: String,
    pub lesson_title: String,
    pub status: SessionStatus,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub elapsed_us: u64,
    pub active_practice_us: u64,
    pub exercises: Vec<E>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    InProgress,
    Finished,
    /// The web service stopped before the session ended.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExerciseRecord {
    pub exercise_id: String,
    pub title: String,
    pub active_practice_us: u64,
    pub target_repetitions: u16,
    /// Repetitions the student marked complete.
    pub completed_repetitions: u32,
    pub completion_status: CompletionStatus,
    pub student_comments: Option<String>,
    /// Highest take number used, including discarded takes.
    pub takes_recorded: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionStatus {
    /// Neither practiced nor recorded.
    NotStarted,
    /// Practiced or recorded, with fewer repetitions marked complete than the target.
    Partial,
    Completed,
}

/// `session.json` in an export, which also indexes the exported takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionManifest {
    #[serde(flatten)]
    pub session: SessionRecord<ExerciseResult>,
    pub takes: Vec<TakeEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExerciseResult {
    #[serde(flatten)]
    pub exercise: ExerciseRecord,
    /// Exported takes in the order they were recorded.
    pub take_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeEntry {
    pub take_id: String,
    pub exercise_id: String,
    pub take_number: u32,
    pub recording_started_at: String,
    pub elapsed_us: u64,
    pub student_comments: Option<String>,
    /// Both paths are relative to the root of the archive.
    pub midi_path: String,
    pub metadata_path: String,
}

impl SessionManifest {
    pub fn new(session: SessionRecord, takes: Vec<TakeEntry>) -> Self {
        let exercises = session
            .exercises
            .into_iter()
            .map(|exercise| ExerciseResult {
                take_ids: takes
                    .iter()
                    .filter(|take| take.exercise_id == exercise.exercise_id)
                    .map(|take| take.take_id.clone())
                    .collect(),
                exercise,
            });
        Self {
            session: SessionRecord {
                exercises: exercises.collect(),
                schema_version: session.schema_version,
                session_id: session.session_id,
                lesson_id: session.lesson_id,
                lesson_title: session.lesson_title,
                status: session.status,
                started_at: session.started_at,
                ended_at: session.ended_at,
                elapsed_us: session.elapsed_us,
                active_practice_us: session.active_practice_us,
            },
            takes,
        }
    }
}
