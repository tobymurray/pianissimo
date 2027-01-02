//! Reference performance and transport contracts shared by the daemon, web and analyzer.
mod musicxml;

use serde::{Deserialize, Serialize};

use crate::Hands;

pub use musicxml::interpret;

pub const INTERPRETATION_VERSION: u16 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hand {
    Left,
    Right,
}

impl Hand {
    pub fn enabled(self, hands: Hands) -> bool {
        matches!(
            (self, hands),
            (_, Hands::Both) | (Self::Left, Hands::Left) | (Self::Right, Hands::Right)
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrintedMeasure {
    pub index: usize,
    pub number: String,
}

#[derive(Clone, Debug)]
pub struct Occurrence {
    pub source: usize,
    pub start_us: u64,
    pub end_us: u64,
    pub beat_us: u64,
    pub beats: u8,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub hand: Hand,
    pub pitch: u8,
    pub velocity: u8,
    pub start_us: u64,
    pub end_us: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Pedal {
    pub hand: Hand,
    pub at_us: u64,
    pub down: bool,
}

#[derive(Clone, Debug)]
pub struct Performance {
    pub printed: Vec<PrintedMeasure>,
    pub order: Vec<Occurrence>,
    pub notes: Vec<Note>,
    pub pedals: Vec<Pedal>,
    pub numeric_tempo: Option<f64>,
    pub interpreted: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Passage {
    pub order: Vec<Occurrence>,
    pub notes: Vec<Note>,
    pub pedals: Vec<Pedal>,
    pub duration_us: u64,
}

impl Performance {
    /// Use the selected printed measures in unfolded order. If the performance
    /// leaves and later returns to the selection, join the retained runs.
    pub fn passage(&self, first: usize, last: usize) -> Result<Passage, String> {
        if first > last || last >= self.printed.len() {
            return Err("Choose a valid measure range.".into());
        }
        let mut passage = Passage {
            order: vec![],
            notes: vec![],
            pedals: vec![],
            duration_us: 0,
        };
        let mut order = self.order.iter().peekable();
        let mut notes = self.notes.iter().peekable();
        let mut held = Vec::<&Note>::new();
        let mut pedals = self.pedals.iter().peekable();
        let mut damper = [false; 2];
        while let Some(from) = order.next() {
            if !(first..=last).contains(&from.source) {
                continue;
            }
            let start = from.start_us;
            let base = passage.duration_us;
            let offset = |at: u64| base + at - start;
            let mut append = |measure: &Occurrence| {
                passage.order.push(Occurrence {
                    start_us: offset(measure.start_us),
                    end_us: offset(measure.end_us),
                    ..measure.clone()
                });
            };
            append(from);
            let mut end = from.end_us;
            while let Some(measure) = order
                .peek()
                .filter(|measure| (first..=last).contains(&measure.source))
            {
                end = measure.end_us;
                append(order.next().expect("peeked occurrence"));
            }
            held.retain(|note| note.end_us > start);
            while let Some(note) = notes.next_if(|note| note.start_us < end) {
                if note.end_us > start {
                    held.push(note);
                }
            }
            passage.notes.extend(held.iter().map(|&note| Note {
                start_us: offset(note.start_us.max(start)),
                end_us: offset(note.end_us.min(end)),
                ..note.clone()
            }));
            let pedal_index = |hand| if hand == Hand::Left { 0 } else { 1 };
            while let Some(pedal) = pedals.next_if(|pedal| pedal.at_us < start) {
                damper[pedal_index(pedal.hand)] = pedal.down;
            }
            for hand in [Hand::Left, Hand::Right] {
                if damper[pedal_index(hand)] {
                    passage.pedals.push(Pedal {
                        hand,
                        at_us: base,
                        down: true,
                    });
                }
            }
            while let Some(pedal) = pedals.next_if(|pedal| pedal.at_us < end) {
                damper[pedal_index(pedal.hand)] = pedal.down;
                passage.pedals.push(Pedal {
                    at_us: offset(pedal.at_us),
                    ..*pedal
                });
            }
            for hand in [Hand::Left, Hand::Right] {
                if damper[pedal_index(hand)] {
                    passage.pedals.push(Pedal {
                        hand,
                        at_us: offset(end),
                        down: false,
                    });
                }
            }
            passage.duration_us = offset(end);
        }
        if passage.order.is_empty() {
            return Err("The score never reaches this measure range.".into());
        }
        passage.pedals.sort_by_key(|event| event.at_us);
        Ok(passage)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScoreInfo {
    pub exercise_id: String,
    pub printed: Vec<PrintedMeasure>,
    pub numeric_tempo: Option<f64>,
    pub interpreted: Vec<String>,
    pub has_left: bool,
    pub has_right: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    /// Zero-based printed measure indices, inclusive.
    pub first: usize,
    pub last: usize,
    pub fallback_bpm: Option<u16>,
    pub speed_percent: u16,
    pub volume_percent: u8,
    pub hands: Hands,
    pub looping: bool,
    pub count_in: bool,
}

impl Options {
    pub fn validate(&self) -> Result<(), String> {
        if !(25..=200).contains(&self.speed_percent) || self.volume_percent > 100 {
            return Err("Choose 25–200% tempo and 0–100% volume.".into());
        }
        if let Some(bpm) = self.fallback_bpm {
            crate::validate_tempo(bpm)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Play {
        exercise_id: String,
        options: Options,
    },
    Pause,
    Resume,
    Stop,
    Seek {
        measure: usize,
    },
    Configure {
        exercise_id: String,
        speed_percent: u16,
        volume_percent: u8,
        hands: Hands,
        looping: bool,
        count_in: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum DaemonCommand {
    Play {
        exercise_id: String,
        xml: String,
        options: Options,
    },
    Pause,
    Resume,
    Stop,
    Seek {
        measure: usize,
    },
    Configure {
        exercise_id: String,
        speed_percent: u16,
        volume_percent: u8,
        hands: Hands,
        looping: bool,
        count_in: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Stopped,
    CountIn,
    Playing,
    Paused,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub phase: Phase,
    pub exercise_id: Option<String>,
    pub measure: Option<usize>,
    pub occurrence: Option<usize>,
    pub loop_number: u32,
    pub position_us: u64,
    pub duration_us: u64,
    pub options: Option<Options>,
    pub error: Option<String>,
}

impl State {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn active(&self) -> bool {
        matches!(self.phase, Phase::Playing | Phase::CountIn)
    }
}

/// A contiguous scheduled playback window on a take's monotonic clock, clipped
/// to that take. Reference position is in unscaled microseconds in the passage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub interpretation_version: u16,
    pub exercise_id: String,
    /// Otherwise use the MusicXML already embedded in the take's exercise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_index: Option<usize>,
    pub options: Options,
    pub loop_number: u32,
    pub start_us: u64,
    pub end_us: u64,
    pub reference_from_us: u64,
    pub count_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_in_started_us: Option<i64>,
}

/// Embedded only when the take's exercise snapshot does not contain the score.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub exercise_id: String,
    pub xml: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interprets_voices_ties_tempo_rolls_pedal_and_fermata() {
        let score = interpret(
            include_str!("../../../tests/fixtures/reference-performance.musicxml"),
            None,
        )
        .unwrap();
        assert_eq!(score.numeric_tempo, Some(120.0));
        assert_eq!(score.order[1].start_us, 1_000_000);
        assert_eq!(score.order[1].beat_us, 1_000_000);
        assert_eq!(score.order[1].beats, 3);
        assert_eq!(score.order[1].end_us, 4_500_000);
        let note = |pitch| score.notes.iter().find(|note| note.pitch == pitch).unwrap();
        assert_eq!(
            (note(50).hand, note(50).start_us, note(50).end_us),
            (Hand::Left, 0, 2_500_000)
        );
        assert_eq!(
            score.notes.iter().filter(|note| note.pitch == 50).count(),
            1
        );
        assert_eq!(note(57).end_us, 750_000);
        assert_eq!(note(66).start_us, 25_000);
        assert_eq!(note(67).start_us, 333_333);
        assert!(note(64).velocity > note(67).velocity);
        assert!(note(67).velocity > note(62).velocity);
        assert!(score
            .pedals
            .iter()
            .any(|pedal| !pedal.down && pedal.at_us == 2_500_000));
        assert!(score
            .pedals
            .iter()
            .any(|pedal| pedal.down && pedal.at_us == 2_501_000));
        let passage = score.passage(1, 1).unwrap();
        assert_eq!(passage.duration_us, 3_500_000);
        assert_eq!(
            passage
                .notes
                .iter()
                .find(|note| note.pitch == 50)
                .unwrap()
                .start_us,
            0
        );
        assert!(passage
            .pedals
            .iter()
            .any(|pedal| pedal.down && pedal.at_us == 0));
        assert!(passage
            .pedals
            .iter()
            .any(|pedal| !pedal.down && pedal.at_us == passage.duration_us));
    }

    #[test]
    fn unfolds_endings_and_named_segno_and_coda() {
        let score = interpret(
            include_str!("../../../tests/fixtures/reference-navigation.musicxml"),
            Some(120),
        )
        .unwrap();
        assert_eq!(score.numeric_tempo, None);
        let indices = |order: &[Occurrence]| {
            order
                .iter()
                .map(|measure| measure.source)
                .collect::<Vec<_>>()
        };
        assert_eq!(indices(&score.order), [0, 1, 0, 2, 3, 4, 5, 3, 4, 6]);
        assert_eq!(score.printed[1].number, "1a");
        assert_eq!(indices(&score.passage(3, 4).unwrap().order), [3, 4, 3, 4]);
    }

    #[test]
    fn follows_da_capo_and_stops_at_fine_only_after_the_return() {
        let document = r#"<score-partwise><part-list><score-part id="P"><part-name>Piano</part-name></score-part></part-list>
            <part id="P">
                <measure number="1"><note><rest/><duration>1</duration></note></measure>
                <measure number="2"><note><rest/><duration>1</duration></note><sound fine="yes"/></measure>
                <measure number="3"><note><rest/><duration>1</duration></note>
                    <direction><direction-type><words>D.C. al Fine</words></direction-type></direction></measure>
            </part>
        </score-partwise>"#;
        let score = interpret(document, Some(120)).unwrap();
        assert_eq!(
            score.order.iter().map(|m| m.source).collect::<Vec<_>>(),
            [0, 1, 2, 0, 1]
        );
        assert!(interpret(
            &document.replace(r#"fine="yes""#, r#"fine="yes" time-only="1""#),
            Some(120)
        )
        .is_err());
    }

    #[test]
    #[ignore = "requires the locally supplied score and optional lesson"]
    fn local_score() {
        let path = std::env::var_os("PIANISSIMO_TEST_MUSICXML").unwrap();
        let xml = std::fs::read_to_string(path).unwrap();
        let score = interpret(&xml, Some(128)).unwrap();
        assert_eq!(score.numeric_tempo, None);
        assert_eq!(score.printed.len(), 107);
        let expected: Vec<_> = (0..94).chain(38..56).chain(94..107).collect();
        assert_eq!(
            score
                .order
                .iter()
                .map(|measure| measure.source)
                .collect::<Vec<_>>(),
            expected
        );
        if let Some(path) = std::env::var_os("PIANISSIMO_TEST_MUSICXML_LESSON") {
            let lesson: crate::Lesson =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for exercise in lesson.exercises {
                if let Some(crate::Content::MusicXml { xml, .. }) = exercise.content {
                    interpret(&xml, exercise.tempo.or(Some(128))).unwrap();
                }
            }
        }
    }
}
