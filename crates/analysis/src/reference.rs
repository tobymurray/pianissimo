//! Conservative onset comparisons against the unsupplied hand.
use std::collections::{BTreeSet, HashMap};

use pianissimo_domain::{reference, Content, Hands, TakeMetadata};
use serde::Serialize;

use crate::performance::Performance;

const ONSET_MARGIN_US: u64 = 100_000;
const MAX_MISSED_DETAILS: usize = 48;

#[derive(Debug, Serialize)]
pub struct WindowReport {
    /// Index in the take metadata's reference windows.
    pub window: usize,
    #[serde(flatten)]
    pub result: ResultKind,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResultKind {
    Compared {
        student_hand: reference::Hand,
        expected: usize,
        matched: usize,
        missing: usize,
        missed_onsets: Vec<MissedOnset>,
        extra: usize,
        onset_margin_us: u64,
        mean_absolute_onset_error_ms: Option<f64>,
    },
    Unavailable {
        reason: String,
    },
}

#[derive(Debug, Serialize)]
pub struct MissedOnset {
    pub pitch: u8,
    pub expected_take_us: u64,
    pub printed_measure_index: usize,
    pub occurrence_index: usize,
}

pub fn measure(metadata: &TakeMetadata, student: &Performance) -> Vec<WindowReport> {
    let source = metadata
        .exercise
        .as_ref()
        .and_then(|exercise| match &exercise.content {
            Some(Content::MusicXml { xml, .. }) => Some((exercise.id.as_deref(), xml.as_str())),
            _ => None,
        });
    let mut scores = HashMap::new();
    let mut passages = HashMap::new();
    metadata
        .reference
        .iter()
        .enumerate()
        .map(|(window, span)| {
            let result = (|| {
                if span.count_in {
                    return Err("Count-in.".into());
                }
                if span.options.hands == Hands::Both {
                    return Err("Listening with both reference hands.".into());
                }
                if span.interpretation_version != reference::INTERPRETATION_VERSION {
                    return Err("Unsupported reference interpretation version.".into());
                }
                let xml = match span.source_index {
                    Some(index) => metadata
                        .reference_sources
                        .get(index)
                        .filter(|source| source.exercise_id == span.exercise_id)
                        .map(|source| source.xml.as_str()),
                    None => source
                        .filter(|(id, _)| *id == Some(span.exercise_id.as_str()))
                        .map(|(_, xml)| xml),
                }
                .ok_or("This take does not include the source score for the playback window.")?;
                span.options.validate()?;
                let bpm = span.options.fallback_bpm;
                let performance = scores
                    .entry((span.source_index, bpm))
                    .or_insert_with(|| reference::interpret(xml, bpm));
                let range = (
                    span.source_index,
                    span.options.first,
                    span.options.last,
                    bpm,
                );
                let passage = passages
                    .entry(range)
                    .or_insert_with(|| {
                        performance
                            .as_ref()
                            .map_err(Clone::clone)?
                            .passage(range.1, range.2)
                    })
                    .as_ref()
                    .map_err(Clone::clone)?;
                Ok(compare(span, passage, student))
            })()
            .unwrap_or_else(|reason| ResultKind::Unavailable { reason });
            WindowReport { window, result }
        })
        .collect()
}

fn compare(
    span: &reference::Window,
    passage: &reference::Passage,
    student: &Performance,
) -> ResultKind {
    let first = student
        .notes
        .partition_point(|note| note.onset_us < span.start_us as f64);
    let after = student
        .notes
        .partition_point(|note| note.onset_us < span.end_us as f64);
    let mut available: [BTreeSet<(u64, usize)>; 128] = std::array::from_fn(|_| BTreeSet::new());
    for (index, note) in student.notes[first..after].iter().enumerate() {
        available[note.pitch as usize].insert((note.onset_us.round() as u64, index));
    }
    let mut expected = 0;
    let mut matched = 0;
    let mut absolute_error = 0;
    let mut missed_onsets = Vec::new();
    for note in &passage.notes {
        if note.hand.enabled(span.options.hands) || note.start_us < span.reference_from_us {
            continue;
        }
        let at = span.start_us
            + (note.start_us - span.reference_from_us) * 100
                / u64::from(span.options.speed_percent);
        if at >= span.end_us {
            continue;
        }
        expected += 1;
        let candidates = &mut available[note.pitch as usize];
        let before = candidates.range(..=(at, usize::MAX)).next_back();
        let after = candidates.range((at, 0)..).next();
        if let Some(candidate) = before
            .into_iter()
            .chain(after)
            .min_by_key(|(time, _)| time.abs_diff(at))
            .copied()
        {
            let error = candidate.0.abs_diff(at);
            if error <= ONSET_MARGIN_US {
                candidates.remove(&candidate);
                matched += 1;
                absolute_error += error;
                continue;
            }
        }
        if missed_onsets.len() < MAX_MISSED_DETAILS {
            let occurrence_index = passage
                .order
                .partition_point(|measure| measure.end_us <= note.start_us)
                .min(passage.order.len() - 1);
            missed_onsets.push(MissedOnset {
                pitch: note.pitch,
                expected_take_us: at,
                printed_measure_index: passage.order[occurrence_index].source,
                occurrence_index,
            });
        }
    }
    ResultKind::Compared {
        student_hand: if span.options.hands == Hands::Left {
            reference::Hand::Right
        } else {
            reference::Hand::Left
        },
        expected,
        matched,
        missing: expected - matched,
        missed_onsets,
        extra: after - first - matched,
        onset_margin_us: ONSET_MARGIN_US,
        mean_absolute_onset_error_ms: (matched > 0)
            .then(|| absolute_error as f64 / matched as f64 / 1000.0),
    }
}
