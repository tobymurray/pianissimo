use super::{Challenge, Curriculum, Purpose, Skill, SCHEMA_VERSION};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const DAY: i64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordingRef {
    pub session_id: String,
    pub take_id: String,
    pub midi_path: String,
    pub metadata_path: String,
    pub session_export_path: String,
}

impl RecordingRef {
    pub fn new(session_id: &str, exercise_id: &str, take_id: &str) -> Self {
        let stem = format!("takes/{exercise_id}/{take_id}");
        Self {
            session_id: session_id.into(),
            take_id: take_id.into(),
            midi_path: format!("{stem}.mid"),
            metadata_path: format!("{stem}.json"),
            session_export_path: format!("/api/v1/sessions/{session_id}/export"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum EvidenceSource {
    Recording { session_id: String, take_id: String },
    Observation { reference: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstructorAssessment {
    pub schema_version: u32,
    pub id: String,
    pub skill_id: String,
    pub revision: u32,
    pub purpose: Purpose,
    pub assessor: String,
    pub rationale: String,
    pub context: String,
    pub performed_at: i64,
    pub source: EvidenceSource,
    pub rubric_met: Vec<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComfortReport {
    pub evidence_id: String,
    pub comfortable: bool,
    pub comment: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub id: String,
    /// UTC Unix seconds for an observed performance or instructor assessment.
    pub performed_at: i64,
    pub challenge: Challenge,
    pub outcome: Outcome,
    pub recording: Option<RecordingRef>,
    #[serde(flatten)]
    pub origin: Origin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Passed,
    BelowCriteria,
    Insufficient,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source_type", rename_all = "snake_case")]
pub enum Origin {
    Midi { metrics: MidiEvidence },
    Instructor { assessment: InstructorAssessment },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiEvidence {
    pub analysis_version: u32,
    pub expected_attacks: usize,
    pub played_attacks: usize,
    pub matching_attacks: usize,
    pub demonstrated_bpm: Option<f64>,
    pub max_interval_error_percent: Option<f64>,
    pub failures: Vec<String>,
    pub metronome: String,
    pub metronome_bpm: Option<u16>,
    pub assessment_range_us: Option<[u64; 2]>,
    #[serde(default)]
    pub pedal_used: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Level {
    pub number: u8,
    pub evidence_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultSummary {
    pub skill: Skill,
    pub level: Level,
    pub historical_level: Level,
    pub introduced: bool,
    pub first_practice: Option<PracticeExposure>,
    pub initial_success: bool,
    pub repeatable: bool,
    pub retention_passed: bool,
    pub transfer_passed: bool,
    pub retention_due_at: Option<i64>,
    pub needs_reassessment: bool,
    pub maximum_comfortable_bpm: Option<u16>,
    pub demonstrated_tempos: Vec<TempoDemonstration>,
    pub passed: Vec<Purpose>,
    pub outstanding: Vec<Purpose>,
    pub overdue: Vec<Purpose>,
    pub persistent_weaknesses: Vec<String>,
    pub recent_improvements: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub comfort_reports: Vec<ComfortReport>,
    pub challenges: Vec<Challenge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TempoDemonstration {
    pub target_bpm: u16,
    pub measured_bpm: f64,
    pub metronome: String,
    pub evidence_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PracticeExposure {
    pub session_id: String,
    pub exercise_id: String,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompetencyProfile {
    pub schema_version: u32,
    pub created_at: i64,
    pub curriculum: Curriculum,
    pub catalog_size: usize,
    pub unintroduced_count: usize,
    /// The built-in catalog describes all remaining, unintroduced skills.
    pub competencies: BTreeMap<String, ResultSummary>,
}

impl Curriculum {
    pub fn profile(
        &self,
        skills: &[Skill],
        evidence: Vec<Evidence>,
        comfort: &[ComfortReport],
        mut practice: BTreeMap<String, PracticeExposure>,
        now: i64,
    ) -> CompetencyProfile {
        let mut by_skill: BTreeMap<String, Vec<Evidence>> = BTreeMap::new();
        for item in evidence {
            by_skill
                .entry(item.challenge.skill_id.clone())
                .or_default()
                .push(item);
        }
        let competencies: BTreeMap<_, _> = skills
            .iter()
            .filter_map(|skill| {
                let items = by_skill.remove(&skill.id).unwrap_or_default();
                let exposure = practice.remove(&skill.id);
                if items.is_empty() && exposure.is_none() {
                    return None;
                }
                Some((
                    skill.id.clone(),
                    self.progress(skill, items, comfort, exposure, now),
                ))
            })
            .collect();
        CompetencyProfile {
            schema_version: SCHEMA_VERSION,
            created_at: now,
            curriculum: self.clone(),
            catalog_size: skills.len(),
            unintroduced_count: skills.len() - competencies.len(),
            competencies,
        }
    }

    fn progress(
        &self,
        skill: &Skill,
        mut items: Vec<Evidence>,
        comfort: &[ComfortReport],
        first_practice: Option<PracticeExposure>,
        now: i64,
    ) -> ResultSummary {
        items.sort_by(|left, right| {
            (left.performed_at, &left.id).cmp(&(right.performed_at, &right.id))
        });
        items.dedup_by(|right, left| left.id == right.id);
        let revision = self.family(skill).revision;
        let mut versions: BTreeMap<u32, Vec<&Evidence>> = BTreeMap::new();
        for item in &items {
            versions
                .entry(item.challenge.reference.revision)
                .or_default()
                .push(item);
        }
        let current = versions
            .get(&revision)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let status = self.achievement(current);
        let historical = versions
            .values()
            .map(|evidence| self.achievement(evidence).level)
            .max_by_key(|level| level.number)
            .unwrap_or_default();
        let latest_retention_failed = current
            .iter()
            .rev()
            .find(|event| event.challenge.purpose == Purpose::Retention)
            .is_some_and(|event| event.outcome == Outcome::BelowCriteria);
        let needs_reassessment = status.due.is_some_and(|at| now >= at)
            || latest_retention_failed
            || historical.number > status.level.number;
        let passed: Vec<_> = Purpose::ALL
            .into_iter()
            .filter(|purpose| {
                current.iter().any(|item| {
                    item.challenge.purpose == *purpose
                        && item.outcome == Outcome::Passed
                        && (*purpose != Purpose::Retention || status.retention)
                })
            })
            .collect();
        let outstanding = [
            Purpose::Guided,
            Purpose::Independent,
            Purpose::Retention,
            Purpose::Transfer,
        ]
        .into_iter()
        .filter(|purpose| {
            !passed.contains(purpose) && !(*purpose == Purpose::Guided && status.level.number >= 2)
        })
        .collect();
        let overdue = if needs_reassessment && historical.number >= 2 {
            vec![Purpose::Retention]
        } else {
            vec![]
        };
        let comfort_reports: Vec<_> = comfort
            .iter()
            .filter(|report| items.iter().any(|item| item.id == report.evidence_id))
            .cloned()
            .collect();
        let demonstrated_tempos: Vec<_> = current
            .iter()
            .filter_map(|item| {
                if item.outcome != Outcome::Passed {
                    return None;
                }
                let Origin::Midi { metrics } = &item.origin else {
                    return None;
                };
                let super::Criteria::Midi { tempo_bpm, .. } = item.challenge.criteria else {
                    return None;
                };
                Some(TempoDemonstration {
                    target_bpm: tempo_bpm,
                    measured_bpm: metrics.demonstrated_bpm?,
                    metronome: metrics.metronome.clone(),
                    evidence_id: item.id.clone(),
                })
            })
            .collect();
        let maximum_comfortable_bpm = demonstrated_tempos
            .iter()
            .filter(|tempo| {
                comfort_reports
                    .iter()
                    .any(|report| report.evidence_id == tempo.evidence_id && report.comfortable)
            })
            .map(|tempo| tempo.target_bpm)
            .max();

        // Only compare fixed-tempo independent check-ins under the same metronome condition.
        let comparable: Vec<_> = current
            .iter()
            .rev()
            .filter_map(|item| {
                if item.challenge.purpose != Purpose::Independent {
                    return None;
                }
                let Origin::Midi { metrics } = &item.origin else {
                    return None;
                };
                Some((*item, metrics))
            })
            .collect();
        let mut persistent_weaknesses = Vec::new();
        let mut recent_improvements = Vec::new();
        if let Some((latest, latest_metrics)) = comparable.first() {
            let mut sessions = BTreeSet::new();
            sessions.insert(context_id(latest));
            let earlier: Vec<_> = comparable
                .iter()
                .skip(1)
                .filter(|(item, metrics)| {
                    metrics.metronome == latest_metrics.metronome
                        && metrics.metronome_bpm == latest_metrics.metronome_bpm
                        && item.challenge.criteria == latest.challenge.criteria
                        && sessions.insert(context_id(item))
                })
                .take(3)
                .collect();
            for (prior, metrics) in earlier {
                if prior.outcome != Outcome::BelowCriteria {
                    continue;
                }
                for reason in &metrics.failures {
                    let list = if latest.outcome == Outcome::Passed {
                        &mut recent_improvements
                    } else if latest_metrics.failures.contains(reason) {
                        &mut persistent_weaknesses
                    } else {
                        continue;
                    };
                    if !list.contains(reason) {
                        list.push(reason.clone());
                    }
                }
            }
        }
        ResultSummary {
            skill: skill.clone(),
            initial_success: status.level.number > 0,
            level: status.level,
            historical_level: historical,
            introduced: true,
            first_practice,
            repeatable: status.repeatable,
            retention_passed: status.retention,
            transfer_passed: status.transfer,
            retention_due_at: status.due,
            needs_reassessment,
            maximum_comfortable_bpm,
            demonstrated_tempos,
            passed,
            outstanding,
            overdue,
            persistent_weaknesses,
            recent_improvements,
            evidence: items,
            comfort_reports,
            challenges: [Purpose::Guided, Purpose::Independent, Purpose::Transfer]
                .into_iter()
                .filter_map(|purpose| self.challenge(skill, purpose, None).ok())
                .collect(),
        }
    }

    fn achievement(&self, items: &[&Evidence]) -> Achievement {
        let mut status = Achievement::default();
        let Some(policy) = items.first().map(|item| &item.challenge.advancement) else {
            return status;
        };
        let mut sessions = BTreeSet::new();
        let mut independent = Vec::new();
        let mut retained = None;
        let mut transfer = None;
        for item in items
            .iter()
            .copied()
            .filter(|item| item.outcome == Outcome::Passed)
        {
            match item.challenge.purpose {
                Purpose::Guided if status.level.number == 0 => {
                    status.level = Level {
                        number: 1,
                        evidence_ids: vec![item.id.clone()],
                    }
                }
                Purpose::Independent => {
                    if status.level.number < 2 {
                        status.level = Level {
                            number: 2,
                            evidence_ids: vec![item.id.clone()],
                        };
                    }
                    if sessions.insert(context_id(item)) {
                        independent.push(item);
                    }
                }
                Purpose::Retention
                    if independent.first().is_some_and(|first| {
                        item.performed_at
                            >= first.performed_at + policy.initial_retention_days * DAY
                            && context_id(first) != context_id(item)
                    }) =>
                {
                    retained = Some(item);
                    if sessions.insert(context_id(item)) {
                        independent.push(item);
                    }
                }
                Purpose::Transfer => {
                    if matches!(item.origin, Origin::Instructor { .. }) {
                        transfer.get_or_insert(item);
                    }
                }
                _ => {}
            }
            status.repeatable = sessions.len() >= policy.repeat_sessions;
            status.retention = retained.is_some();
            if status.level.number == 2 && status.repeatable {
                if let Some(item) = retained {
                    let mut ids: Vec<_> = independent
                        .iter()
                        .take(policy.repeat_sessions)
                        .map(|e| e.id.clone())
                        .collect();
                    if !ids.contains(&item.id) {
                        ids.push(item.id.clone());
                    }
                    status.level = Level {
                        number: 3,
                        evidence_ids: ids,
                    };
                }
            }
        }
        if let Some(item) = transfer {
            status.transfer = true;
            if status.level.number == 3 {
                status.level.number = 4;
                status.level.evidence_ids.push(item.id.clone());
            }
        }
        status.due = retained
            .map(|item| item.performed_at + policy.reassessment_days * DAY)
            .or_else(|| {
                independent
                    .first()
                    .map(|item| item.performed_at + policy.initial_retention_days * DAY)
            });
        status
    }
}

#[derive(Default)]
struct Achievement {
    level: Level,
    repeatable: bool,
    retention: bool,
    transfer: bool,
    due: Option<i64>,
}

fn context_id(item: &Evidence) -> String {
    item.recording
        .as_ref()
        .map(|reference| reference.session_id.clone())
        .unwrap_or_else(|| format!("observation-day-{}", item.performed_at.div_euclid(DAY)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::competency::Criteria;

    #[test]
    fn practice_exposure_introduces_a_skill_without_advancing_it() {
        let curriculum = Curriculum::builtin();
        let skills = curriculum.skills();
        let skill = &skills[0];
        let practice = PracticeExposure {
            session_id: "session-a".into(),
            exercise_id: "lesson-scale".into(),
            started_at: "2026-01-02T15:00:00Z".into(),
        };
        let profile = curriculum.profile(
            &skills,
            vec![],
            &[],
            BTreeMap::from([(skill.id.clone(), practice)]),
            DAY,
        );
        let result = &profile.competencies[&skill.id];
        assert!(result.introduced);
        assert_eq!(
            result.first_practice.as_ref().unwrap().exercise_id,
            "lesson-scale"
        );
        assert_eq!(result.level.number, 0);
        assert!(result.passed.is_empty());
        assert!(!result.initial_success);
    }

    #[test]
    fn separates_one_pass_repeatability_delayed_retention_transfer_and_comfort() {
        let mut curriculum = Curriculum::builtin();
        let skills = curriculum.skills();
        let skill = skills
            .iter()
            .find(|skill| skill.id == "scale-major-c-right-1oct")
            .unwrap();
        let evidence = |id: &str, session: &str, day: i64, purpose, bpm, outcome| {
            let challenge = curriculum.challenge(skill, purpose, bpm).unwrap();
            let origin = if let Criteria::Midi { tempo_bpm, .. } = challenge.criteria {
                Origin::Midi {
                    metrics: MidiEvidence {
                        analysis_version: 1,
                        expected_attacks: 15,
                        played_attacks: 15,
                        matching_attacks: 15,
                        demonstrated_bpm: Some(f64::from(tempo_bpm)),
                        max_interval_error_percent: Some(0.0),
                        failures: vec![],
                        metronome: "off".into(),
                        metronome_bpm: None,
                        assessment_range_us: None,
                        pedal_used: None,
                    },
                }
            } else {
                Origin::Instructor {
                    assessment: InstructorAssessment {
                        schema_version: 1,
                        id: id.into(),
                        skill_id: skill.id.clone(),
                        revision: 1,
                        purpose,
                        assessor: "Teacher".into(),
                        rationale: "The phrase follows the harmony.".into(),
                        context: "New accompaniment".into(),
                        performed_at: day * DAY,
                        source: EvidenceSource::Observation {
                            reference: "lesson-note-1".into(),
                        },
                        rubric_met: vec![true, true],
                    },
                }
            };
            Evidence {
                id: id.into(),
                performed_at: day * DAY,
                challenge,
                outcome,
                recording: Some(RecordingRef::new(session, "exercise", id)),
                origin,
            }
        };
        let mut items = vec![
            evidence(
                "initial",
                "session-a",
                1,
                Purpose::Independent,
                None,
                Outcome::Passed,
            ),
            evidence(
                "retry",
                "session-a",
                1,
                Purpose::Independent,
                None,
                Outcome::Passed,
            ),
            evidence(
                "too-early",
                "session-b",
                3,
                Purpose::Retention,
                None,
                Outcome::Passed,
            ),
            evidence(
                "probe",
                "session-b",
                3,
                Purpose::TempoProbe,
                Some(110),
                Outcome::Passed,
            ),
        ];
        let comfort = [ComfortReport {
            evidence_id: "probe".into(),
            comfortable: true,
            comment: String::new(),
        }];
        let profile = |items: &[Evidence], now| {
            curriculum
                .profile(
                    &skills,
                    items.to_vec(),
                    &comfort,
                    BTreeMap::new(),
                    now * DAY,
                )
                .competencies
                .remove(&skill.id)
                .unwrap()
        };
        let first = profile(&items, 4);
        assert_eq!(first.level.number, 2);
        assert!(!first.repeatable);
        assert!(!first.retention_passed);
        assert_eq!(first.maximum_comfortable_bpm, Some(110));

        items.push(evidence(
            "retained",
            "session-c",
            8,
            Purpose::Retention,
            None,
            Outcome::Passed,
        ));
        let retained = profile(&items, 9);
        assert_eq!(retained.level.number, 3);
        assert!(retained.repeatable && retained.retention_passed);
        items.push(evidence(
            "application",
            "session-d",
            9,
            Purpose::Transfer,
            None,
            Outcome::Passed,
        ));
        items.push(evidence(
            "later-slip",
            "session-e",
            20,
            Purpose::Retention,
            None,
            Outcome::BelowCriteria,
        ));
        let later = profile(&items, 40);
        assert_eq!(later.level.number, 4);
        assert_eq!(later.overdue, [Purpose::Retention]);
        assert!(later.needs_reassessment);
        assert!(later
            .level
            .evidence_ids
            .contains(&"application".to_string()));

        curriculum
            .families
            .iter_mut()
            .find(|family| family.id == "scale-major")
            .unwrap()
            .revision += 1;
        let revised = curriculum
            .profile(&skills, items, &[], BTreeMap::new(), 40 * DAY)
            .competencies
            .remove(&skill.id)
            .unwrap();
        assert_eq!(revised.level.number, 0);
        assert_eq!(revised.historical_level.number, 4);
    }
}
