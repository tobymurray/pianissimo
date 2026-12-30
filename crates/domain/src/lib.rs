//! Versioned contracts shared by the recorder, HTTP service, and browser.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

mod capture;
pub use capture::{date_directory, CaptureCommand, ExerciseCapture, ExerciseLink, RecordingId};

pub const API: &str = "/api/v1";
pub const LESSON_LIMIT: usize = 512 * 1024;
pub const METERS: [&str; 13] = [
    "2/2", "3/2", "2/4", "3/4", "4/4", "5/4", "6/4", "7/4", "3/8", "6/8", "8/8", "9/8", "12/8",
];
pub const TEMPO_MIN: u16 = 10;
pub const TEMPO_MAX: u16 = 500;
pub const MAX_REPETITIONS: u16 = 99;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metronome {
    pub bpm: u16,
    pub tempo_unit: String,
    pub beat: String,
    pub volume: u8,
    pub running: bool,
    pub accented: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum Piano {
    Offline,
    Disconnected,
    Connecting,
    Unsupported { reason: String },
    Unavailable { reason: String },
    Ready { metronome: Metronome },
}

impl Piano {
    pub fn metronome(&self) -> Option<&Metronome> {
        match self {
            Self::Ready { metronome } => Some(metronome),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recorder {
    pub piano: Piano,
    pub recording: bool,
    pub recordings_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exercise_capture: Option<ExerciseCapture>,
}

impl Default for Recorder {
    fn default() -> Self {
        Self {
            piano: Piano::Offline,
            recording: false,
            recordings_revision: 0,
            exercise_capture: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "command", deny_unknown_fields)]
pub enum MetronomeCommand {
    Running { running: bool },
    Tempo { bpm: u16 },
    AdjustTempo { delta: i16 },
    Meter { meter: String },
    Volume { volume: u8 },
    Target { bpm: u16, meter: String },
}

impl MetronomeCommand {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Tempo { bpm } => validate_tempo(*bpm),
            Self::AdjustTempo { delta } if !(-490..=490).contains(delta) => {
                Err("Tempo adjustment must be between −490 and +490.".into())
            }
            Self::Meter { meter } => validate_meter(meter),
            Self::Volume { volume } if !(1..=10).contains(volume) => {
                Err("Volume must be 1–10.".into())
            }
            Self::Target { bpm, meter } => {
                validate_tempo(*bpm)?;
                validate_meter(meter)
            }
            _ => Ok(()),
        }
    }
}

fn validate_tempo(bpm: u16) -> Result<(), String> {
    if (TEMPO_MIN..=TEMPO_MAX).contains(&bpm) {
        Ok(())
    } else {
        Err(format!("Tempo must be {TEMPO_MIN}–{TEMPO_MAX} BPM."))
    }
}

fn valid_meter(meter: &str) -> bool {
    meter.split_once('/').is_some_and(|(beats, unit)| {
        beats
            .parse::<u8>()
            .is_ok_and(|beats| (1..=32).contains(&beats))
            && matches!(unit, "1" | "2" | "4" | "8" | "16" | "32")
    })
}

fn validate_meter(meter: &str) -> Result<(), String> {
    if METERS.contains(&meter) {
        Ok(())
    } else {
        Err(format!(
            "The FP-10 supports these meters: {}.",
            METERS.join(", ")
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lesson {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub instructions: String,
    pub exercises: Vec<Exercise>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exercise {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recording: bool,
    pub title: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Content>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter: Option<String>,
    #[serde(default = "one")]
    pub repetitions: u16,
}

fn one() -> u16 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Content {
    Text {
        text: String,
    },
    Chords {
        symbols: Vec<String>,
    },
    Scale {
        key: String,
        mode: String,
        octaves: u8,
        hands: Hands,
    },
    MusicXml {
        xml: String,
        #[serde(default)]
        description: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hands {
    Left,
    Right,
    Both,
}

fn check_text(text: &str, max: usize, required: bool) -> Result<(), String> {
    if (required && text.trim().is_empty()) || text.len() > max {
        return Err(format!("Expected text of at most {max} bytes."));
    }
    if text
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err("Text contains a control character.".into());
    }
    Ok(())
}

impl Lesson {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err("Unsupported lesson schema version. Use schema_version 1.".into());
        }
        if let Some(id) = &self.id {
            capture::validate_slug(id)?;
        }
        check_text(&self.title, 160, true).map_err(|e| format!("Lesson title: {e}"))?;
        check_text(&self.instructions, 4000, false)?;
        if !(1..=64).contains(&self.exercises.len()) {
            return Err("A lesson must contain 1–64 exercises.".into());
        }
        let mut notation_bytes = 0;
        let mut exercise_ids = HashSet::new();
        for (index, exercise) in self.exercises.iter().enumerate() {
            exercise
                .validate()
                .map_err(|error| format!("Exercise {}: {error}", index + 1))?;
            if !exercise_ids.insert(exercise.recording_id(index)) {
                return Err(format!("Exercise {} has a duplicate ID.", index + 1));
            }
            if let Some(Content::MusicXml { xml, .. }) = &exercise.content {
                notation_bytes += xml.len();
            }
        }
        if notation_bytes > 384 * 1024 {
            return Err("Total MusicXML must be at most 384 KiB.".into());
        }
        Ok(())
    }
}

impl Exercise {
    fn recording_id(&self, index: usize) -> String {
        self.id.clone().unwrap_or_else(|| {
            format!(
                "e{}-{}",
                index + 1,
                capture::slugify(&self.title, "exercise")
            )
        })
    }

    fn validate(&self) -> Result<(), String> {
        if let Some(id) = &self.id {
            capture::validate_slug(id)?;
        }
        check_text(&self.title, 160, true)?;
        check_text(&self.instructions, 4000, false)?;
        if let Some(bpm) = self.tempo {
            validate_tempo(bpm)?;
        }
        if self
            .meter
            .as_deref()
            .is_some_and(|meter| !valid_meter(meter))
        {
            return Err("Meter must be a time signature such as 4/4 or 6/8.".into());
        }
        validate_repetitions(self.repetitions)?;
        match &self.content {
            None => Ok(()),
            Some(Content::Text { text }) => check_text(text, 8000, true),
            Some(Content::Chords { symbols }) => {
                if !(1..=64).contains(&symbols.len()) {
                    return Err("Supply 1–64 chord symbols.".into());
                }
                symbols
                    .iter()
                    .try_for_each(|symbol| check_text(symbol, 40, true))
            }
            Some(Content::Scale {
                key, mode, octaves, ..
            }) => {
                check_text(key, 16, true)?;
                check_text(mode, 40, true)?;
                if !(1..=4).contains(octaves) {
                    return Err("Scale octave count must be 1–4.".into());
                }
                Ok(())
            }
            Some(Content::MusicXml { xml, description }) => {
                check_text(description, 4000, false)?;
                validate_music_xml(xml)
            }
        }
    }
}

fn validate_music_xml(xml: &str) -> Result<(), String> {
    check_text(xml, 192 * 1024, true)?;
    let document = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 30_000,
            ..Default::default()
        },
    )
    .map_err(|error| format!("Invalid MusicXML: {error}"))?;
    let root = document.root_element();
    if !root.has_tag_name("score-partwise")
        || !root.children().any(|node| node.has_tag_name("part-list"))
        || !root.children().any(|node| node.has_tag_name("part"))
    {
        return Err(
            "MusicXML must be a score-partwise document with a part list and at least one part."
                .into(),
        );
    }
    if root.descendants().any(|node| {
        node.is_pi()
            || matches!(node.tag_name().name(), "image" | "link" | "bookmark")
            || node
                .attributes()
                .any(|attr| matches!(attr.name(), "href" | "src"))
    }) || document.root().children().any(|node| node.is_pi())
    {
        return Err(
            "MusicXML must be self-contained and may not reference external resources.".into(),
        );
    }
    Ok(())
}

pub fn validate_repetitions(count: u16) -> Result<(), String> {
    if (1..=MAX_REPETITIONS).contains(&count) {
        Ok(())
    } else {
        Err(format!("Repetitions must be 1–{MAX_REPETITIONS}."))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonSelection {
    pub lesson: Option<Lesson>,
    pub exercise_index: usize,
}

impl LessonSelection {
    pub fn current_exercise(&self) -> Option<&Exercise> {
        self.lesson.as_ref()?.exercises.get(self.exercise_index)
    }
    pub fn exercise_recording(&self) -> Option<ExerciseLink> {
        let lesson = self.lesson.as_ref()?;
        let exercise = self
            .current_exercise()
            .filter(|exercise| exercise.recording)?;
        Some(ExerciseLink {
            lesson_id: lesson
                .id
                .clone()
                .unwrap_or_else(|| capture::slugify(&lesson.title, "lesson")),
            exercise_id: exercise.recording_id(self.exercise_index),
            lesson_title: lesson.title.clone(),
            exercise_title: exercise.title.clone(),
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PracticePhase {
    #[default]
    Ready,
    Active,
    Paused,
    BetweenRepetitions,
    Complete,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PracticeState {
    pub phase: PracticePhase,
    pub session_ms: u64,
    pub active_ms: u64,
    pub session_running: bool,
    pub session_finished: bool,
    pub repetitions_target: u16,
    pub repetitions_completed: u16,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PracticeAction {
    Start,
    Pause,
    Resume,
    Complete,
    FinishSession,
    Repetitions { count: u16 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "event", content = "data")]
pub enum Event {
    Heartbeat,
    Snapshot(Snapshot),
    Piano(Piano),
    Metronome(Metronome),
    Recording(RecordingUpdate),
    LessonChanged {
        selection: LessonSelection,
        practice: PracticeState,
    },
    Practice(PracticeState),
    OperationFailed {
        operation: String,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventFrame {
    pub revision: u64,
    #[serde(flatten)]
    pub event: Event,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub recorder: Recorder,
    pub selection: LessonSelection,
    pub practice: PracticeState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingUpdate {
    pub active: bool,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exercise_capture: Option<ExerciseCapture>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recording {
    pub id: String,
    pub recorded_at: String,
    pub duration_ms: Option<u64>,
    pub metronome_at_start: Option<Metronome>,
    pub metronome_changes: Option<usize>,
    pub has_metadata: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exercise: Option<ExerciseLink>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ApiError {
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_example_and_rejects_bad_versions_and_exercises() {
        let mut lesson: Lesson =
            serde_json::from_str(include_str!("../../../lessons/example.json")).unwrap();
        lesson.validate().unwrap();
        lesson.schema_version = 2;
        assert!(lesson.validate().is_err());
        lesson.schema_version = 1;
        lesson.exercises[0].repetitions = 0;
        assert!(lesson.validate().is_err());
        assert!(!valid_meter("4/5"));
        assert!(valid_meter("11/8"));
        assert!(validate_meter("11/8").is_err());
    }

    #[test]
    fn rejects_external_or_malformed_musicxml() {
        for xml in [
            "<score-partwise><part-list/><part>",
            "<!DOCTYPE score-partwise SYSTEM 'https://example.org/music.dtd'><score-partwise><part-list/><part/></score-partwise>",
            "<score-partwise><part-list/><part><image source='https://example.org/img'/></part></score-partwise>",
            "<?xml-stylesheet href='https://example.org/style'?><score-partwise><part-list/><part/></score-partwise>",
        ] {
            assert!(validate_music_xml(xml).is_err(), "{xml}");
        }
    }
}
