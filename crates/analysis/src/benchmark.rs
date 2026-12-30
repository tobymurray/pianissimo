//! Scores exports of the locally loaded check-in lesson. It never changes, so its
//! results can be compared over time. `docs/player-profile.md` explains the steps.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    align::median,
    evaluation::Dimension,
    report::{tenths, Prescribed, Report, TakeReport},
    MIN_AGREEMENT,
};

/// A changed benchmark needs a new ID, and its results start a new series.
pub const LESSON_ID: &str = "benchmark-1";
/// Less playing than this says too little to score.
const MIN_MOMENTS: usize = 14;

/// Winners of competitions average 3.4% against a known tempo. Here the pulse is
/// fitted to the playing, which adds a little.
const UNEVENNESS: [f64; 4] = [18.0, 12.0, 8.0, 5.0];

const STEADY: &str = "chords-with-metronome";
const ALONE: &str = "chords-alone";
const MELODY: &str = "chords-and-melody";
const SCALES: [&str; 2] = ["scale-right", "scale-left"];
const TOGETHER: &str = "hands-together";
const PIECE: &str = "ode-to-joy";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BenchmarkResult {
    pub benchmark: String,
    pub session_id: String,
    pub started_at: String,
    pub measures: Vec<Measured>,
    /// Why a measure is missing. Leaving out an exercise is fine.
    pub not_measured: Vec<NotMeasured>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Measured {
    pub dimension: Dimension,
    pub measure: String,
    pub value: f64,
    pub unit: String,
    /// From 0 to 4.
    pub step: u8,
    /// Value that reaches the next step.
    pub next: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotMeasured {
    pub dimension: Dimension,
    pub measure: String,
    pub reason: String,
}

type Takes<'a> = BTreeMap<&'a str, &'a TakeReport>;

pub struct Measure {
    pub dimension: Dimension,
    pub name: &'static str,
    pub unit: &'static str,
    /// Values that reach steps 1 to 4. They fall when less is better.
    pub steps: [f64; 4],
    read: fn(&Takes) -> Result<f64, String>,
}

pub const MEASURES: [Measure; 10] = [
    Measure {
        dimension: Dimension::Notes,
        name: "Expected notes and chords played as written",
        unit: "%",
        steps: [80.0, 90.0, 95.0, 99.0],
        read: notes,
    },
    Measure {
        dimension: Dimension::Pulse,
        name: "Average unevenness of the chords, with the metronome",
        unit: "% of the interval",
        steps: UNEVENNESS,
        read: |takes| unevenness(takes, STEADY),
    },
    Measure {
        dimension: Dimension::Tempo,
        name: "Change of tempo without the metronome",
        unit: "%",
        steps: [14.0, 9.0, 6.0, 3.0],
        read: tempo,
    },
    Measure {
        dimension: Dimension::Changes,
        name: "Extra lateness when the chord changes",
        unit: "% of a beat",
        steps: [30.0, 20.0, 10.0, 5.0],
        read: changes,
    },
    Measure {
        dimension: Dimension::Connection,
        name: "Silence before a chord change",
        unit: "% of a beat",
        steps: [40.0, 20.0, 8.0, 2.0],
        read: connection,
    },
    Measure {
        dimension: Dimension::Evenness,
        name: "Average unevenness of the notes in the less even scale",
        unit: "% of the interval",
        steps: UNEVENNESS,
        read: |takes| {
            let hands = SCALES.map(|scale| unevenness(takes, scale));
            worse(hands)
        },
    },
    Measure {
        dimension: Dimension::HandsTogether,
        name: "Typical time between the hands",
        unit: "ms",
        steps: [60.0, 40.0, 25.0, 15.0],
        read: hands_together,
    },
    Measure {
        dimension: Dimension::Dynamics,
        name: "Variation in loudness in the less even scale",
        unit: "% of the average velocity",
        steps: [33.0, 24.0, 16.0, 11.0],
        read: |takes| worse(SCALES.map(|scale| loudness_variation(takes, scale))),
    },
    Measure {
        dimension: Dimension::Dynamics,
        name: "Tune above the chords in the piece",
        unit: "% of their velocity",
        steps: [0.0, 9.0, 18.0, 27.0],
        read: melody,
    },
    Measure {
        dimension: Dimension::Independence,
        name: "Average unevenness of the chords under a melody",
        unit: "% of the interval",
        // The difference from the chords alone would say more, but it varies more
        // between two sessions of one player than between a beginner and an expert.
        steps: UNEVENNESS,
        read: |takes| {
            // Held chords are twice as far apart, but the melody still marks the
            // beats between them. So the written distance stays the yardstick.
            let held = played(takes, MELODY)?.repeated_chords_held;
            Ok(unevenness(takes, MELODY)? * if held { 2.0 } else { 1.0 })
        },
    },
];

impl Measure {
    fn reaches(&self, value: f64, step: f64) -> bool {
        if self.steps[0] < self.steps[3] {
            value >= step
        } else {
            value <= step
        }
    }

    fn step(&self, value: f64) -> usize {
        let reached = self
            .steps
            .iter()
            .take_while(|step| self.reaches(value, **step));
        reached.count()
    }
}

pub fn score(report: &Report) -> Result<BenchmarkResult, String> {
    if report.lesson_id != LESSON_ID {
        return Err(format!(
            "session {} practised {}, and only {LESSON_ID} is a benchmark",
            report.session_id, report.lesson_id
        ));
    }
    let takes: Takes = report
        .exercises
        .iter()
        // The student discards takes that don't count, so the last one does.
        .filter_map(|exercise| Some((exercise.exercise_id.as_str(), exercise.takes.last()?)))
        .collect();
    let mut result = BenchmarkResult {
        benchmark: LESSON_ID.into(),
        session_id: report.session_id.clone(),
        started_at: report.started_at.clone(),
        measures: Vec::new(),
        not_measured: Vec::new(),
    };
    for measure in &MEASURES {
        match (measure.read)(&takes) {
            Ok(value) => {
                let value = tenths(value);
                let step = measure.step(value);
                result.measures.push(Measured {
                    dimension: measure.dimension,
                    measure: measure.name.into(),
                    value,
                    unit: measure.unit.into(),
                    step: step as u8,
                    next: measure.steps.get(step).copied(),
                });
            }
            Err(reason) => result.not_measured.push(NotMeasured {
                dimension: measure.dimension,
                measure: measure.name.into(),
                reason,
            }),
        }
    }
    Ok(result)
}

fn played<'a>(takes: &Takes<'a>, exercise: &str) -> Result<&'a Prescribed, String> {
    let take = takes
        .get(exercise)
        .ok_or(format!("{exercise} has no take"))?;
    let prescribed = take.prescribed.as_ref();
    let prescribed = prescribed.ok_or(format!("{exercise} could not be compared"))?;
    if prescribed.agreement < MIN_AGREEMENT {
        return Err(format!("{exercise} sounds like something else"));
    }
    if prescribed.moments_expected < MIN_MOMENTS {
        return Err(format!("the take of {exercise} is too short"));
    }
    Ok(prescribed)
}

