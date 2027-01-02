//! Builds the competency view from session takes and locally imported judgments.
use std::{collections::BTreeMap, fs, io, path::Path, sync::OnceLock};

use jiff::Timestamp;
use pianissimo_analysis::competency::score_take;
use pianissimo_domain::competency::{
    Challenge, ComfortReport, CompetencyProfile, Criteria, Curriculum, Evidence, EvidenceSource,
    InstructorAssessment, Origin, Outcome, PracticeExposure, Purpose, RecordingRef, ResultSummary,
    Skill, SCHEMA_VERSION,
};
use serde::{Deserialize, Serialize};

use crate::{recordings::SessionTake, sessions::Store};

pub fn curriculum() -> &'static Curriculum {
    static CURRICULUM: OnceLock<Curriculum> = OnceLock::new();
    CURRICULUM.get_or_init(Curriculum::builtin)
}

pub fn skills() -> &'static [Skill] {
    static SKILLS: OnceLock<Vec<Skill>> = OnceLock::new();
    SKILLS.get_or_init(|| curriculum().skills())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub skill_id: String,
    pub purpose: Purpose,
    pub tempo_bpm: Option<u16>,
}

#[derive(Serialize)]
pub struct Catalog<'a> {
    pub curriculum: &'a Curriculum,
    pub skills: &'a [Skill],
    pub progress: BTreeMap<String, Overview>,
}

#[derive(Serialize)]
pub struct Overview {
    historical_level: u8,
    needs_reassessment: bool,
}

impl Catalog<'_> {
    pub fn new(store: &Store) -> io::Result<Self> {
        let progress = profile(store, None)?
            .competencies
            .into_iter()
            .map(|(id, result)| {
                (
                    id,
                    Overview {
                        historical_level: result.historical_level.number,
                        needs_reassessment: result.needs_reassessment,
                    },
                )
            })
            .collect();
        Ok(Self {
            curriculum: curriculum(),
            skills: skills(),
            progress,
        })
    }
}

#[derive(Serialize)]
pub struct Detail<'a> {
    pub skill: &'a Skill,
    pub prerequisites: Vec<&'a Skill>,
    pub challenges: Vec<Challenge>,
    pub progress: Option<ResultSummary>,
}

impl Detail<'_> {
    pub fn new(store: &Store, id: &str) -> io::Result<Option<Self>> {
        let Some(skill) = skills().iter().find(|skill| skill.id == id) else {
            return Ok(None);
        };
        let challenges = Purpose::ALL
            .into_iter()
            .filter_map(|purpose| curriculum().challenge(skill, purpose, None).ok())
            .collect();
        Ok(Some(Self {
            skill,
            prerequisites: curriculum().prerequisites(skill, skills()),
            challenges,
            progress: profile(store, Some(id))?.competencies.remove(id),
        }))
    }
}

#[derive(Serialize)]
pub struct SessionEvidence {
    pub schema_version: u32,
    pub assessments: Vec<Evidence>,
    pub comfort_reports: Vec<ComfortReport>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Imported {
    schema_version: u32,
    assessments: Vec<Evidence>,
    comfort_reports: Vec<ComfortReport>,
}

impl Default for Imported {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            assessments: vec![],
            comfort_reports: vec![],
        }
    }
}

fn import_path(store: &Store) -> std::path::PathBuf {
    store.directory().join("competencies.json")
}

fn read(store: &Store) -> io::Result<Imported> {
    match fs::read(import_path(store)) {
        Ok(bytes) => {
            let saved: Imported = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            if saved.schema_version != SCHEMA_VERSION {
                return Err(io::Error::other("Unsupported competency store version."));
            }
            Ok(saved)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Imported::default()),
        Err(error) => Err(error),
    }
}

