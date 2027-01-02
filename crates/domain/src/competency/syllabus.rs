//! Published scale requirements, kept distinct from Pianissimo's progression rules.
use serde::{Deserialize, Serialize};

use super::{
    CompetencyProfile, Criteria, Origin, Outcome, Purpose, RecordingRef, ScaleMotion, Skill,
};
use crate::Hands;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Board {
    pub id: String,
    pub label: String,
    pub edition: String,
    pub source: String,
    pub errata: Option<String>,
    pub pace: Pace,
    pub levels: Vec<Level>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pace {
    Guide,
    MinimumGuide,
}

impl Pace {
    pub fn label(self) -> &'static str {
        match self {
            Self::Guide => "Tempo guide",
            Self::MinimumGuide => "Minimum tempo guide",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Level {
    pub id: String,
    pub label: String,
    pub page: u8,
    pub bpm: u16,
    pub notes_per_beat: u8,
    pub beat: Beat,
    pub groups: Vec<Group>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Beat {
    Quarter,
    Half,
}

impl Beat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Quarter => "quarter note",
            Self::Half => "half note",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Group {
    pub id: String,
    pub keys: Vec<String>,
    /// Each listed form is an alternative. Separate groups require both forms.
    pub forms: Vec<String>,
    pub hands: HandRule,
    /// 0 is tonic to dominant, rather than a full octave.
    pub span: u8,
    pub pattern: Pattern,
    pub articulation: Articulation,
    pub bpm: Option<u16>,
    pub alternative_bpm: Option<u16>,
    pub notes_per_beat: Option<u8>,
    /// Pitch classes for left and right starts in a contrary-motion offset row.
    pub starting_keys: Option<[String; 2]>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HandRule {
    Separate,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pattern {
    Similar,
    Contrary,
    ContraryOffset,
    Pentascale,
    Formula,
    ThirdsApart,
    SixthsApart,
    DoubleThirds,
    DoubleSixths,
    Octaves,
    ChromaticOctaves,
}

impl Pattern {
    pub fn label(self) -> &'static str {
        match self {
            Self::Similar => "Similar motion",
            Self::Contrary => "Contrary motion from a shared starting key",
            Self::ContraryOffset => "Contrary motion from different starting keys",
            Self::Pentascale => "Five-finger pattern with a closing blocked triad",
            Self::Formula => "Formula pattern",
            Self::ThirdsApart => "Hands a third apart",
            Self::SixthsApart => "Hands a sixth apart",
            Self::DoubleThirds => "Double thirds",
            Self::DoubleSixths => "Double sixths",
            Self::Octaves => "Octave scale",
            Self::ChromaticOctaves => "Chromatic octaves",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Articulation {
    Legato,
    Staccato,
    Either,
    OctaveChoice,
}

impl Articulation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Legato => "Legato",
            Self::Staccato => "Staccato",
            Self::Either => "Legato or staccato, examiner selects",
            Self::OctaveChoice => "Blocked staccato or broken legato",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Checklist {
    pub board: String,
    pub edition: String,
    pub level: String,
    pub source: String,
    pub errata: Option<String>,
    pub pace: Pace,
    pub rows: Vec<Requirement>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Requirement {
    pub id: String,
    pub key: String,
    pub forms: Vec<String>,
    pub hands: Hands,
    pub span: u8,
    pub pattern: Pattern,
    pub articulation: Articulation,
    pub bpm: u16,
    pub alternative_bpm: Option<u16>,
    pub notes_per_beat: u8,
    pub beat: Beat,
    pub skill_ids: Vec<String>,
    pub evidence: Option<Match>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Match {
    pub evidence_id: String,
    pub recording: RecordingRef,
    pub performed_at: i64,
    pub purpose: Purpose,
    /// In the published subdivision and beat unit, from the actual attacks.
    pub equivalent_bpm: f64,
    pub pace_reached: bool,
    pub pedal_used: Option<bool>,
    pub matched_attacks: usize,
    pub timing_passed_on_take: bool,
}

pub fn boards() -> Vec<Board> {
    serde_json::from_str(include_str!("../../../../curriculum/scale-syllabuses.json"))
        .expect("valid built-in scale syllabuses")
}

pub fn form_label(form: &str) -> &str {
    match form {
        "major" => "Major",
        "natural-minor" => "Natural minor",
        "harmonic-minor" => "Harmonic minor",
        "melodic-minor" => "Melodic minor",
        "chromatic" => "Chromatic",
        "whole-tone" => "Whole-tone",
        other => other,
    }
}

impl Board {
    pub fn checklist(
        &self,
        level: &Level,
        skills: &[Skill],
        profile: &CompetencyProfile,
    ) -> Checklist {
        let mut rows = Vec::new();
        for group in &level.groups {
            let hands: &[Hands] = match group.hands {
                HandRule::Separate => &[Hands::Left, Hands::Right],
                HandRule::Both => &[Hands::Both],
            };
            for key in &group.keys {
                for &hand in hands {
                    let bpm = group.bpm.unwrap_or(level.bpm);
                    let notes_per_beat = group.notes_per_beat.unwrap_or(level.notes_per_beat);
                    let skill_ids: Vec<_> = skills
                        .iter()
                        .filter(|skill| group.matches_skill(key, hand, skill))
                        .map(|skill| skill.id.clone())
                        .collect();
                    let evidence = skill_ids
                        .iter()
                        .filter_map(|id| profile.competencies.get(id))
                        .flat_map(|entry| &entry.evidence)
                        .filter_map(|item| {
                            let Origin::Midi { metrics } = &item.origin else {
                                return None;
                            };
                            let Criteria::Midi { subdivision, .. } = item.challenge.criteria else {
                                return None;
                            };
                            if item.outcome == Outcome::Insufficient
                                || metrics.expected_attacks == 0
                                || metrics.played_attacks != metrics.expected_attacks
                                || metrics.matching_attacks != metrics.expected_attacks
                            {
                                return None;
                            }
                            let equivalent_bpm = metrics.demonstrated_bpm? * f64::from(subdivision)
                                / f64::from(notes_per_beat);
                            // Both the displayed tempo and the comparison use tenths of a BPM.
                            let equivalent_bpm = (equivalent_bpm * 10.0).round() / 10.0;
                            Some(Match {
                                evidence_id: item.id.clone(),
                                recording: item.recording.clone()?,
                                performed_at: item.performed_at,
                                purpose: item.challenge.purpose,
                                equivalent_bpm,
                                pace_reached: equivalent_bpm >= f64::from(bpm),
                                pedal_used: metrics.pedal_used,
                                matched_attacks: metrics.matching_attacks,
                                timing_passed_on_take: item.outcome == Outcome::Passed,
                            })
                        })
                        .max_by(|left, right| {
                            let eligible = |item: &Match| {
                                item.pace_reached
                                    && !(self.id == "abrsm" && item.pedal_used == Some(true))
                            };
                            eligible(left)
                                .cmp(&eligible(right))
                                .then_with(|| left.equivalent_bpm.total_cmp(&right.equivalent_bpm))
                                .then_with(|| left.performed_at.cmp(&right.performed_at))
                        });
                    let hand_id = match hand {
                        Hands::Left => "left",
                        Hands::Right => "right",
                        Hands::Both => "both",
                    };
                    rows.push(Requirement {
                        id: format!("{}-{key}-{hand_id}", group.id),
                        key: key.clone(),
                        forms: group.forms.clone(),
                        hands: hand,
                        span: group.span,
                        pattern: group.pattern,
                        articulation: group.articulation,
                        bpm,
                        alternative_bpm: group.alternative_bpm,
                        notes_per_beat,
                        beat: level.beat,
                        skill_ids,
                        evidence,
                    });
                }
            }
        }
        Checklist {
            board: self.label.clone(),
            edition: self.edition.clone(),
            level: level.label.clone(),
            source: format!("{}#page={}", self.source, level.page),
            errata: self.errata.clone(),
            pace: self.pace,
            rows,
        }
    }
}

impl Group {
    fn matches_skill(&self, key: &str, hand: Hands, skill: &Skill) -> bool {
        if skill.hands != Some(hand)
            || skill.octaves != Some(self.span)
            || !self
                .forms
                .iter()
                .any(|form| skill.family_id.strip_prefix("scale-") == Some(form))
        {
            return false;
        }
        match (self.pattern, skill.motion) {
            (Pattern::Similar, ScaleMotion::Similar) => {
                skill.key.is_some() && skill.key == pitch_class(key)
            }
            (
                Pattern::Contrary,
                ScaleMotion::Contrary {
                    left_start,
                    right_start,
                },
            ) => left_start == right_start && Some(left_start % 12) == pitch_class(key),
            (
                Pattern::ContraryOffset,
                ScaleMotion::Contrary {
                    left_start,
                    right_start,
                },
            ) => self.starting_keys.as_ref().is_some_and(|[left, right]| {
                Some(left_start % 12) == pitch_class(left)
                    && Some(right_start % 12) == pitch_class(right)
                    && right_start.checked_sub(left_start)
                        == Some((right_start % 12 + 12 - left_start % 12) % 12)
            }),
            _ => false,
        }
    }
}

fn pitch_class(key: &str) -> Option<u8> {
    match key {
        "C" => Some(0),
        "C♯" | "D♭" => Some(1),
        "D" => Some(2),
        "D♯" | "E♭" => Some(3),
        "E" => Some(4),
        "F" => Some(5),
        "F♯" | "G♭" => Some(6),
        "G" => Some(7),
        "G♯" | "A♭" => Some(8),
        "A" => Some(9),
        "A♯" | "B♭" => Some(10),
        "B" => Some(11),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::competency::{Curriculum, Evidence, MidiEvidence};
    use std::collections::{BTreeMap, BTreeSet};

    fn profile(skill_id: &str, bpm: f64) -> (Vec<Skill>, CompetencyProfile) {
        let curriculum = Curriculum::builtin();
        let skills = curriculum.skills();
        let skill = skills.iter().find(|skill| skill.id == skill_id).unwrap();
        let challenge = curriculum
            .challenge(skill, Purpose::Independent, None)
            .unwrap();
        let Criteria::Midi { moments, .. } = &challenge.criteria else {
            panic!()
        };
        let count = moments.len();
        let take = Evidence {
            id: "take".into(),
            performed_at: 10,
            challenge,
            outcome: Outcome::BelowCriteria,
            recording: Some(RecordingRef::new("session", "scale", "take")),
            origin: Origin::Midi {
                metrics: MidiEvidence {
                    analysis_version: 2,
                    expected_attacks: count,
                    played_attacks: count,
                    matching_attacks: count,
                    demonstrated_bpm: Some(bpm),
                    max_interval_error_percent: Some(25.0),
                    failures: vec!["timing".into()],
                    metronome: "off".into(),
                    metronome_bpm: None,
                    assessment_range_us: None,
                    pedal_used: Some(false),
                },
            },
        };
        let profile = curriculum.profile(&skills, vec![take], &[], BTreeMap::new(), 20);
        (skills, profile)
    }

    #[test]
    fn shares_one_take_without_equating_board_pace_or_hand_requirements() {
        let (skills, profile) = profile("scale-major-g-left-2oct", 65.0);
        let boards = boards();
        let mut matched = Vec::new();
        for board in &boards {
            let level = board.levels.iter().find(|level| level.id == "1").unwrap();
            let checklist = board.checklist(level, &skills, &profile);
            assert!(!checklist
                .rows
                .iter()
                .find(|row| row.key == "G"
                    && row.hands == Hands::Right
                    && row.pattern == Pattern::Similar)
                .unwrap()
                .evidence
                .is_some());
            let record = checklist
                .rows
                .iter()
                .find_map(|row| row.evidence.as_ref())
                .unwrap();
            assert_eq!(record.evidence_id, "take");
            assert_eq!(record.equivalent_bpm, 65.0);
            assert!(!record.timing_passed_on_take);
            matched.push(record.pace_reached);
        }
        assert_eq!(matched, [true, false]);
    }

    #[test]
    fn compares_rates_in_the_syllabus_beat_unit_and_keeps_patterns_distinct() {
        let (skills, profile) = profile("scale-major-e-left-2oct", 120.0);
        let board = &boards()[0];
        let grade3 = board.levels.iter().find(|level| level.id == "3").unwrap();
        assert!(!board
            .checklist(grade3, &skills, &profile)
            .rows
            .iter()
            .any(|row| row.evidence.is_some()));

        let (skills, profile) = self::profile("scale-major-e-both-2oct", 124.0);
        let grade5 = board.levels.iter().find(|level| level.id == "5").unwrap();
        let view = board.checklist(grade5, &skills, &profile);
        let row = view.rows.iter().find(|row| row.evidence.is_some()).unwrap();
        assert_eq!(row.evidence.as_ref().unwrap().equivalent_bpm, 62.0);
        assert!(row.evidence.as_ref().unwrap().pace_reached);
        assert!(view
            .rows
            .iter()
            .filter(|row| !matches!(
                row.pattern,
                Pattern::Similar | Pattern::Contrary | Pattern::ContraryOffset
            ))
            .all(|row| row.skill_ids.is_empty()));
    }

    #[test]
    fn routes_contrary_motion_takes_to_the_exact_syllabus_span() {
        let expected = [("abrsm", "initial", 0), ("abrsm", "1", 1), ("rcm", "1", 2)];
        for (skill_id, matching_level) in [
            ("scale-major-c-contrary-fifth", 0),
            ("scale-major-c-contrary-1oct", 1),
            ("scale-major-c-contrary-2oct", 2),
        ] {
            let (skills, profile) = profile(skill_id, 72.0);
            let boards = boards();
            for (index, (id, level, span)) in expected.into_iter().enumerate() {
                let board = boards.iter().find(|board| board.id == id).unwrap();
                let level = board.levels.iter().find(|entry| entry.id == level).unwrap();
                let view = board.checklist(level, &skills, &profile);
                let row = view
                    .rows
                    .iter()
                    .find(|row| row.pattern == Pattern::Contrary && row.key == "C")
                    .unwrap();
                assert_eq!(row.span, span);
                assert_eq!(row.evidence.is_some(), matching_level == index);
                assert!(view
                    .rows
                    .iter()
                    .filter(|row| row.pattern == Pattern::Similar)
                    .all(|row| row.evidence.is_none()));
            }
        }
        let (skills, profile) = profile("scale-chromatic-fs-bb-contrary-2oct", 120.0);
        let board = &boards()[0];
        for (id, should_match) in [("5", true), ("7", false)] {
            let level = board.levels.iter().find(|level| level.id == id).unwrap();
            let view = board.checklist(level, &skills, &profile);
            let row = view
                .rows
                .iter()
                .find(|row| row.pattern == Pattern::ContraryOffset)
                .unwrap();
            assert_eq!(row.evidence.is_some(), should_match);
        }
    }

    #[test]
    fn covers_published_level_ranges_and_retains_unscored_patterns() {
        let curriculum = Curriculum::builtin();
        let skills = curriculum.skills();
        let profile = curriculum.profile(&skills, vec![], &[], BTreeMap::new(), 0);
        let boards = boards();
        assert_eq!(boards[0].levels.len(), 9);
        assert_eq!(boards[1].levels.len(), 12);
        for board in &boards {
            for level in &board.levels {
                let view = board.checklist(level, &skills, &profile);
                assert!(!view.rows.is_empty());
                assert_eq!(
                    view.rows
                        .iter()
                        .map(|row| &row.id)
                        .collect::<BTreeSet<_>>()
                        .len(),
                    view.rows.len()
                );
                assert!(view
                    .rows
                    .iter()
                    .filter(|row| matches!(
                        row.pattern,
                        Pattern::Similar | Pattern::Contrary | Pattern::ContraryOffset
                    ))
                    .all(|row| row.skill_ids.len() == row.forms.len()));
            }
        }
        assert!(boards[0]
            .checklist(boards[0].levels.last().unwrap(), &skills, &profile)
            .rows
            .iter()
            .any(|row| row.pattern == Pattern::DoubleSixths && row.skill_ids.is_empty()));
        assert!(boards[1]
            .checklist(&boards[1].levels[0], &skills, &profile)
            .rows
            .iter()
            .all(|row| row.pattern == Pattern::Pentascale && row.skill_ids.is_empty()));
    }
}
