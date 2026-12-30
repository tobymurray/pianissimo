//! What a player works on now, and what can wait. It follows from benchmark results
//! and the player's own choices, as `docs/player-profile.md` explains.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    benchmark::BenchmarkResult,
    evaluation::{label, Dimension, DIMENSIONS},
};

pub const SCHEMA_VERSION: u32 = 1;
/// More than this at once is hard to work on.
const FOCUS: usize = 2;
const TOP_STEP: u8 = 4;
/// Results in a row that it takes to move a step.
const TO_RISE: usize = 2;
const TO_FALL: usize = 3;
/// Notes and pulse have to reach this before anything else is worth attention.
const FOUNDATION_STEP: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    /// Worth feedback now.
    Focus,
    /// Mentioned when it slips.
    Maintain,
    /// Measured, and not brought up.
    Later,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub schema_version: u32,
    /// Set by the player or their teacher. These win over the rules.
    #[serde(default)]
    pub choices: BTreeMap<Dimension, Priority>,
    /// Derived from the choices and results on every update.
    #[serde(default)]
    pub areas: BTreeMap<Dimension, Area>,
    #[serde(default)]
    pub results: Vec<BenchmarkResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Area {
    pub priority: Priority,
    pub reason: String,
    /// Confirmed step from 0 to 4, or `null` before the first result.
    pub step: Option<u8>,
    /// Step in the latest result. It takes more than one to change `step`.
    pub latest_step: Option<u8>,
    pub next_goal: Option<String>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            choices: BTreeMap::new(),
            areas: BTreeMap::new(),
            results: Vec::new(),
        }
    }
}

/// When an area starts to matter.
fn is_foundation(dimension: Dimension) -> bool {
    matches!(
        dimension,
        Dimension::Notes | Dimension::Pulse | Dimension::Tempo | Dimension::Changes
    )
}

impl Profile {
    /// Adds results, replacing earlier ones from the same session.
    pub fn update(&mut self, results: Vec<BenchmarkResult>) {
        for result in results {
            self.results
                .retain(|known| known.session_id != result.session_id);
            self.results.push(result);
        }
        self.results.sort_by(|a, b| a.started_at.cmp(&b.started_at));
        self.areas = self.areas();
    }

    /// The step in each result that measured an area. The weakest measure counts.
    fn steps(&self, dimension: Dimension) -> Vec<u8> {
        self.results
            .iter()
            .filter_map(|result| {
                let measures = result.measures.iter();
                let own = measures.filter(|measured| measured.dimension == dimension);
                own.map(|measured| measured.step).min()
            })
            .collect()
    }

    fn areas(&self) -> BTreeMap<Dimension, Area> {
        let steps = DIMENSIONS.map(|dimension| (dimension, self.steps(dimension)));
        let confirmed: BTreeMap<_, _> = steps
            .iter()
            .filter_map(|(dimension, steps)| Some((*dimension, confirm(steps)?)))
            .collect();
        let reached = |dimension| {
            confirmed
                .get(&dimension)
                .is_some_and(|s| *s >= FOUNDATION_STEP)
        };
        let ready = reached(Dimension::Notes) && reached(Dimension::Pulse);

        let mut candidates: Vec<_> = confirmed
            .iter()
            .filter(|(dimension, step)| **step < TOP_STEP && (ready || is_foundation(**dimension)))
            .filter(|(dimension, _)| !self.choices.contains_key(dimension))
            .map(|(dimension, step)| (*step, !is_foundation(*dimension), *dimension))
            .collect();
        candidates.sort_unstable();
        let chosen = self
            .choices
            .values()
            .filter(|p| **p == Priority::Focus)
            .count();
        candidates.truncate(FOCUS.saturating_sub(chosen));

        steps
            .into_iter()
            .map(|(dimension, steps)| {
                let step = confirmed.get(&dimension).copied();
                let candidate = candidates.iter().any(|(.., other)| *other == dimension);
                let (priority, reason) = match (self.choices.get(&dimension), step) {
                    (Some(choice), _) => (*choice, "chosen"),
                    _ if candidate => (Priority::Focus, "the next step that helps most"),
                    (None, None) if is_foundation(dimension) => (
                        Priority::Maintain,
                        "matters from the start, and not measured yet",
                    ),
                    (None, None) => (Priority::Later, "not measured by the benchmark so far"),
                    (None, Some(_)) if !ready && !is_foundation(dimension) => {
                        (Priority::Later, "notes and pulse come first")
                    }
                    (None, Some(TOP_STEP)) => (Priority::Maintain, "at the top step"),
                    (None, Some(_)) => (Priority::Maintain, "other areas come first"),
                };
                let area = Area {
                    priority,
                    reason: reason.into(),
                    step,
                    latest_step: steps.last().copied(),
                    next_goal: self.next_goal(dimension),
                };
                (dimension, area)
            })
            .collect()
    }

    /// The nearest goal of the weakest measure in the latest result.
    fn next_goal(&self, dimension: Dimension) -> Option<String> {
        let of = |result: &BenchmarkResult| {
            let measures = result.measures.iter().filter(|m| m.dimension == dimension);
            measures.min_by_key(|measured| measured.step).cloned()
        };
        let weakest = self.results.iter().rev().find_map(of)?;
        let next = weakest.next?;
        Some(format!(
            "{}: {} {} now, {next} {} for step {}",
            weakest.measure,
            weakest.value,
            weakest.unit,
            weakest.unit,
            weakest.step + 1
        ))
    }

    /// The areas in order of attention, for a person to read.
    pub fn summary(&self) -> String {
        let mut lines = Vec::new();
        for (priority, title) in [
            (Priority::Focus, "Focus"),
            (Priority::Maintain, "Maintain"),
            (Priority::Later, "Later"),
        ] {
            lines.push(title.to_owned());
            for (dimension, area) in self.areas.iter().filter(|(_, a)| a.priority == priority) {
                let step = match (area.step, area.latest_step) {
                    (Some(step), Some(latest)) if latest != step => {
                        format!("{step} (last {latest})")
                    }
                    (Some(step), _) => step.to_string(),
                    _ => "-".into(),
                };
                let goal = match &area.next_goal {
                    Some(goal) if priority == Priority::Focus => format!("\n      {goal}"),
                    _ => String::new(),
                };
                let name = label(*dimension);
                lines.push(format!(
                    "  {name:<15} step {step:<10} {}{goal}",
                    area.reason
                ));
            }
        }
        lines.join("\n")
    }
}

/// The first result sets the step. After that it takes several in a row to move it,
/// because an unchanged player's results move too. Falling takes longer, so that
/// nobody hears that they got worse when they didn't.
fn confirm(steps: &[u8]) -> Option<u8> {
    let mut confirmed = *steps.first()?;
    for end in 1..=steps.len() {
        let last = |count| steps[..end].iter().rev().take(count).copied();
        let lowest = last(TO_RISE).min().filter(|_| end >= TO_RISE);
        let highest = last(TO_FALL).max().filter(|_| end >= TO_FALL);
        if let Some(step) = lowest.filter(|step| *step > confirmed) {
            confirmed = step;
        } else if let Some(step) = highest.filter(|step| *step < confirmed) {
            confirmed = step;
        }
    }
    Some(confirmed)
}
