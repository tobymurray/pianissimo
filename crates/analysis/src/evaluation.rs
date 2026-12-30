//! Findings that a reader, usually an LLM, drew from a report by following
//! `docs/evaluation-rubric.md`, and a check that the report supports them.
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    profile::{Priority, Profile},
    MIN_AGREEMENT,
};

pub const SCHEMA_VERSION: u32 = 1;
/// Expected moments that a confidence needs.
const MOMENTS_FOR_MEDIUM: u64 = 16;
const MOMENTS_FOR_HIGH: u64 = 32;
/// More than this at once is hard to take in.
const FINDINGS_TO_TELL: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    Notes,
    Pulse,
    Tempo,
    Changes,
    Connection,
    Evenness,
    HandsTogether,
    Voicing,
    Dynamics,
    Pedal,
    Independence,
    Improvisation,
}

pub const DIMENSIONS: [Dimension; 12] = [
    Dimension::Notes,
    Dimension::Pulse,
    Dimension::Tempo,
    Dimension::Changes,
    Dimension::Connection,
    Dimension::Evenness,
    Dimension::HandsTogether,
    Dimension::Voicing,
    Dimension::Dynamics,
    Dimension::Pedal,
    Dimension::Independence,
    Dimension::Improvisation,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evaluation {
    pub schema_version: u32,
    pub session_id: String,
    pub findings: Vec<Finding>,
    pub not_assessed: Vec<NotAssessed>,
    /// What only the student can answer.
    #[serde(default)]
    pub questions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub dimension: Dimension,
    pub exercise_id: String,
    pub finding: String,
    /// Meant for the player, rather than only for the record.
    #[serde(default)]
    pub tell_player: bool,
    pub confidence: Confidence,
    pub evidence: Vec<Evidence>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    /// JSON Pointer into the report.
    pub path: String,
    /// The value found there.
    pub value: Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotAssessed {
    pub dimension: Dimension,
    pub reason: String,
}

/// Lists findings for the player that don't fit what they work on now.
pub fn check_relevance(evaluation: &Evaluation, profile: &Profile) -> Vec<String> {
    let told = evaluation.findings.iter().enumerate();
    // What was played in another way than written is always worth saying.
    let told = told.filter(|(_, finding)| finding.tell_player && !cites_difference(finding));
    let told: Vec<_> = told.collect();
    let mut problems = Vec::new();
    if told.len() > FINDINGS_TO_TELL {
        problems.push(format!(
            "{} findings are for the player, and {FINDINGS_TO_TELL} are enough at once",
            told.len()
        ));
    }
    for (index, finding) in told {
        let area = profile.areas.get(&finding.dimension);
        if area.is_some_and(|area| area.priority == Priority::Later) {
            problems.push(format!(
                "findings/{index} ({}): the profile leaves this area for later, so keep it for the record",
                label(finding.dimension)
            ));
        }
    }
    problems
}

/// Lists everything in the evaluation that the report doesn't support.
pub fn check(evaluation: &Evaluation, report: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    if evaluation.schema_version != SCHEMA_VERSION {
        problems.push(format!("schema_version must be {SCHEMA_VERSION}"));
    }
    if report["session_id"] != evaluation.session_id.as_str() {
        problems.push(format!(
            "session_id is {}, and the report is about {}",
            evaluation.session_id, report["session_id"]
        ));
    }
    for (index, finding) in evaluation.findings.iter().enumerate() {
        let name = format!("findings/{index} ({})", label(finding.dimension));
        problems.extend(
            check_finding(finding, report)
                .into_iter()
                .map(|problem| format!("{name}: {problem}")),
        );
    }
    for dimension in DIMENSIONS {
        let found = evaluation.findings.iter().any(|f| f.dimension == dimension);
        let skipped = evaluation.not_assessed.iter();
        let skipped = skipped.filter(|skipped| skipped.dimension == dimension);
        match (found, skipped.count()) {
            (true, 0) | (false, 1) => {}
            (true, _) => problems.push(format!(
                "{} has a finding and is also in not_assessed",
                label(dimension)
            )),
            (false, 0) => problems.push(format!(
                "{} is missing: add a finding, or say in not_assessed why there is none",
                label(dimension)
            )),
            (false, _) => problems.push(format!(
                "{} is in not_assessed more than once",
                label(dimension)
            )),
        }
    }
    problems.extend(untold_differences(evaluation, report));
    for skipped in &evaluation.not_assessed {
        if skipped.reason.trim().is_empty() {
            problems.push(format!("{} needs a reason", label(skipped.dimension)));
        }
    }
    if evaluation.questions.iter().any(|q| q.trim().is_empty()) {
        problems.push("a question has no text".into());
    }
    problems
}

const DIFFERENCES: &str = "/prescribed/played_differently/";

fn cites_difference(finding: &Finding) -> bool {
    finding
        .evidence
        .iter()
        .any(|evidence| evidence.path.contains(DIFFERENCES))
}

/// The player may not have noticed that they played something other than what is
/// written, so leaving it out isn't an option.
fn untold_differences(evaluation: &Evaluation, report: &Value) -> Vec<String> {
    let told = evaluation
        .findings
        .iter()
        .filter(|finding| finding.tell_player);
    let cited: Vec<_> = told
        .flat_map(|finding| &finding.evidence)
        .filter_map(|evidence| {
            let (take, rest) = evidence.path.split_once(DIFFERENCES)?;
            let index = rest.split('/').next()?;
            let kind = report.pointer(&format!("{take}{DIFFERENCES}{index}/kind"))?;
            Some((take.split("/takes/").next()?.to_owned(), kind))
        })
        .collect();
    let mut untold = Vec::new();
    let exercises = report["exercises"].as_array().into_iter().flatten();
    for (index, exercise) in exercises.enumerate() {
        let exercise_path = format!("/exercises/{index}");
        let takes = exercise["takes"].as_array().into_iter().flatten();
        let takes = takes.filter(|take| {
            let agreement = take["prescribed"]["agreement"].as_f64();
            agreement.is_some_and(|agreement| agreement >= MIN_AGREEMENT)
        });
        let differences =
            takes.filter_map(|take| take["prescribed"]["played_differently"].as_array());
        for difference in differences.flatten() {
            let kind = &difference["kind"];
            let known = |(path, told): &(String, &Value)| *path == exercise_path && *told == kind;
            let problem = format!(
                "{}: tell the player about played_differently, written as {} and played as {}",
                exercise["exercise_id"], difference["written"], difference["played"]
            );
            if !cited.iter().any(known) && !untold.contains(&problem) {
                untold.push(problem);
            }
        }
    }
    untold
}

fn check_finding(finding: &Finding, report: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    if finding.finding.trim().is_empty() {
        problems.push("the finding has no text".into());
    }
    let exercises = report["exercises"].as_array();
    let exercise = exercises.and_then(|exercises| {
        let id = finding.exercise_id.as_str();
        exercises.iter().position(|e| e["exercise_id"] == id)
    });
    if exercise.is_none() {
        problems.push(format!(
            "the report has no exercise {}",
            finding.exercise_id
        ));
    }
    let mut takes = BTreeSet::new();
    let mut about_exercise = false;
    for Evidence { path, value } in &finding.evidence {
        match report.pointer(path) {
            None => {
                problems.push(format!("the report has nothing at {path}"));
                continue;
            }
            Some(Value::Null) => {
                problems.push(format!("{path} is null, which is no evidence"));
                continue;
            }
            Some(found) if !same(found, value) => {
                problems.push(format!("{path} is {found}, not {value}"));
            }
            Some(_) => {}
        }
        let mut parts = path.split('/').skip(1);
        if parts.next() != Some("exercises") {
            continue;
        }
        let Some(cited) = parts.next().and_then(|index| index.parse::<usize>().ok()) else {
            continue;
        };
        about_exercise |= Some(cited) == exercise;
        if parts.next() != Some("takes") {
            continue;
        }
        let Some(take) = parts.next().and_then(|index| index.parse::<usize>().ok()) else {
            continue;
        };
        takes.insert((cited, take));
        let agreement = &report["exercises"][cited]["takes"][take]["prescribed"]["agreement"];
        // These come from comparing the take with the prescribed part.
        let compared = match parts.next() {
            Some("prescribed") => true,
            Some("improvisation") => {
                matches!(parts.next(), Some("placement" | "with_prescribed"))
            }
            _ => false,
        };
        if compared
            && agreement
                .as_f64()
                .is_some_and(|value| value < MIN_AGREEMENT)
            && !path.ends_with("/agreement")
        {
            problems.push(format!(
                "{path} is unreliable, because the take's agreement is {agreement}"
            ));
        }
    }
    if finding.evidence.is_empty() {
        problems.push("there is no evidence".into());
    } else if exercise.is_some() && !about_exercise {
        problems.push(format!("no evidence is about {}", finding.exercise_id));
    }
    if finding.dimension == Dimension::Improvisation {
        // It has no expected moments to count.
        return problems;
    }
    let moments: u64 = takes
        .iter()
        .filter_map(|(exercise, take)| {
            let take = &report["exercises"][exercise]["takes"][take];
            take["prescribed"]["moments_expected"].as_u64()
        })
        .sum();
    let (needed, needed_takes) = match finding.confidence {
        Confidence::Low => (0, 0),
        Confidence::Medium => (MOMENTS_FOR_MEDIUM, 1),
        Confidence::High => (MOMENTS_FOR_HIGH, 2),
    };
    if moments < needed || takes.len() < needed_takes {
        problems.push(format!(
            "this confidence needs {needed} expected moments in {needed_takes} or more cited takes, and there are {moments} in {}",
            takes.len()
        ));
    }
    problems
}

fn same(found: &Value, claimed: &Value) -> bool {
    match (found.as_f64(), claimed.as_f64()) {
        (Some(found), Some(claimed)) => (found - claimed).abs() < 1e-9,
        _ => found == claimed,
    }
}

pub fn label(dimension: Dimension) -> String {
    let value = serde_json::to_value(dimension).expect("a dimension is serializable");
    value.as_str().unwrap_or_default().into()
}
