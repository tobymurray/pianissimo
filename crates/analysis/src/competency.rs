use pianissimo_domain::{
    competency::{Criteria, Evidence, MidiEvidence, Origin, Outcome, RecordingRef},
    TakeMetadata,
};

use crate::performance::Performance;

pub const ANALYSIS_VERSION: u32 = 2;

/// Evaluate the whole take as one prescribed check-in. A fragment, restart or
/// alternate reading can be useful practice evidence, but cannot pass this check.
pub fn score_take(metadata: &TakeMetadata, midi: &[u8], performed_at: i64) -> Option<Evidence> {
    let exercise = metadata.exercise.as_ref()?;
    let check = exercise.check_in.as_ref()?;
    let challenge = check.snapshot.as_ref()?.clone();
    let Criteria::Midi {
        tempo_bpm,
        subdivision,
        moments,
        limits,
    } = &challenge.criteria
    else {
        return None;
    };
    let recording = RecordingRef::new(
        metadata.session_id.as_deref()?,
        exercise.id.as_deref()?,
        &metadata.take_id,
    );
    let mut metrics = MidiEvidence {
        analysis_version: ANALYSIS_VERSION,
        expected_attacks: moments.len(),
        played_attacks: 0,
        matching_attacks: 0,
        demonstrated_bpm: None,
        max_interval_error_percent: None,
        failures: vec![],
        metronome: metronome_condition(metadata).into(),
        metronome_bpm: metadata
            .metronome_at_start
            .as_ref()
            .filter(|reading| reading.state.running)
            .filter(|_| metadata.metronome_changes.is_empty())
            .map(|reading| reading.state.bpm),
        assessment_range_us: None,
        pedal_used: None,
    };
    let target_matches = exercise.assessment.as_ref().is_some_and(|assessment| {
        assessment.events.len() == moments.len()
            && assessment
                .events
                .iter()
                .zip(moments)
                .all(|(event, moment)| {
                    let beat = f64::from(moment.step) / f64::from(*subdivision);
                    f64::from(event.bar.saturating_sub(1)) * 4.0 + event.beat - 1.0 == beat
                        && event.pitches == moment.pitches
                        && !event.optional
                })
    });
    let compatible = challenge.reference == check.reference
        && challenge.purpose == check.purpose
        && exercise.tempo == Some(*tempo_bpm)
        && exercise.meter.as_deref() == Some("4/4")
        && *subdivision > 0
        && *tempo_bpm > 0
        && moments.len() >= 2
        && moments.windows(2).all(|p| p[0].step < p[1].step)
        && target_matches;
    let outcome = if !metadata.reference.is_empty() {
        metrics.failures.push("reference_playback".into());
        Outcome::Insufficient
    } else if !compatible {
        metrics.failures.push("effective_target_mismatch".into());
        Outcome::Insufficient
    } else if let Ok(performance) = Performance::read(midi, metadata) {
        metrics.pedal_used = Some(performance.pedal_used);
        let step_us = 60_000_000.0 / (f64::from(*tempo_bpm) * f64::from(*subdivision));
        let chord_window = if moments.iter().any(|moment| moment.pitches.len() > 1) {
            (f64::from(limits.chord_spread_ms) * 1_000.0).min(step_us / 3.0)
        } else {
            -1.0
        };
        let mut played: Vec<(f64, Vec<u8>)> = vec![];
        for note in &performance.notes {
            match played.last_mut() {
                Some((first, pitches)) if note.onset_us - *first <= chord_window => {
                    pitches.push(note.pitch)
                }
                _ => played.push((note.onset_us, vec![note.pitch])),
            }
        }
        metrics.played_attacks = played.len();
        metrics.assessment_range_us =
            performance
                .notes
                .first()
                .zip(performance.notes.last())
                .map(|(first, last)| {
                    [
                        first.onset_us as u64,
                        last.release_us.max(last.onset_us) as u64,
                    ]
                });
        metrics.matching_attacks = played
            .iter_mut()
            .zip(moments)
            .filter(|((_, pitches), moment)| {
                let mut expected = moment.pitches.clone();
                expected.sort_unstable();
                let mut actual = pitches.to_vec();
                actual.sort_unstable();
                actual == expected
            })
            .count();
        if played.is_empty() {
            metrics.failures.push("no_attacks".into());
            Outcome::Insufficient
        } else {
            if played.len() != moments.len() {
                metrics.failures.push("attack_count".into());
            }
            if metrics.matching_attacks != moments.len() {
                metrics.failures.push("pitches_or_voicing".into());
            }
            if played.len() == moments.len() {
                let mut step_lengths = Vec::new();
                for (actual, target) in played.windows(2).zip(moments.windows(2)) {
                    step_lengths.push(
                        (actual[1].0 - actual[0].0) / f64::from(target[1].step - target[0].step),
                    );
                }
                step_lengths.sort_by(f64::total_cmp);
                let middle = step_lengths.len() / 2;
                let median =
                    (step_lengths[middle] + step_lengths[(step_lengths.len() - 1) / 2]) / 2.0;
                if median > 0.0 {
                    let bpm = 60_000_000.0 / (median * f64::from(*subdivision));
                    metrics.demonstrated_bpm = Some(bpm);
                    if (bpm / f64::from(*tempo_bpm) - 1.0).abs() * 100.0
                        > f64::from(limits.tempo_tolerance_percent)
                    {
                        metrics.failures.push("tempo".into());
                    }
                } else {
                    metrics.failures.push("tempo".into());
                }
                let error = step_lengths
                    .iter()
                    .map(|step| (step / step_us - 1.0).abs() * 100.0)
                    .fold(0.0, f64::max);
                metrics.max_interval_error_percent = Some(error);
                if error > f64::from(limits.interval_tolerance_percent) {
                    metrics.failures.push("timing".into());
                }
            }
            if metrics.failures.is_empty() {
                Outcome::Passed
            } else {
                Outcome::BelowCriteria
            }
        }
    } else {
        metrics.failures.push("unreadable_midi".into());
        Outcome::Insufficient
    };
    Some(Evidence {
        id: format!("midi:{}:{}", recording.session_id, recording.take_id),
        performed_at,
        challenge,
        outcome,
        recording: Some(recording),
        origin: Origin::Midi { metrics },
    })
}

