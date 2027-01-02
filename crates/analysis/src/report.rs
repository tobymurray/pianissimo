//! What the analyser reports. Everything here describes the playing. Judging it
//! needs the instructions, the student's comments, and the acceptable variations.
use std::collections::BTreeMap;

use pianissimo_domain::{CompletionStatus, Hands, SessionStatus};
use serde::Serialize;

pub const SCHEMA_VERSION: u32 = 1;

pub const ABOUT: [&str; 5] = [
    "Measurements of a piano practice session, without a judgement or a grade.",
    "Timing is relative to a pulse fitted to the playing. The metronome's clicks were not observed.",
    "Positive timing errors are late and negative ones are early.",
    "Notes are matched to the lesson by plausibility. Distrust a take whose agreement is below 0.6.",
    "Recording and marking repetitions are optional, so a missing take or count says nothing about the practice.",
];

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub about: [&'static str; 5],
    pub session_id: String,
    pub lesson_id: String,
    pub lesson_title: String,
    pub lesson_instructions: String,
    pub status: SessionStatus,
    pub started_at: String,
    pub elapsed_minutes: f64,
    pub active_practice_minutes: f64,
    pub exercises: Vec<ExerciseReport>,
}

#[derive(Debug, Serialize)]
pub struct ExerciseReport {
    pub exercise_id: String,
    pub title: String,
    pub instructions: String,
    pub target_bpm: Option<u16>,
    pub meter: Option<String>,
    pub active_practice_minutes: f64,
    pub completion_status: CompletionStatus,
    pub target_repetitions: u16,
    pub completed_repetitions: u32,
    pub student_comments: Option<String>,
    /// For the reader to weigh, because the analyser can't apply them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub acceptable_variations: Vec<String>,
    pub takes: Vec<TakeReport>,
}

