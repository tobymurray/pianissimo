//! Lines up the takes of several sessions, so that progress and recurring
//! trouble show without comparing whole reports.
use std::collections::BTreeMap;

use serde::Serialize;

use crate::report::{Position, Prescribed, Report, TakeReport};

pub const SCHEMA_VERSION: u32 = 1;
/// Lateness that counts as trouble when the lesson sets no tolerance.
const DEFAULT_TOLERANCE_MS: u16 = 80;

#[derive(Debug, Serialize)]
pub struct History {
    pub schema_version: u32,
    pub sessions: Vec<SessionLine>,
    /// Grouped by lesson and exercise ID, in the order they were first practised.
    pub exercises: Vec<ExerciseHistory>,
}

#[derive(Debug, Serialize)]
pub struct SessionLine {
    pub session_id: String,
    pub lesson_id: String,
    pub started_at: String,
    pub active_practice_minutes: f64,
    pub takes: usize,
}

#[derive(Debug, Serialize)]
pub struct ExerciseHistory {
    pub lesson_id: String,
    pub exercise_id: String,
    pub title: String,
    pub takes: Vec<TakeLine>,
    /// Places with trouble in at least two takes.
    pub recurring: Vec<Recurring>,
}

#[derive(Debug, Serialize)]
pub struct TakeLine {
    pub session_id: String,
    pub take_id: String,
    pub recording_started_at: String,
    pub metronome: &'static str,
    pub target_bpm: Option<u16>,
    pub median_bpm: Option<f64>,
    pub agreement: Option<f64>,
    pub as_prescribed_percent: Option<i64>,
    pub median_interval_error_ms: Option<i64>,
    pub within_tolerance_percent: Option<i64>,
    pub median_gap_ms: Option<i64>,
    /// Interruptions inside a repetition.
    pub breaks: Option<usize>,
    /// Positive when the right hand is louder.
    pub median_right_over_left: Option<f64>,
    pub standouts: usize,
    pub improvised_notes_per_beat: Option<f64>,
    pub improvised_pitches: Option<usize>,
    /// Prescribed moments that a chosen note started together with.
    pub improvised_together_percent: Option<i64>,
    pub student_comments: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Recurring {
    pub at: String,
    pub chord: Option<String>,
    /// Takes that reached this place.
    pub takes: usize,
    pub takes_with_other_notes: usize,
    pub takes_late: usize,
    /// Takes with a much louder or softer note or chord here.
    pub takes_with_standouts: usize,
}

pub fn history(mut reports: Vec<Report>) -> History {
    reports.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    // A session exported twice, such as before and after it ended, counts once.
    reports.reverse();
    let mut seen = std::collections::BTreeSet::new();
    reports.retain(|report| seen.insert(report.session_id.clone()));
    reports.reverse();
    let mut exercises: Vec<ExerciseHistory> = Vec::new();
    let mut takes: Vec<Vec<&TakeReport>> = Vec::new();
    for report in &reports {
        for exercise in report.exercises.iter().filter(|e| !e.takes.is_empty()) {
            let known = exercises.iter().position(|known| {
                known.lesson_id == report.lesson_id && known.exercise_id == exercise.exercise_id
            });
            let index = known.unwrap_or_else(|| {
                exercises.push(ExerciseHistory {
                    lesson_id: report.lesson_id.clone(),
                    exercise_id: exercise.exercise_id.clone(),
                    title: exercise.title.clone(),
                    takes: Vec::new(),
                    recurring: Vec::new(),
                });
                takes.push(Vec::new());
                exercises.len() - 1
            });
            for take in &exercise.takes {
                exercises[index]
                    .takes
                    .push(line(&report.session_id, exercise.target_bpm, take));
                takes[index].push(take);
            }
        }
    }
    for (exercise, takes) in exercises.iter_mut().zip(takes) {
        exercise.recurring = recurring(&takes);
    }
    History {
        schema_version: SCHEMA_VERSION,
        sessions: reports
            .iter()
            .map(|report| SessionLine {
                session_id: report.session_id.clone(),
                lesson_id: report.lesson_id.clone(),
                started_at: report.started_at.clone(),
                active_practice_minutes: report.active_practice_minutes,
                takes: report.exercises.iter().map(|e| e.takes.len()).sum(),
            })
            .collect(),
        exercises,
    }
}

fn line(session_id: &str, target_bpm: Option<u16>, take: &TakeReport) -> TakeLine {
    let prescribed = take.prescribed.as_ref();
    let pulse = prescribed.map(|prescribed| &prescribed.pulse);
    let improvised = take.improvisation.as_ref();
    TakeLine {
        session_id: session_id.into(),
        take_id: take.take_id.clone(),
        recording_started_at: take.recording_started_at.clone(),
        metronome: take.metronome.running,
        target_bpm,
        median_bpm: prescribed.and_then(|prescribed| prescribed.tempo.median_bpm),
        agreement: prescribed.map(|prescribed| prescribed.agreement),
        as_prescribed_percent: prescribed
            .filter(|prescribed| prescribed.moments_expected > 0)
            .map(|p| (100 * p.moments_as_prescribed / p.moments_expected) as i64),
        median_interval_error_ms: pulse.and_then(|pulse| pulse.median_interval_error_ms),
        within_tolerance_percent: pulse.and_then(|pulse| pulse.within_tolerance_percent),
        median_gap_ms: prescribed.and_then(|prescribed| prescribed.median_gap_ms),
        breaks: pulse.map(|pulse| {
            let within = pulse.breaks.iter().filter(|b| !b.between_repetitions);
            within.count()
        }),
        median_right_over_left: take
            .dynamics
            .hands
            .as_ref()
            .and_then(|hands| hands.median_right_over_left),
        standouts: take.dynamics.standouts.len() + take.dynamics.standouts_omitted,
        improvised_notes_per_beat: improvised.and_then(|improvised| improvised.notes_per_beat),
        improvised_pitches: improvised.map(|improvised| improvised.distinct_pitches),
        improvised_together_percent: improvised
            .and_then(|improvised| improvised.with_prescribed.as_ref())
            .map(|with| (100 * with.together / with.moments) as i64),
        student_comments: take.student_comments.clone(),
    }
}

fn recurring(takes: &[&TakeReport]) -> Vec<Recurring> {
    let mut places: BTreeMap<(u32, u64), Recurring> = BTreeMap::new();
    // A take that hardly agrees says nothing about single places.
    let reliable =
        |(_, prescribed): &(_, &Prescribed)| prescribed.agreement >= crate::MIN_AGREEMENT;
    let compared = takes
        .iter()
        .filter_map(|take| Some((&take.dynamics, take.prescribed.as_ref()?)));
    for (dynamics, prescribed) in compared.filter(reliable) {
        let tolerance = prescribed.pulse.onset_tolerance_ms;
        let tolerance = i64::from(tolerance.unwrap_or(DEFAULT_TOLERANCE_MS));
        for position in &prescribed.positions {
            let place = places.entry(order(position)).or_insert_with(|| Recurring {
                at: position.at.clone(),
                chord: position.chord.clone(),
                takes: 0,
                takes_with_other_notes: 0,
                takes_late: 0,
                takes_with_standouts: 0,
            });
            let late = position.median_arrival_error_ms;
            place.takes += 1;
            place.takes_with_other_notes +=
                usize::from(position.times_as_prescribed < position.times_expected);
            place.takes_late += usize::from(late.is_some_and(|late| late > tolerance));
            let mut standouts = dynamics.standouts.iter();
            place.takes_with_standouts +=
                usize::from(standouts.any(|standout| standout.at.as_ref() == Some(&position.at)));
        }
    }
    places.retain(|_, place| {
        let trouble = place.takes_with_other_notes.max(place.takes_late);
        trouble.max(place.takes_with_standouts) >= 2
    });
    places.into_values().collect()
}

/// Sorts positions such as `10.2.5` by bar and then beat.
fn order(position: &Position) -> (u32, u64) {
    let (bar, beat) = position.at.split_once('.').unwrap_or((&position.at, "0"));
    let beat = beat.parse::<f64>().unwrap_or_default();
    (bar.parse().unwrap_or_default(), (beat * 1000.0) as u64)
}