fn write(path: &Path, state: &Imported) -> io::Result<()> {
    let directory = path.parent().expect("competency directory");
    fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(&mut file, state).map_err(io::Error::other)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn objective(take: &SessionTake) -> Option<Evidence> {
    let time: Timestamp = take.metadata.recording_started_at.parse().ok()?;
    score_take(&take.metadata, &take.midi, time.as_second())
}

pub fn session_evidence(
    store: &Store,
    session_id: &str,
    takes: &[SessionTake],
) -> io::Result<SessionEvidence> {
    let imported = read(store)?;
    let assessments: Vec<_> = takes
        .iter()
        .filter_map(objective)
        .chain(imported.assessments.into_iter().filter(|item| {
            item.recording.as_ref().is_some_and(|reference| {
                reference.session_id == session_id
                    && takes
                        .iter()
                        .any(|take| take.metadata.take_id == reference.take_id)
            })
        }))
        .collect();
    let comfort_reports = imported
        .comfort_reports
        .into_iter()
        .filter(|report| assessments.iter().any(|item| item.id == report.evidence_id))
        .collect();
    Ok(SessionEvidence {
        schema_version: SCHEMA_VERSION,
        assessments,
        comfort_reports,
    })
}

pub fn profile(store: &Store, skill_id: Option<&str>) -> io::Result<CompetencyProfile> {
    let imported = read(store)?;
    let matches = |id: &str| skill_id.is_none_or(|wanted| wanted == id);
    let mut evidence: Vec<_> = imported
        .assessments
        .into_iter()
        .filter(|item| matches(&item.challenge.skill_id))
        .collect();
    let mut practice: BTreeMap<String, PracticeExposure> = BTreeMap::new();
    for stored in store.competency_sessions(skill_id)? {
        for exercise in &stored.lesson.exercises {
            let Some(progress) = stored
                .session
                .exercises
                .iter()
                .find(|row| Some(row.exercise_id.as_str()) == exercise.id.as_deref())
            else {
                continue;
            };
            if progress.active_practice_us == 0 && progress.takes_recorded == 0 {
                continue;
            }
            for id in exercise.skill_ids.iter().filter(|id| matches(id)) {
                if practice
                    .get(id)
                    .is_none_or(|first| first.started_at > stored.session.started_at)
                {
                    practice.insert(
                        id.clone(),
                        PracticeExposure {
                            session_id: stored.session.session_id.clone(),
                            exercise_id: progress.exercise_id.clone(),
                            started_at: stored.session.started_at.clone(),
                        },
                    );
                }
            }
        }
        if stored.lesson.exercises.iter().any(|exercise| {
            exercise
                .check_in
                .as_ref()
                .and_then(|check| check.snapshot.as_ref())
                .is_some_and(|challenge| matches(&challenge.skill_id))
        }) {
            evidence.extend(
                store
                    .takes(&stored.session)?
                    .iter()
                    .filter_map(objective)
                    .filter(|item| matches(&item.challenge.skill_id)),
            );
        }
    }
    Ok(curriculum().profile(
        skills(),
        evidence,
        &imported.comfort_reports,
        practice,
        Timestamp::now().as_second(),
    ))
}

pub fn compact(mut profile: CompetencyProfile) -> CompetencyProfile {
    for result in profile.competencies.values_mut() {
        let mut conditions = std::collections::BTreeSet::new();
        let mut tempos = std::mem::take(&mut result.demonstrated_tempos);
        tempos.reverse();
        tempos.retain(|tempo| {
            let comfortable = result
                .comfort_reports
                .iter()
                .any(|report| report.evidence_id == tempo.evidence_id && report.comfortable);
            conditions.insert((tempo.target_bpm, tempo.metronome.clone(), comfortable))
        });
        tempos.reverse();
        result.demonstrated_tempos = tempos;
        let recent = result.evidence.len().saturating_sub(12);
        let supporting: Vec<_> = result
            .level
            .evidence_ids
            .iter()
            .chain(&result.historical_level.evidence_ids)
            .chain(
                result
                    .demonstrated_tempos
                    .iter()
                    .map(|tempo| &tempo.evidence_id),
            )
            .collect();
        let mut index = 0;
        result.evidence.retain(|evidence| {
            let keep = index >= recent || supporting.contains(&&evidence.id);
            index += 1;
            keep
        });
        result.comfort_reports.retain(|report| {
            result
                .evidence
                .iter()
                .any(|item| item.id == report.evidence_id)
        });
    }
    profile
}

pub fn import_assessment(store: &Store, assessment: InstructorAssessment) -> Result<(), String> {
    if assessment.schema_version != SCHEMA_VERSION
        || !valid_id(&assessment.id)
        || !text(&assessment.assessor, 160)
        || !text(&assessment.rationale, 2400)
        || !text(&assessment.context, 400)
        || !(0..=Timestamp::now().as_second()).contains(&assessment.performed_at)
    {
        return Err(
            "Supply an ID, assessor, context, rationale, and a valid assessment time.".into(),
        );
    }
    let mut saved = read(store).map_err(|e| e.to_string())?;
    let id = format!("instructor:{}", assessment.id);
    if let Some(previous) = saved.assessments.iter().find(|item| item.id == id) {
        return if matches!(&previous.origin, Origin::Instructor { assessment: old } if old == &assessment)
        {
            Ok(())
        } else {
            Err("An assessment with this ID already exists.".into())
        };
    }
    let skill = skills()
        .iter()
        .find(|skill| skill.id == assessment.skill_id)
        .ok_or("Unknown skill.")?;
    let challenge = curriculum().challenge(skill, assessment.purpose, None)?;
    let Criteria::Instructor { rubric } = &challenge.criteria else {
        return Err("This challenge uses measured MIDI criteria.".into());
    };
    if challenge.reference.revision != assessment.revision
        || assessment.rubric_met.len() != rubric.len()
    {
        return Err("Use the current rubric revision and supply one result per item.".into());
    }
    let (recording, performed_at) = match &assessment.source {
        EvidenceSource::Observation { reference } if text(reference, 400) => {
            (None, assessment.performed_at)
        }
        EvidenceSource::Observation { .. } => {
            return Err("Give the observation a reference.".into())
        }
        EvidenceSource::Recording {
            session_id,
            take_id,
        } => {
            let stored = store
                .read(session_id, None)
                .map_err(|_| "Unknown recording session.")?;
            let take = store
                .takes(&stored.session)
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|item| {
                    item.metadata.take_id == *take_id
                        && item.metadata.exercise.as_ref().is_some_and(|exercise| {
                            exercise.skill_ids.contains(&assessment.skill_id)
                                && exercise
                                    .check_in
                                    .as_ref()
                                    .is_none_or(|check| check.purpose == assessment.purpose)
                        })
                })
                .ok_or("No recording in that session links to this skill.")?;
            let recorded_at: Timestamp = take
                .metadata
                .recording_started_at
                .parse()
                .map_err(|_| "The recording has an invalid timestamp.")?;
            (
                Some(RecordingRef::new(session_id, &take.exercise_id, take_id)),
                recorded_at.as_second(),
            )
        }
    };
    let outcome = if assessment.rubric_met.iter().all(|met| *met) {
        Outcome::Passed
    } else {
        Outcome::BelowCriteria
    };
    saved.assessments.push(Evidence {
        id,
        performed_at,
        challenge,
        outcome,
        recording,
        origin: Origin::Instructor { assessment },
    });
    write(&import_path(store), &saved).map_err(|e| e.to_string())
}

pub fn report_comfort(store: &Store, report: ComfortReport) -> Result<(), String> {
    if report.comment.len() > 400 {
        return Err("Use at most 400 bytes for the comfort comment.".into());
    }
    let profile = profile(store, None).map_err(|e| e.to_string())?;
    if !profile
        .competencies
        .values()
        .flat_map(|skill| &skill.evidence)
        .any(|item| item.id == report.evidence_id && matches!(item.origin, Origin::Midi { .. }))
    {
        return Err("Choose a measured check-in from a finished session.".into());
    }
    let mut saved = read(store).map_err(|e| e.to_string())?;
    saved
        .comfort_reports
        .retain(|past| past.evidence_id != report.evidence_id);
    saved.comfort_reports.push(report);
    write(&import_path(store), &saved).map_err(|e| e.to_string())
}

fn text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}