#[derive(Debug, Serialize)]
pub struct TakeReport {
    pub take_id: String,
    pub take_number: Option<u32>,
    pub recording_started_at: String,
    pub duration_seconds: f64,
    pub student_comments: Option<String>,
    pub completed_repetitions: Option<u32>,
    pub metronome: MetronomeUse,
    pub playing: Playing,
    pub dynamics: Dynamics,
    pub pedal: Pedal,
    /// Comparison with the lesson's expected events.
    pub prescribed: Option<Prescribed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prescribed_unavailable: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reference: Vec<crate::reference::WindowReport>,
    pub improvisation: Option<Improvised>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct MetronomeUse {
    /// `on`, `off`, `changed` during the take, or `unknown`.
    pub running: &'static str,
    pub bpm: Option<u16>,
    pub tempo_unit: Option<String>,
}

/// Everything in the take, whatever the lesson asked for.
#[derive(Debug, Serialize)]
pub struct Playing {
    pub notes: usize,
    pub lowest: Option<String>,
    pub highest: Option<String>,
    pub velocity: Option<Velocity>,
    /// Time from each onset to the next, taking notes struck together as one.
    pub median_onset_interval_ms: Option<i64>,
    /// How much those intervals vary. Low for even notes of equal length, and
    /// meaningless when the rhythm itself varies.
    pub onset_interval_variation_percent: Option<f64>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Velocity {
    pub mean: f64,
    pub deviation: f64,
}

/// Loudness as MIDI velocity, from 1 to 127, compared within the take.
#[derive(Debug, Serialize)]
pub struct Dynamics {
    /// Needs notes that are known to belong to each hand.
    pub hands: Option<HandBalance>,
    pub chord_balance: Vec<ChordBalance>,
    /// Notes and chords far louder or softer than usual for that hand and place.
    pub standouts: Vec<Standout>,
    #[serde(skip_serializing_if = "is_zero")]
    pub standouts_omitted: usize,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct HandBalance {
    pub left_mean: f64,
    pub right_mean: f64,
    /// Typical difference between a right-hand note and the left-hand notes last
    /// struck. Positive when the right hand is louder.
    pub median_right_over_left: Option<f64>,
    pub right_softer_percent: Option<i64>,
}

/// Mean velocity by place in the chord.
#[derive(Debug, PartialEq, Serialize)]
pub struct ChordBalance {
    pub hand: Option<Hands>,
    pub chords: usize,
    pub lowest: f64,
    pub inner: Option<f64>,
    pub highest: f64,
    /// How many chords had their loudest note there.
    pub loudest: BTreeMap<&'static str, usize>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Standout {
    pub at_seconds: f64,
    pub repetition: Option<usize>,
    /// Bar and beat of a prescribed moment.
    pub at: Option<String>,
    pub hand: Option<Hands>,
    pub notes: String,
    pub velocity: f64,
    /// What the notes around it, or the rest of its chord, would suggest.
    pub usual: f64,
}

#[derive(Debug, Serialize)]
pub struct Pedal {
    pub damper_presses: usize,
    pub damper_down_percent: f64,
    /// Changes between different chords, and those the pedal blurred together.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chord_changes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_through_chord_changes: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct Prescribed {
    /// From 0 to 1. How well the notes agree with the expected events.
    pub agreement: f64,
    /// Chords that the lesson repeats were held instead, and are expected only once.
    pub repeated_chords_held: bool,
    /// Deliberate or not, the student should hear about these.
    pub played_differently: Vec<Difference>,
    /// Expected moments from the first one played to the last. Leaves out those
    /// that were not reached before a pause and a new repetition.
    pub moments_expected: usize,
    pub moments_as_prescribed: usize,
    pub moments_with_other_notes: usize,
    /// Left out while the pulse went on.
    pub moments_missed: usize,
    /// Left out next to a pause between repetitions, as in an unfinished attempt.
    pub moments_not_reached: usize,
    /// Notes away from every expected moment.
    pub extra_notes: BTreeMap<String, usize>,
    pub tempo: TempoReport,
    pub pulse: Pulse,
    /// From the first note of a chord to its last.
    pub median_chord_spread_ms: Option<i64>,
    /// Onsets of the two hands where both play.
    pub hands_apart: Option<HandsApart>,
    /// Time the keys were held, relative to the expected duration.
    pub median_held_percent: Option<i64>,
    /// Silence before a chord that should follow without a break. Negative
    /// when the notes overlap.
    pub median_gap_ms: Option<i64>,
    pub velocity: Option<Velocity>,
    pub repetitions: Vec<Repetition>,
    /// The same place in every repetition, combined.
    pub positions: Vec<Position>,
    /// Places left out of a long score, which had fewer problems than those shown.
    #[serde(skip_serializing_if = "is_zero")]
    pub positions_omitted: usize,
    /// Highest key taken for the left hand, if that had to be estimated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_hand_split: Option<String>,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// Something that was consistently played in another way than it is written.
#[derive(Debug, PartialEq, Serialize)]
pub struct Difference {
    pub kind: DifferenceKind,
    /// Bars and beats, or empty when it concerns the whole exercise.
    pub at: Vec<String>,
    pub written: String,
    pub played: String,
    pub times: usize,
    /// How often it could have happened.
    pub out_of: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DifferenceKind {
    /// Repeated chords were struck once and held.
    HeldChords,
    /// Every note was longer or shorter against the metronome.
    NoteValues,
    /// Two notes shared their time in another way, such as a dotted rhythm played evenly.
    Rhythm,
    /// The last note of a repetition was also the first of the next.
    JoinedRepetitions,
    /// A repetition stopped soon after it began, and began again.
    Restart,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct HandsApart {
    /// Size of the difference, whichever hand came first.
    pub typical_ms: i64,
    /// Positive when the right hand is usually later.
    pub median_right_after_left_ms: i64,
}

#[derive(Debug, Serialize)]
pub struct TempoReport {
    pub target_bpm: Option<u16>,
    pub median_bpm: Option<f64>,
    pub difference_percent: Option<f64>,
    pub tolerance_percent: Option<u8>,
    /// From the first third of the take to the last. Positive when speeding up.
    pub change_percent: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Pulse {
    /// Typical size of the error in one interval, against the pulse around it.
    pub median_interval_error_ms: Option<i64>,
    /// Average size of the error, in percent of the interval. An interval that was
    /// off by more than half counts as half.
    pub mean_interval_error_percent: Option<f64>,
    /// Standard deviation from an even grid fitted to each unbroken stretch.
    /// Also counts slow drift.
    pub grid_deviation_ms: Option<i64>,
    pub onset_tolerance_ms: Option<u16>,
    /// Intervals whose error is within the lesson's tolerance. Pauses between
    /// repetitions don't count.
    pub within_tolerance_percent: Option<i64>,
    /// Places where the pulse moved by half a beat or more.
    pub breaks: Vec<Break>,
    #[serde(skip_serializing_if = "is_zero")]
    pub breaks_omitted: usize,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Break {
    pub repetition: usize,
    /// The first moment after the break, as bar and beat.
    pub before: String,
    pub extra_beats: f64,
    /// A pause between repetitions rather than within one.
    pub between_repetitions: bool,
}

#[derive(Debug, Serialize)]
pub struct Repetition {
    pub number: usize,
    pub starts_at_seconds: f64,
    /// In a complete repetition.
    pub moments_in_full: usize,
    pub moments_played: usize,
    pub moments_as_prescribed: usize,
    pub bpm: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Position {
    /// Bar and beat, both from 1.
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chord: Option<String>,
    pub times_expected: usize,
    pub times_as_prescribed: usize,
    pub times_missed: usize,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub missing_notes: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub other_notes: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub voicing_limits_broken: BTreeMap<String, usize>,
    /// The notes taken for this place, from low to high.
    pub played: BTreeMap<String, usize>,
    /// Error of the interval that leads here. Pauses between repetitions don't count.
    pub median_arrival_error_ms: Option<i64>,
    pub worst_arrival_error_ms: Option<i64>,
    pub median_gap_before_ms: Option<i64>,
    pub median_spread_ms: Option<i64>,
    pub median_held_percent: Option<i64>,
    pub mean_velocity: Option<i64>,
    /// Mean velocity of each note taken for this place.
    pub note_velocities: BTreeMap<String, i64>,
}

#[derive(Debug, Serialize)]
pub struct Improvised {
    pub notes: usize,
    pub lowest: Option<String>,
    pub highest: Option<String>,
    pub distinct_pitches: usize,
    /// How often each note name was used.
    pub note_names: BTreeMap<&'static str, usize>,
    /// Notes outside the limits the lesson set, if any.
    pub outside_limits: BTreeMap<String, usize>,
    pub velocity: Option<Velocity>,
    pub notes_per_beat: Option<f64>,
    pub median_note_length_beats: Option<f64>,
    /// Where notes start, for a take with a prescribed pulse.
    pub placement: Option<Placement>,
    /// For a take with a prescribed part.
    pub with_prescribed: Option<WithPrescribed>,
    pub phrases: Option<Phrases>,
    pub median_melodic_interval_semitones: Option<i64>,
    pub largest_melodic_interval_semitones: Option<i64>,
}

/// How the chosen notes meet the prescribed part, such as a melody and its chords.
/// Every prescribed moment that was played counts in one of the four ways.
#[derive(Debug, PartialEq, Serialize)]
pub struct WithPrescribed {
    pub moments: usize,
    /// A chosen note started within `within_ms`, before or after.
    pub together: usize,
    pub within_ms: u16,
    /// One started further off, but still closer than any subdivision of the beat.
    pub nearly_together: usize,
    /// The next one started later, though before the next moment.
    pub later: usize,
    pub without: usize,
    /// Size of the difference where they were together or nearly so.
    pub typical_ms: Option<i64>,
    /// Positive when the chosen note usually came after the prescribed ones.
    pub median_after_ms: Option<i64>,
    /// How much later the note came where it came later.
    pub median_wait_beats: Option<f64>,
    pub positions: Vec<TogetherAt>,
    /// Positions left out of a long list, which keeps the first ones.
    pub positions_omitted: usize,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct TogetherAt {
    /// Bar and beat within the repetition.
    pub at: String,
    pub moments: usize,
    pub together: usize,
}

/// Where notes start within the beat.
#[derive(Debug, Serialize)]
pub struct Placement {
    /// Within an eighth of a beat.
    pub on_beat_percent: i64,
    pub halfway_percent: i64,
    /// Near a third or two thirds of the beat, as in triplets or swing.
    pub thirds_percent: i64,
    pub elsewhere_percent: i64,
}

/// Groups of notes separated by a rest of at least a beat and a half.
#[derive(Debug, Serialize)]
pub struct Phrases {
    pub count: usize,
    pub median_notes: i64,
    pub rest_percent: i64,
}

pub fn tenths(value: f64) -> f64 {
    // Adding zero turns a negative zero into a plain one.
    (value * 10.0).round() / 10.0 + 0.0
}