fn metronome_condition(metadata: &TakeMetadata) -> &'static str {
    if !metadata.metronome_changes.is_empty() {
        return "changed";
    }
    metadata
        .metronome_at_start
        .as_ref()
        .map_or(
            "unknown",
            |reading| {
                if reading.state.running {
                    "on"
                } else {
                    "off"
                }
            },
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use midly::{
        Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind,
    };
    use pianissimo_domain::competency::{Curriculum, Purpose};
    use serde_json::json;

    fn fixture(
        id: &str,
    ) -> (
        TakeMetadata,
        Vec<pianissimo_domain::competency::Moment>,
        u32,
    ) {
        let curriculum = Curriculum::builtin();
        let skill = curriculum
            .skills()
            .into_iter()
            .find(|skill| skill.id == id)
            .unwrap();
        let challenge = curriculum
            .challenge(&skill, Purpose::Independent, None)
            .unwrap();
        let Criteria::Midi {
            moments,
            tempo_bpm,
            subdivision,
            ..
        } = challenge.criteria.clone()
        else {
            panic!()
        };
        let lesson = challenge.lesson(&skill, None);
        let metadata = serde_json::from_value(json!({
            "schema_version": 3, "session_id": "2026-12-30_15-00-00", "take_id": "take-1",
            "take_number": 1, "lesson_id": lesson.id, "lesson_title": lesson.title,
            "exercise": lesson.exercises[0], "recording_started_at":"2026-12-30T15:00:00Z",
            "recording_stopped_at":"2026-12-30T15:02:00Z", "elapsed_us":120000000,
            "student_comments":null,"completed_repetitions":null,"progress_at_start":null,"progress_at_stop":null,
            "timing":{"midi_events":"measured","metronome_changes":"estimated","metronome_beats":"unavailable"},
            "midi_zero_offset_us":200,"midi_tick_us":50,"pedals_at_start":{},
            "released_by_recorder":{"notes":[],"pedals":[]},"metronome_at_start":null,
            "metronome_changes":[],"metronome_beats_us":null
        })).unwrap();
        (
            metadata,
            moments,
            1_200_000 / (u32::from(tempo_bpm) * u32::from(subdivision)),
        )
    }

    fn midi(moments: &[pianissimo_domain::competency::Moment], interval: u32) -> Vec<u8> {
        let mut smf = Smf::new(Header::new(
            Format::SingleTrack,
            Timing::Metrical(10_000.into()),
        ));
        let mut track = Vec::new();
        let mut previous = 0;
        for moment in moments {
            let at = u32::from(moment.step) * interval;
            for &pitch in &moment.pitches {
                track.push(TrackEvent {
                    delta: (at - previous).into(),
                    kind: TrackEventKind::Midi {
                        channel: 0.into(),
                        message: MidiMessage::NoteOn {
                            key: pitch.into(),
                            vel: 70.into(),
                        },
                    },
                });
                previous = at;
            }
        }
        track.push(TrackEvent {
            delta: 0.into(),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });
        smf.tracks.push(track);
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn passes_full_scale_chord_arpeggio_and_syncopation_at_target_tempo() {
        for id in [
            "scale-major-c-both-1oct",
            "scale-major-c-contrary-fifth",
            "scale-major-c-contrary-1oct",
            "scale-major-c-contrary-2oct",
            "scale-chromatic-fs-bb-contrary-2oct",
            "chord-dominant-7-eb-left-inv2",
            "arp-minor-7-fs-right-2oct-inv3",
            "rhythm-syncopation",
        ] {
            let (metadata, moments, interval) = fixture(id);
            let result = score_take(&metadata, &midi(&moments, interval), 1).unwrap();
            assert_eq!(result.outcome, Outcome::Passed, "{id}: {result:?}");
        }
    }

    #[test]
    fn similar_motion_does_not_pass_as_contrary_motion() {
        let (metadata, expected, interval) = fixture("scale-major-c-contrary-1oct");
        let (_, parallel, _) = fixture("scale-major-c-both-1oct");
        assert_eq!(
            score_take(&metadata, &midi(&parallel, interval), 1)
                .unwrap()
                .outcome,
            Outcome::BelowCriteria
        );
        let mut wrong_turn = expected;
        wrong_turn[7].pitches[1] -= 2;
        assert_eq!(
            score_take(&metadata, &midi(&wrong_turn, interval), 1)
                .unwrap()
                .outcome,
            Outcome::BelowCriteria
        );
    }

    #[test]
    fn wrong_notes_slow_fragments_and_restarts_cannot_pass() {
        let (mut metadata, moments, interval) = fixture("scale-major-c-right-1oct");
        let mut wrong = moments.clone();
        wrong[3].pitches[0] += 1;
        let mut restarted = moments.clone();
        restarted.extend(moments.iter().map(|moment| {
            let mut moment = moment.clone();
            moment.step += 16;
            moment
        }));
        for (notes, speed) in [
            (&wrong[..], interval),
            (&moments[..10], interval),
            (&restarted, interval),
            (&moments, interval * 2),
        ] {
            assert_eq!(
                score_take(&metadata, &midi(notes, speed), 1)
                    .unwrap()
                    .outcome,
                Outcome::BelowCriteria
            );
        }
        metadata.exercise.as_mut().unwrap().tempo = Some(100);
        assert_eq!(
            score_take(&metadata, &midi(&moments, interval), 1)
                .unwrap()
                .outcome,
            Outcome::Insufficient
        );
    }
}
