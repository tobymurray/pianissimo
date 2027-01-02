//! Versioned curriculum definitions and evidence shared by the dashboard and analyzer.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{assessment::ExpectedEvent, Assessment, Content, Exercise, Hands, Lesson};

mod progress;
pub mod syllabus;
pub use progress::*;

pub const SCHEMA_VERSION: u32 = 1;
pub const KEYS: [&str; 12] = [
    "C", "C♯", "D", "E♭", "E", "F", "F♯", "G", "A♭", "A", "B♭", "B",
];
const KEY_IDS: [&str; 12] = [
    "c", "cs", "d", "eb", "e", "f", "fs", "g", "ab", "a", "bb", "b",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Scales,
    Chords,
    Arpeggios,
    Rhythm,
    Musicianship,
    Performance,
}

impl Category {
    pub const ALL: [Self; 6] = [
        Self::Scales,
        Self::Chords,
        Self::Arpeggios,
        Self::Rhythm,
        Self::Musicianship,
        Self::Performance,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Scales => "Scales",
            Self::Chords => "Chords",
            Self::Arpeggios => "Arpeggios",
            Self::Rhythm => "Rhythm",
            Self::Musicianship => "Musicianship",
            Self::Performance => "Performance",
        }
    }
    pub fn keyed(self) -> bool {
        matches!(self, Self::Scales | Self::Chords | Self::Arpeggios)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Curriculum {
    pub schema_version: u32,
    pub revision: u32,
    pub repeat_sessions: usize,
    pub initial_retention_days: i64,
    pub reassessment_days: i64,
    pub midi: MidiCriteria,
    pub families: Vec<Family>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Family {
    pub id: String,
    pub title: String,
    pub category: Category,
    pub revision: u32,
    pub instruction: String,
    pub practice_ceiling_seconds: u16,
    #[serde(default)]
    pub prerequisite_families: Vec<String>,
    pub rubric: Vec<String>,
    pub template: Template,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Template {
    Scale {
        ascending: Vec<u8>,
        #[serde(default)]
        descending: Vec<u8>,
        octaves: Vec<u8>,
        /// A zero span denotes a five-note scale from the tonic to a fifth.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        contrary_spans: Vec<u8>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        contrary_offsets: Vec<ContraryOffset>,
    },
    Chord {
        intervals: Vec<u8>,
    },
    Arpeggio {
        intervals: Vec<u8>,
        octaves: Vec<u8>,
    },
    Rhythm {
        steps: Vec<u16>,
        subdivision: u8,
    },
    Instructor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContraryOffset {
    pub left_start: u8,
    pub right_start: u8,
    pub octaves: u8,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScaleMotion {
    #[default]
    Similar,
    Contrary {
        left_start: u8,
        right_start: u8,
    },
}

impl ScaleMotion {
    pub fn is_similar(&self) -> bool {
        matches!(self, Self::Similar)
    }

    pub fn separation(self) -> Option<u8> {
        match self {
            Self::Similar => None,
            Self::Contrary {
                left_start,
                right_start,
            } => right_start.checked_sub(left_start),
        }
    }
}

pub fn scale_span_label(octaves: u8) -> String {
    match octaves {
        0 => "To the fifth".into(),
        1 => "1 octave".into(),
        octaves => format!("{octaves} octaves"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skill {
    pub id: String,
    pub family_id: String,
    pub title: String,
    pub category: Category,
    pub key: Option<u8>,
    pub hands: Option<Hands>,
    /// For a contrary-motion scale, zero represents the fifth.
    pub octaves: Option<u8>,
    pub inversion: Option<u8>,
    #[serde(default, skip_serializing_if = "ScaleMotion::is_similar")]
    pub motion: ScaleMotion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Guided,
    Independent,
    Retention,
    Transfer,
    TempoProbe,
}

impl Purpose {
    pub const ALL: [Self; 5] = [
        Self::Guided,
        Self::Independent,
        Self::Retention,
        Self::Transfer,
        Self::TempoProbe,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Guided => "Guided",
            Self::Independent => "Independent",
            Self::Retention => "Retention",
            Self::Transfer => "Transfer",
            Self::TempoProbe => "Tempo probe",
        }
    }
    fn suffix(self) -> &'static str {
        match self {
            Self::Guided => "guided",
            Self::Transfer => "transfer",
            Self::Independent | Self::Retention | Self::TempoProbe => "standard",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChallengeRef {
    pub challenge_id: String,
    pub revision: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckIn {
    #[serde(flatten)]
    pub reference: ChallengeRef,
    pub purpose: Purpose,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_bpm: Option<u16>,
    /// Resolved by Pianissimo before the take. Lesson authors can omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Challenge>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Challenge {
    pub skill_id: String,
    pub category: Category,
    #[serde(default, skip_serializing_if = "ScaleMotion::is_similar")]
    pub motion: ScaleMotion,
    #[serde(flatten)]
    pub reference: ChallengeRef,
    pub purpose: Purpose,
    pub instruction: String,
    pub practice_ceiling_seconds: u16,
    pub advancement: AdvancementPolicy,
    pub criteria: Criteria,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvancementPolicy {
    pub repeat_sessions: usize,
    pub initial_retention_days: i64,
    pub reassessment_days: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Criteria {
    Midi {
        tempo_bpm: u16,
        subdivision: u8,
        moments: Vec<Moment>,
        #[serde(flatten)]
        limits: MidiCriteria,
    },
    Instructor {
        rubric: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiCriteria {
    pub tempo_tolerance_percent: u8,
    pub interval_tolerance_percent: u16,
    pub chord_spread_ms: u16,
    pub guided_bpm: u16,
    pub practical_bpm: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moment {
    /// Steps from the first expected onset, at the challenge subdivision.
    pub step: u16,
    pub pitches: Vec<u8>,
}

fn hand_id(hand: Hands) -> &'static str {
    match hand {
        Hands::Left => "left",
        Hands::Right => "right",
        Hands::Both => "both",
    }
}

pub fn inversion_label(inversion: u8) -> &'static str {
    ["Root", "1st inversion", "2nd inversion", "3rd inversion"][usize::from(inversion.min(3))]
}

impl Curriculum {
    pub fn builtin() -> Self {
        serde_json::from_str(include_str!("../../../curriculum/foundation.json"))
            .expect("valid built-in curriculum")
    }

    pub fn skills(&self) -> Vec<Skill> {
        let mut skills = Vec::new();
        for family in &self.families {
            let (octaves, inversions): (&[u8], u8) = match &family.template {
                Template::Scale { octaves, .. } => (octaves, 1),
                Template::Arpeggio { intervals, octaves } => (octaves, intervals.len() as u8),
                Template::Chord { intervals } => (&[1], intervals.len() as u8),
                _ => {
                    skills.push(Skill {
                        id: family.id.clone(),
                        family_id: family.id.clone(),
                        title: family.title.clone(),
                        category: family.category,
                        key: None,
                        hands: None,
                        octaves: None,
                        inversion: None,
                        motion: ScaleMotion::Similar,
                    });
                    continue;
                }
            };
            for (key, key_id) in KEY_IDS.iter().enumerate() {
                for &octave in octaves {
                    for inversion in 0..inversions {
                        for hand in [Hands::Right, Hands::Left, Hands::Both] {
                            let inversion =
                                (family.category != Category::Scales).then_some(inversion);
                            if family.category == Category::Chords && hand == Hands::Both {
                                continue;
                            }
                            let mut id = format!("{}-{key_id}-{}", family.id, hand_id(hand));
                            let mut title = format!(
                                "{} {} · {} hand{}",
                                KEYS[key],
                                family.title,
                                hand_id(hand),
                                if hand == Hands::Both { "s" } else { "" }
                            );
                            if family.category != Category::Chords {
                                id.push_str(&format!("-{octave}oct"));
                                title.push_str(&format!(
                                    " · {octave} octave{}",
                                    if octave == 1 { "" } else { "s" }
                                ));
                            }
                            if let Some(inversion) = inversion {
                                id.push_str(&format!("-inv{inversion}"));
                                title.push_str(&format!(" · {}", inversion_label(inversion)));
                            }
                            skills.push(Skill {
                                id,
                                family_id: family.id.clone(),
                                title,
                                category: family.category,
                                key: Some(key as u8),
                                hands: Some(hand),
                                octaves: (family.category != Category::Chords).then_some(octave),
                                inversion,
                                motion: ScaleMotion::Similar,
                            });
                        }
                    }
                }
            }
            if let Template::Scale {
                contrary_spans,
                contrary_offsets,
                ..
            } = &family.template
            {
                let shared = (0..12).flat_map(|key| {
                    contrary_spans.iter().map(move |&octaves| ContraryOffset {
                        left_start: 60 + key,
                        right_start: 60 + key,
                        octaves,
                    })
                });
                skills.extend(
                    shared
                        .chain(contrary_offsets.iter().copied())
                        .map(|start| contrary_skill(family, start)),
                );
            }
        }
        skills
    }

    pub fn family(&self, skill: &Skill) -> &Family {
        self.families
            .iter()
            .find(|family| family.id == skill.family_id)
            .expect("catalog skill")
    }

    pub fn prerequisites<'a>(&self, skill: &Skill, skills: &'a [Skill]) -> Vec<&'a Skill> {
        let family = self.family(skill);
        let root_inversion = skill.inversion.map(|_| 0);
        let mut prerequisite = Vec::new();
        if skill.hands == Some(Hands::Both) {
            prerequisite.extend(skills.iter().filter(|other| {
                let key = match (skill.motion, other.hands) {
                    (ScaleMotion::Contrary { right_start, .. }, Some(Hands::Right)) => {
                        Some(right_start % 12)
                    }
                    _ => skill.key,
                };
                other.family_id == skill.family_id
                    && other.key == key
                    && other.octaves == skill.octaves.map(|span| span.max(1))
                    && other.inversion == skill.inversion
                    && matches!(other.hands, Some(Hands::Left | Hands::Right))
            }));
        }
        if skill.inversion.is_some_and(|value| value > 0)
            || skill.octaves.is_some_and(|value| value > 1)
        {
            if let Some(root) = skills.iter().find(|other| {
                other.family_id == skill.family_id
                    && other.key == skill.key
                    && other.hands == skill.hands
                    && other.motion == skill.motion
                    && other.inversion == root_inversion
                    && other.octaves == skill.octaves.map(|_| 1)
            }) {
                prerequisite.push(root);
            }
        }
        for id in &family.prerequisite_families {
            if let Some(other) = skills.iter().find(|other| {
                &other.family_id == id
                    && (other.key.is_none()
                        || (other.key == skill.key && other.hands == skill.hands))
                    && other.motion == skill.motion
                    && other.inversion.unwrap_or(0) == 0
                    && other.octaves.unwrap_or(1) == 1
            }) {
                prerequisite.push(other);
            }
        }
        prerequisite
    }

    pub fn challenge(
        &self,
        skill: &Skill,
        purpose: Purpose,
        tempo: Option<u16>,
    ) -> Result<Challenge, String> {
        let family = self.family(skill);
        if tempo.is_some() && purpose != Purpose::TempoProbe {
            return Err("Only a tempo probe accepts a tempo override.".into());
        }
        let criteria =
            if purpose == Purpose::Transfer || matches!(family.template, Template::Instructor) {
                if purpose == Purpose::TempoProbe {
                    return Err("This skill uses an instructor rubric.".into());
                }
                Criteria::Instructor {
                    rubric: family.rubric.clone(),
                }
            } else {
                let tempo_bpm = tempo.unwrap_or(if purpose == Purpose::Guided {
                    self.midi.guided_bpm
                } else {
                    self.midi.practical_bpm
                });
                crate::validate_tempo(tempo_bpm)?;
                let (subdivision, moments) = moments(skill, &family.template);
                Criteria::Midi {
                    tempo_bpm,
                    subdivision,
                    moments,
                    limits: self.midi.clone(),
                }
            };
        let instruction = if purpose == Purpose::Transfer {
            format!(
                "Apply this skill in a new musical context. {}",
                family.rubric.join(" ")
            )
        } else if skill.motion.is_similar() {
            family.instruction.clone()
        } else {
            "Start from the indicated key or keys. Move outward with the left hand descending and the right hand ascending. Turn together and return to the starting position once, in even eighth notes.".into()
        };
        Ok(Challenge {
            skill_id: skill.id.clone(),
            category: skill.category,
            motion: skill.motion,
            reference: ChallengeRef {
                challenge_id: format!("{}-{}", skill.id, purpose.suffix()),
                revision: family.revision,
            },
            purpose,
            instruction,
            criteria,
            practice_ceiling_seconds: family.practice_ceiling_seconds,
            advancement: AdvancementPolicy {
                repeat_sessions: self.repeat_sessions,
                initial_retention_days: self.initial_retention_days,
                reassessment_days: self.reassessment_days,
            },
        })
    }

    pub fn resolve(&self, check: &CheckIn, skills: &[Skill]) -> Result<Challenge, String> {
        let skill = skills
            .iter()
            .find(|skill| {
                check
                    .reference
                    .challenge_id
                    .strip_suffix(check.purpose.suffix())
                    .and_then(|id| id.strip_suffix('-'))
                    == Some(skill.id.as_str())
            })
            .ok_or("Unknown challenge or incompatible purpose.")?;
        let challenge = self.challenge(skill, check.purpose, check.tempo_bpm)?;
        if challenge.reference != check.reference {
            return Err("The challenge revision is no longer available.".into());
        }
        Ok(challenge)
    }

    pub fn prepare_lesson(&self, lesson: &mut Lesson) -> Result<(), String> {
        if lesson
            .exercises
            .iter()
            .all(|e| e.skill_ids.is_empty() && e.challenges.is_empty() && e.check_in.is_none())
        {
            return Ok(());
        }
        let skills = self.skills();
        let challenge_revisions: BTreeMap<_, _> = skills
            .iter()
            .flat_map(|skill| {
                let revision = self.family(skill).revision;
                ["guided", "standard", "transfer"]
                    .map(|kind| (format!("{}-{kind}", skill.id), revision))
            })
            .collect();
        let ids: BTreeSet<_> = skills.iter().map(|skill| skill.id.as_str()).collect();
        for exercise in &mut lesson.exercises {
            if exercise
                .skill_ids
                .iter()
                .any(|id| !ids.contains(id.as_str()))
                || exercise.challenges.iter().any(|reference| {
                    challenge_revisions.get(&reference.challenge_id) != Some(&reference.revision)
                })
            {
                return Err(
                    "The exercise refers to an unknown skill or challenge revision.".into(),
                );
            }
            if let Some(check) = &exercise.check_in {
                let challenge = self.resolve(check, &skills)?;
                challenge.apply(exercise, check.tempo_bpm);
            }
        }
        Ok(())
    }
}

impl Challenge {
    fn apply(self, exercise: &mut Exercise, tempo_bpm: Option<u16>) {
        if !exercise.skill_ids.contains(&self.skill_id) {
            exercise.skill_ids.push(self.skill_id.clone());
        }
        if !exercise.challenges.contains(&self.reference) {
            exercise.challenges.push(self.reference.clone());
        }
        exercise.instructions = self.instruction.clone();
        exercise.practice_ceiling_seconds = Some(self.practice_ceiling_seconds);
        exercise.recording = true;
        exercise.repetitions = 1;
        if let Criteria::Midi {
            tempo_bpm,
            subdivision,
            moments,
            limits,
        } = &self.criteria
        {
            let start = if let ScaleMotion::Contrary {
                left_start,
                right_start,
            } = self.motion
            {
                Some(if left_start == right_start {
                    format!("Start together on {}.", note_name(left_start))
                } else {
                    format!(
                        "Start on {} (left) and {} (right).",
                        note_name(left_start),
                        note_name(right_start)
                    )
                })
            } else {
                None
            };
            let text = if self.purpose == Purpose::Guided || self.category == Category::Rhythm {
                let pattern = target_text(moments, *subdivision);
                match start {
                    Some(start) => format!("{start} {pattern}"),
                    None => pattern,
                }
            } else if let Some(start) = start {
                start
            } else {
                let starts = &moments[0].pitches;
                if self.category == Category::Chords {
                    format!("Use {} as the lowest note.", note_name(starts[0]))
                } else {
                    let names = starts.iter().copied().map(note_name).collect::<Vec<_>>();
                    format!("Begin on {}.", names.join(" and "))
                }
            };
            exercise.content = Some(Content::Text { text });
            exercise.tempo = Some(*tempo_bpm);
            exercise.meter = Some("4/4".into());
            let subdivision = u16::from(*subdivision);
            exercise.assessment = Some(Assessment {
                bars: moments
                    .last()
                    .map(|moment| moment.step / (4 * subdivision) + 1),
                events: moments
                    .iter()
                    .map(|moment| ExpectedEvent {
                        bar: moment.step / (4 * subdivision) + 1,
                        beat: 1.0
                            + f64::from(moment.step % (4 * subdivision)) / f64::from(subdivision),
                        pitches: moment.pitches.clone(),
                        duration_beats: None,
                        hand: None,
                        chord: None,
                        pitch_match: None,
                        alternative_voicings: vec![],
                        pitch_classes: vec![],
                        voicing: None,
                        optional: false,
                    })
                    .collect(),
                tempo_tolerance_percent: Some(limits.tempo_tolerance_percent),
                onset_tolerance_ms: None,
                improvisation: None,
                acceptable_variations: vec![],
            });
        }
        exercise.check_in = Some(CheckIn {
            reference: self.reference.clone(),
            purpose: self.purpose,
            tempo_bpm,
            snapshot: Some(self),
        });
    }

    pub fn lesson(self, skill: &Skill, tempo_bpm: Option<u16>) -> Lesson {
        let mut exercise = Exercise {
            id: Some("check-in".into()),
            title: skill.title.clone(),
            instructions: String::new(),
            content: None,
            recording: true,
            tempo: None,
            meter: None,
            repetitions: 1,
            assessment: None,
            skill_ids: vec![],
            challenges: vec![],
            check_in: None,
            practice_ceiling_seconds: None,
        };
        self.apply(&mut exercise, tempo_bpm);
        Lesson {
            schema_version: 1,
            id: Some("competency-check-in".into()),
            title: check_in_title(&exercise),
            instructions: String::new(),
            exercises: vec![exercise],
        }
    }
}

fn check_in_title(exercise: &Exercise) -> String {
    exercise
        .check_in
        .as_ref()
        .map_or("Check-in", |check| check.purpose.label())
        .to_string()
}

fn target_text(moments: &[Moment], subdivision: u8) -> String {
    let pitches = |moment: &Moment| {
        moment
            .pitches
            .iter()
            .copied()
            .map(note_name)
            .collect::<Vec<_>>()
            .join(" + ")
    };
    let regular = moments
        .windows(2)
        .all(|pair| pair[1].step - pair[0].step == 1);
    let notes = moments
        .iter()
        .map(|moment| {
            if regular {
                pitches(moment)
            } else {
                format!("{}: {}", moment.step + 1, pitches(moment))
            }
        })
        .collect::<Vec<_>>()
        .join(" · ");
    format!(
        "{} {notes}",
        if regular {
            match subdivision {
                1 => "One onset per beat.",
                2 => "Two onsets per beat.",
                _ => "Play the listed sequence at the specified subdivision.",
            }
        } else {
            "Numbered subdivision slots from the first onset."
        }
    )
}

fn note_name(pitch: u8) -> String {
    format!(
        "{}{}",
        KEYS[usize::from(pitch % 12)],
        i16::from(pitch) / 12 - 1
    )
}

fn contrary_skill(family: &Family, start: ContraryOffset) -> Skill {
    let left = usize::from(start.left_start % 12);
    let right = usize::from(start.right_start % 12);
    let keys = if left == right {
        KEYS[left].into()
    } else {
        format!("{} / {}", KEYS[left], KEYS[right])
    };
    let tonic = if left == right {
        KEY_IDS[left].to_string()
    } else {
        format!("{}-{}", KEY_IDS[left], KEY_IDS[right])
    };
    let span = if start.octaves == 0 {
        "fifth".into()
    } else {
        format!("{}oct", start.octaves)
    };
    Skill {
        id: format!("{}-{tonic}-contrary-{span}", family.id),
        family_id: family.id.clone(),
        title: format!(
            "{keys} {} · contrary motion · {}",
            family.title,
            scale_span_label(start.octaves).to_lowercase()
        ),
        category: Category::Scales,
        key: Some(left as u8),
        hands: Some(Hands::Both),
        octaves: Some(start.octaves),
        inversion: None,
        motion: ScaleMotion::Contrary {
            left_start: start.left_start,
            right_start: start.right_start,
        },
    }
}

/// Generates the outward and inward pitch pairs in playing order. The shared
/// starting key is one physical attack even though the two parts meet there.
fn contrary_moments(
    left_start: u8,
    right_start: u8,
    span: u8,
    ascending: &[u8],
    descending: &[u8],
) -> Vec<Moment> {
    let descending = if descending.is_empty() {
        ascending
    } else {
        descending
    };
    let offsets = |degrees: &[u8], down: bool| {
        let steps = if down {
            std::iter::once(0)
                .chain(degrees.iter().rev().map(|degree| 12 - degree))
                .take(degrees.len())
                .collect::<Vec<_>>()
        } else {
            degrees.to_vec()
        };
        let octaves = span.max(1);
        let size = if span == 0 { 5 } else { usize::MAX };
        (0..octaves)
            .flat_map(|octave| steps.iter().map(move |offset| octave * 12 + offset))
            .chain([octaves * 12])
            .take(size)
            .collect::<Vec<_>>()
    };
    let left_out = offsets(descending, true);
    let right_out = offsets(ascending, false);
    let left_back = offsets(ascending, true);
    let right_back = offsets(descending, false);
    left_out
        .into_iter()
        .zip(right_out)
        .chain(
            left_back
                .into_iter()
                .rev()
                .zip(right_back.into_iter().rev())
                .skip(1),
        )
        .enumerate()
        .map(|(index, (left, right))| {
            let left = left_start - left;
            let right = right_start + right;
            Moment {
                step: index as u16,
                pitches: if left == right {
                    vec![left]
                } else {
                    vec![left, right]
                },
            }
        })
        .collect()
}

fn moments(skill: &Skill, template: &Template) -> (u8, Vec<Moment>) {
    let octaves = skill.octaves.unwrap_or(1);
    if let (
        Template::Scale {
            ascending,
            descending,
            ..
        },
        ScaleMotion::Contrary {
            left_start,
            right_start,
        },
    ) = (template, skill.motion)
    {
        return (
            2,
            contrary_moments(left_start, right_start, octaves, ascending, descending),
        );
    }
    let stepwise = |first: &[u8], down: &[u8]| {
        let up: Vec<_> = (0..octaves)
            .flat_map(|octave| first.iter().map(move |interval| interval + octave * 12))
            .chain([octaves * 12])
            .collect();
        let descending = (0..octaves).rev().flat_map(|octave| {
            down.iter()
                .rev()
                .map(move |interval| interval + octave * 12)
        });
        up.into_iter().chain(descending).collect::<Vec<_>>()
    };
    let root = skill.key.unwrap_or(0);
    let lower = if octaves >= 4 { 36 } else { 48 };
    let pitches = |offset| match skill.hands.unwrap_or(Hands::Right) {
        Hands::Left => vec![lower + root + offset],
        Hands::Right => vec![lower + 12 + root + offset],
        Hands::Both => vec![lower + root + offset, lower + 12 + root + offset],
    };
    let inverted = |notes: &[u8]| {
        let inversion = usize::from(skill.inversion.unwrap_or(0));
        notes[inversion..]
            .iter()
            .copied()
            .chain(notes[..inversion].iter().map(|interval| interval + 12))
            .collect::<Vec<_>>()
    };
    let sequential = |notes: Vec<u8>| {
        notes
            .into_iter()
            .enumerate()
            .map(|(index, offset)| Moment {
                step: index as u16,
                pitches: pitches(offset),
            })
            .collect()
    };
    match template {
        Template::Scale {
            ascending,
            descending,
            ..
        } => (
            2,
            sequential(stepwise(
                ascending,
                if descending.is_empty() {
                    ascending
                } else {
                    descending
                },
            )),
        ),
        Template::Arpeggio { intervals, .. } => {
            let inversion = inverted(intervals);
            let shift = inversion[0];
            let relative: Vec<_> = inversion.iter().map(|interval| interval - shift).collect();
            (
                2,
                sequential(
                    stepwise(&relative, &relative)
                        .into_iter()
                        .map(|interval| interval + shift)
                        .collect(),
                ),
            )
        }
        Template::Chord { intervals } => {
            let pitches: Vec<_> = inverted(intervals).into_iter().flat_map(pitches).collect();
            (
                1,
                (0..4)
                    .map(|step| Moment {
                        step,
                        pitches: pitches.clone(),
                    })
                    .collect(),
            )
        }
        Template::Rhythm { steps, subdivision } => (
            *subdivision,
            steps
                .iter()
                .map(|step| Moment {
                    step: *step,
                    pitches: vec![60],
                })
                .collect(),
        ),
        Template::Instructor => unreachable!("instructor challenges have no MIDI target"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_catalog_is_unique_and_generates_valid_check_ins_for_every_variant() {
        let curriculum = Curriculum::builtin();
        let skills = curriculum.skills();
        let mut ids = BTreeSet::new();
        for skill in &skills {
            assert!(ids.insert(&skill.id), "duplicate {}", skill.id);
            let challenge = curriculum
                .challenge(skill, Purpose::Independent, None)
                .unwrap();
            let lesson = challenge.clone().lesson(skill, None);
            lesson
                .validate()
                .unwrap_or_else(|error| panic!("{}: {error}", skill.id));
            assert_eq!(
                lesson.exercises[0]
                    .check_in
                    .as_ref()
                    .unwrap()
                    .snapshot
                    .as_ref(),
                Some(&challenge)
            );
        }
        let first = &skills[0];
        let challenge = curriculum
            .challenge(first, Purpose::Independent, None)
            .unwrap();
        let mut restored: Lesson = serde_json::from_slice(
            &serde_json::to_vec(&challenge.clone().lesson(first, None)).unwrap(),
        )
        .unwrap();
        restored.exercises[0].tempo = Some(222);
        curriculum.prepare_lesson(&mut restored).unwrap();
        assert_eq!(restored, challenge.lesson(first, None));
        for family in curriculum.families.iter().filter(|family| {
            matches!(
                family.template,
                Template::Scale { .. } | Template::Chord { .. } | Template::Arpeggio { .. }
            )
        }) {
            let keys: BTreeSet<_> = skills
                .iter()
                .filter(|skill| skill.family_id == family.id)
                .filter_map(|skill| skill.key)
                .collect();
            assert_eq!(keys, (0..12).collect(), "{}", family.id);
        }
    }

    #[test]
    fn contrary_motion_scores_the_fifth_turn_and_shared_return() {
        let curriculum = Curriculum::builtin();
        let skills = curriculum.skills();
        let target = |id: &str| {
            let skill = skills.iter().find(|skill| skill.id == id).unwrap();
            let challenge = curriculum
                .challenge(skill, Purpose::Independent, None)
                .unwrap();
            assert!(!challenge.motion.is_similar());
            let Criteria::Midi { moments, .. } = challenge.criteria else {
                panic!()
            };
            moments
                .into_iter()
                .map(|moment| moment.pitches)
                .collect::<Vec<_>>()
        };
        let fifth = target("scale-major-c-contrary-fifth");
        assert_eq!(
            fifth,
            vec![
                vec![60],
                vec![59, 62],
                vec![57, 64],
                vec![55, 65],
                vec![53, 67],
                vec![55, 65],
                vec![57, 64],
                vec![59, 62],
                vec![60],
            ]
        );
        let octave = target("scale-major-c-contrary-1oct");
        assert_eq!(octave.len(), 15);
        assert_eq!(octave[7], vec![48, 72]);
        let two_octaves = target("scale-major-c-contrary-2oct");
        assert_eq!(two_octaves.len(), 29);
        assert_eq!(two_octaves[14], vec![36, 84]);
        let offset = target("scale-chromatic-fs-bb-contrary-2oct");
        assert_eq!(offset.len(), 49);
        assert_eq!(offset[0], vec![54, 58]);
        assert_eq!(offset[24], vec![30, 82]);
        assert_eq!(offset[48], vec![54, 58]);
    }

    #[test]
    fn contrary_melodic_minor_uses_each_hands_direction() {
        let curriculum = Curriculum::builtin();
        let skills = curriculum.skills();
        let skill = skills
            .iter()
            .find(|skill| skill.id == "scale-melodic-minor-c-contrary-1oct")
            .unwrap();
        let challenge = curriculum
            .challenge(skill, Purpose::Independent, None)
            .unwrap();
        let Criteria::Midi { moments, .. } = challenge.criteria else {
            panic!()
        };
        assert_eq!(moments[1].pitches, vec![58, 62]);
        assert_eq!(moments[6].pitches, vec![50, 71]);
        assert_eq!(moments[7].pitches, vec![48, 72]);
        assert_eq!(moments[8].pitches, vec![50, 70]);
        assert_eq!(moments[13].pitches, vec![59, 62]);
    }

    #[test]
    fn melodic_minor_changes_on_descent_and_inverted_arpeggio_returns_to_its_bass() {
        let curriculum = Curriculum::builtin();
        let skills = curriculum.skills();
        let pitches = |id: &str| {
            let skill = skills.iter().find(|skill| skill.id == id).unwrap();
            let Criteria::Midi { moments, .. } = curriculum
                .challenge(skill, Purpose::Independent, None)
                .unwrap()
                .criteria
            else {
                panic!()
            };
            moments
                .into_iter()
                .map(|moment| moment.pitches[0])
                .collect::<Vec<_>>()
        };
        assert_eq!(
            pitches("scale-melodic-minor-c-right-1oct"),
            vec![60, 62, 63, 65, 67, 69, 71, 72, 70, 68, 67, 65, 63, 62, 60]
        );
        assert_eq!(
            pitches("arp-major-c-right-1oct-inv1"),
            vec![64, 67, 72, 76, 72, 67, 64]
        );
    }
}