fn known<T>(value: Option<T>, exercise: &str) -> Result<T, String> {
    value.ok_or(format!("{exercise} doesn't show it"))
}

/// The worse of two values where less is better. Both hands have to count.
fn worse(values: [Result<f64, String>; 2]) -> Result<f64, String> {
    let [a, b] = values;
    Ok(a?.max(b?))
}

fn beat_ms(prescribed: &Prescribed, exercise: &str) -> Result<f64, String> {
    Ok(60_000.0 / known(prescribed.tempo.median_bpm, exercise)?)
}

fn unevenness(takes: &Takes, exercise: &str) -> Result<f64, String> {
    let prescribed = played(takes, exercise)?;
    known(prescribed.pulse.mean_interval_error_percent, exercise)
}

fn notes(takes: &Takes) -> Result<f64, String> {
    let exercises = [STEADY, SCALES[0], SCALES[1], TOGETHER, PIECE];
    let (mut right, mut expected) = (0, 0);
    let mut problem = String::new();
    for exercise in exercises {
        match played(takes, exercise) {
            Ok(prescribed) => {
                right += prescribed.moments_as_prescribed;
                expected += prescribed.moments_expected;
            }
            Err(reason) => problem = reason,
        }
    }
    if expected == 0 {
        return Err(problem);
    }
    Ok(100.0 * right as f64 / expected as f64)
}

fn tempo(takes: &Takes) -> Result<f64, String> {
    let prescribed = played(takes, ALONE)?;
    let running = takes[ALONE].metronome.running;
    if running != "off" {
        return Err(format!("the metronome was {running} during {ALONE}"));
    }
    known(prescribed.tempo.change_percent.map(f64::abs), ALONE)
}

/// The chords come on beat 1 and repeat on beat 3. General unevenness affects both,
/// so only their difference is about the change. Two takes steady the average.
fn changes(takes: &Takes) -> Result<f64, String> {
    let late = [STEADY, ALONE].map(|exercise| extra_lateness(takes, exercise));
    let known: Vec<f64> = late.iter().flatten().copied().collect();
    if known.is_empty() {
        let [reason, _] = late;
        return reason;
    }
    Ok((known.iter().sum::<f64>() / known.len() as f64).max(0.0))
}

fn extra_lateness(takes: &Takes, exercise: &str) -> Result<f64, String> {
    let prescribed = played(takes, exercise)?;
    let mean = |beat: &str| {
        let positions = prescribed.positions.iter();
        let own = positions.filter(|position| position.at.ends_with(beat));
        let errors: Vec<_> = own.filter_map(|p| p.median_arrival_error_ms).collect();
        let sum = errors.iter().sum::<i64>() as f64;
        (!errors.is_empty()).then(|| sum / errors.len() as f64)
    };
    let late = mean(".1")
        .zip(mean(".3"))
        .map(|(change, repeat)| change - repeat);
    Ok(100.0 * known(late, exercise)? / beat_ms(prescribed, exercise)?)
}

/// At chord changes only, because repeating a chord means lifting it first.
fn connection(takes: &Takes) -> Result<f64, String> {
    let prescribed = played(takes, STEADY)?;
    let positions = prescribed.positions.iter();
    let changes = positions.filter(|position| position.at.ends_with(".1"));
    let gaps = changes.filter_map(|position| position.median_gap_before_ms);
    let gap = median(gaps.map(|gap| gap as f64).collect()).map(|gap| gap.max(0.0));
    Ok(100.0 * known(gap, STEADY)? / beat_ms(prescribed, STEADY)?)
}

fn hands_together(takes: &Takes) -> Result<f64, String> {
    let apart = played(takes, TOGETHER)?.hands_apart.as_ref();
    known(apart.map(|apart| apart.typical_ms as f64), TOGETHER)
}

fn loudness_variation(takes: &Takes, exercise: &str) -> Result<f64, String> {
    let velocity = known(played(takes, exercise)?.velocity.as_ref(), exercise)?;
    Ok(100.0 * velocity.deviation / velocity.mean)
}

fn melody(takes: &Takes) -> Result<f64, String> {
    played(takes, PIECE)?;
    let hands = known(takes[PIECE].dynamics.hands.as_ref(), PIECE)?;
    Ok(100.0 * known(hands.median_right_over_left, PIECE)? / hands.left_mean)
}
