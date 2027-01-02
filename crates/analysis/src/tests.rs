//! Performances with known slips, measured as if they had been recorded.
use std::collections::BTreeMap;

use pianissimo_domain::{Hands, Lesson, TakeMetadata};
use serde_json::{json, Value};

use crate::{
    benchmark::{score as score_benchmark, BenchmarkResult, Measure, Measured, MEASURES},
    evaluation::{check, check_relevance, Dimension, Evaluation},
    measure,
    performance::{class_name, note_name, Note, Performance},
    profile::{Priority, Profile},
    report::{Break, DifferenceKind, ExerciseReport, Report, TakeReport},
    score::Score,
};

const C: [u8; 3] = [48, 52, 55];
const AM: [u8; 3] = [45, 48, 52];
const F: [u8; 3] = [48, 53, 57];
const G: [u8; 3] = [47, 50, 55];
const CHORDS: [[u8; 3]; 4] = [C, AM, F, G];

/// One chord per half bar, as in a steady accompaniment.
fn accompaniment() -> Value {
    let chords = [("C", C), ("Am", AM), ("F", F), ("G", G)];
    let events: Vec<_> = (0..8)
        .map(|half| {
            let (chord, pitches) = chords[half / 2];
            json!({"bar": half / 2 + 1, "beat": 1 + 2 * (half % 2), "duration_beats": 2,
                "hand": "left", "chord": chord, "pitches": pitches, "pitch_match": "pitch_classes"})
        })
        .collect();
    json!({"bars": 4, "onset_tolerance_ms": 80, "tempo_tolerance_percent": 5, "events": events})
}

fn metadata(assessment: Value, tempo: Option<u16>, meter: &str, elapsed_us: f64) -> TakeMetadata {
    let mut exercise = json!({"id": "exercise", "title": "Exercise", "meter": meter,
        "repetitions": 4, "assessment": assessment});
    if let Some(tempo) = tempo {
        exercise["tempo"] = json!(tempo);
    }
    serde_json::from_value(json!({
        "schema_version": 3, "take_id": "take", "session_id": "session", "take_number": 1,
        "lesson_id": "lesson", "lesson_title": "Lesson", "exercise": exercise,
        "recording_started_at": "2026-12-30T16:25:30.000000Z",
        "recording_stopped_at": "2026-12-30T16:25:33.250000Z", "elapsed_us": elapsed_us as u64,
        "timing": {"midi_events": "measured", "metronome_changes": "estimated",
            "metronome_beats": "unavailable"},
        "midi_zero_offset_us": 0, "midi_tick_us": 50, "pedals_at_start": {},
        "released_by_recorder": {"notes": [], "pedals": []}, "metronome_changes": []
    }))
    .unwrap()
}

/// Notes in milliseconds.
#[derive(Default)]
struct Take {
    notes: Vec<Note>,
    damper: Vec<(f64, f64)>,
}

impl Take {
    fn play(&mut self, at: f64, length: f64, pitches: &[u8]) {
        for pitch in pitches {
            self.notes.push(Note {
                onset_us: at * 1000.0,
                release_us: (at + length) * 1000.0,
                pitch: *pitch,
                velocity: 60,
                cut_short: false,
            });
        }
    }

    fn measure(mut self, assessment: Value, tempo: Option<u16>, meter: &str) -> TakeReport {
        self.notes.sort_by(|a, b| a.onset_us.total_cmp(&b.onset_us));
        let elapsed_us = self.notes.last().map_or(0.0, |note| note.release_us) + 1e6;
        let performance = Performance {
            notes: self.notes,
            damper: self.damper,
            elapsed_us,
            pedal_used: false,
        };
        measure::take(
            &metadata(assessment, tempo, meter, elapsed_us),
            &performance,
        )
    }
}

#[test]
fn an_exact_performance_measures_as_one_at_any_tempo() {
    for beat in [600.0, 1000.0, 1700.0] {
        let mut take = Take::default();
        for half in 0..32 {
            let at = 3000.0 + 2.0 * beat * f64::from(half);
            take.play(at, 2.0 * beat, &CHORDS[half as usize / 2 % 4]);
        }
        let report = take.measure(accompaniment(), Some(60), "4/4");
        let prescribed = report.prescribed.unwrap();
        assert_eq!(prescribed.agreement, 1.0);
        assert_eq!(prescribed.repetitions.len(), 4);
        assert_eq!(prescribed.moments_as_prescribed, 32);
        assert_eq!(prescribed.moments_expected, 32);
        assert!(prescribed.extra_notes.is_empty());
        let bpm = 60_000.0 / beat;
        assert!((prescribed.tempo.median_bpm.unwrap() - bpm).abs() < 0.1);
        assert_eq!(prescribed.tempo.change_percent, Some(0.0));
        assert_eq!(prescribed.pulse.grid_deviation_ms, Some(0));
        assert_eq!(prescribed.pulse.within_tolerance_percent, Some(100));
        assert_eq!(prescribed.median_held_percent, Some(100));
        assert_eq!(prescribed.median_gap_ms, Some(0));
        assert!(prescribed.pulse.breaks.is_empty());
    }
}

#[test]
fn a_hesitation_shows_at_the_change_that_causes_it() {
    // Every change to F comes 300 ms late, and the pulse goes on from there.
    let mut take = Take::default();
    let mut at = 0.0;
    for half in 0..32 {
        if half % 8 == 4 {
            at += 300.0;
        }
        take.play(at, 1900.0, &CHORDS[half / 2 % 4]);
        at += 2000.0;
    }
    let prescribed = take
        .measure(accompaniment(), Some(60), "4/4")
        .prescribed
        .unwrap();
    assert_eq!(prescribed.agreement, 1.0);
    for position in &prescribed.positions {
        let expected = if position.at == "3.1" { 300 } else { 0 };
        let error = position.median_arrival_error_ms.unwrap();
        assert!(
            (error - expected).abs() <= 1,
            "{} is {error} ms late",
            position.at
        );
    }
    assert_eq!(prescribed.positions[4].median_gap_before_ms, Some(400));
    assert!((prescribed.tempo.median_bpm.unwrap() - 60.0).abs() < 0.1);
}

#[test]
fn slips_are_counted_where_they_happen() {
    let mut take = Take::default();
    for half in 0..32_usize {
        let at = 2000.0 * half as f64;
        match half {
            // Second repetition: the second Am is missing.
            11 => {}
            // Third repetition: E minor in place of G.
            22 => take.play(at, 1900.0, &[47, 52, 55]),
            // Fourth repetition: C without its fifth, then a stray note.
            24 => {
                take.play(at, 1900.0, &C[..2]);
                take.play(at + 900.0, 200.0, &[42]);
            }
            _ => take.play(at, 1900.0, &CHORDS[half / 2 % 4]),
        }
    }
    let prescribed = take
        .measure(accompaniment(), Some(60), "4/4")
        .prescribed
        .unwrap();
    assert_eq!(prescribed.repetitions.len(), 4);
    assert_eq!(prescribed.moments_missed, 1);
    assert_eq!(prescribed.moments_with_other_notes, 2);
    assert_eq!(prescribed.moments_as_prescribed, 29);
    assert_eq!(prescribed.extra_notes.keys().collect::<Vec<_>>(), ["F♯2"]);
    let place = |at: &str| prescribed.positions.iter().find(|p| p.at == at).unwrap();
    assert_eq!(place("2.3").times_missed, 1);
    assert_eq!(place("4.1").missing_notes["D"], 1);
    assert_eq!(place("4.1").other_notes["E3"], 1);
    assert_eq!(place("1.1").missing_notes["G"], 1);
    // The missing chord left the pulse alone.
    assert_eq!(prescribed.pulse.grid_deviation_ms, Some(0));
    assert!(prescribed.pulse.breaks.is_empty());
}

#[test]
fn pauses_between_repetitions_leave_the_pulse_alone_and_a_stop_within_one_breaks_it() {
    let mut take = Take::default();
    let mut at = 0.0;
    for half in 0..24 {
        match half {
            8 => at += 4000.0,
            20 => at += 1500.0,
            _ => {}
        }
        take.play(at, 1900.0, &CHORDS[half / 2 % 4]);
        at += 2000.0;
    }
    let prescribed = take
        .measure(accompaniment(), Some(60), "4/4")
        .prescribed
        .unwrap();
    assert_eq!(prescribed.agreement, 1.0);
    assert_eq!(
        prescribed.pulse.breaks,
        [
            Break {
                repetition: 2,
                before: "1.1".into(),
                extra_beats: 4.0,
                between_repetitions: true
            },
            Break {
                repetition: 3,
                before: "3.1".into(),
                extra_beats: 1.5,
                between_repetitions: false
            },
        ]
    );
    assert_eq!(prescribed.pulse.grid_deviation_ms, Some(0));
    assert_eq!(prescribed.positions[0].worst_arrival_error_ms, Some(0));
    assert_eq!(prescribed.positions[4].worst_arrival_error_ms, Some(1500));
}

#[test]
fn a_rolled_chord_is_one_chord_and_its_first_note_sets_the_time() {
    let mut take = Take::default();
    for half in 0..16 {
        for (order, pitch) in CHORDS[half / 2 % 4].iter().enumerate() {
            take.play(
                2000.0 * half as f64 + 110.0 * order as f64,
                1700.0,
                &[*pitch],
            );
        }
    }
    let prescribed = take
        .measure(accompaniment(), Some(60), "4/4")
        .prescribed
        .unwrap();
    assert_eq!(prescribed.agreement, 1.0);
    assert_eq!(prescribed.moments_as_prescribed, 16);
    assert_eq!(prescribed.median_chord_spread_ms, Some(220));
    assert_eq!(prescribed.pulse.grid_deviation_ms, Some(0));
}

#[test]
fn speeding_up_is_a_tempo_change_and_not_a_series_of_errors() {
    let mut take = Take::default();
    let mut at = 0.0;
    for half in 0..64 {
        take.play(at, 1500.0, &CHORDS[half / 2 % 4]);
        at += 2000.0 * (1.0 - 0.002 * half as f64);
    }
    let prescribed = take
        .measure(accompaniment(), Some(60), "4/4")
        .prescribed
        .unwrap();
    assert_eq!(prescribed.agreement, 1.0);
    let change = prescribed.tempo.change_percent.unwrap();
    assert!((8.0..12.0).contains(&change), "{change}");
    assert!(prescribed.pulse.median_interval_error_ms.unwrap() <= 2);
}

#[test]
fn an_improvising_right_hand_is_described_and_not_marked_wrong() {
    let mut assessment = accompaniment();
    assessment["improvisation"] = json!({"hand": "right", "pitch_classes": [0, 2, 4, 7, 9]});
    let mut take = Take::default();
    let melody = [72, 74, 76, 79, 81, 79, 76];
    for half in 0..32_usize {
        let at = 2000.0 * half as f64;
        take.play(at, 1950.0, &CHORDS[half / 2 % 4]);
        // Rests in every fourth bar separate the phrases.
        if half % 8 < 6 {
            take.play(at + 1000.0, 450.0, &[melody[half % 7]]);
            take.play(at + 1500.0, 450.0, &[melody[(half + 3) % 7]]);
        }
    }
    take.play(2000.0 * 6.0 + 1000.0, 300.0, &[78]);
    let report = take.measure(assessment, Some(60), "4/4");
    let prescribed = report.prescribed.unwrap();
    assert_eq!(prescribed.agreement, 1.0);
    assert_eq!(prescribed.moments_as_prescribed, 32);
    assert!(prescribed.extra_notes.is_empty());
    assert!(prescribed.estimated_hand_split.is_some());
    let improvisation = report.improvisation.unwrap();
    assert_eq!(improvisation.notes, 49);
    assert_eq!(
        improvisation.outside_limits.keys().collect::<Vec<_>>(),
        ["F♯5"]
    );
    let placement = improvisation.placement.unwrap();
    assert_eq!(
        (placement.on_beat_percent, placement.halfway_percent),
        (51, 49)
    );
    assert_eq!(improvisation.phrases.unwrap().count, 4);
}

/// The left thumb and the melody are neighbours here, so pitch alone can't
/// tell the hands apart.
#[test]
fn chords_keep_their_top_notes_when_the_hands_are_close() {
    let chords = [[48, 52, 55], [45, 48, 52], [41, 45, 48], [43, 47, 50]];
    let mut assessment = accompaniment();
    assessment["improvisation"] = json!({"hand": "right", "pitch_classes": [0, 2, 4, 7, 9]});
    let mut take = Take::default();
    for half in 0..16_usize {
        let at = 1667.0 * half as f64;
        // The first F of the second repetition lacks its A.
        match half {
            12 => take.play(at, 1400.0, &[41, 48]),
            _ => take.play(at, 1400.0, &chords[half / 2 % 4]),
        }
        // Swung, and starting together with every fourth chord.
        if half % 4 == 0 {
            take.play(at, 400.0, &[60]);
        }
        take.play(at + 555.0, 200.0, &[60]);
        take.play(at + 833.0, 400.0, &[[64, 60, 62, 67][half % 4]]);
    }
    let report = take.measure(assessment, Some(72), "4/4");
    let prescribed = report.prescribed.unwrap();
    assert_eq!(prescribed.moments_as_prescribed, 15);
    assert_eq!(prescribed.moments_with_other_notes, 1);
    assert_eq!(prescribed.positions[4].missing_notes["A"], 1);
    assert_eq!(prescribed.estimated_hand_split.as_deref(), Some("G3"));
    let played = &prescribed.positions[4].played;
    assert_eq!((played["F2 A2 C3"], played["F2 C3"]), (1, 1));
    let improvisation = report.improvisation.unwrap();
    assert_eq!(improvisation.notes, 36);
    assert_eq!(improvisation.lowest.as_deref(), Some("C4"));
    let placement = improvisation.placement.unwrap();
    assert_eq!(
        (placement.on_beat_percent, placement.thirds_percent),
        (56, 44)
    );
}

#[test]
fn a_melody_note_does_not_stand_in_for_a_skipped_chord() {
    let mut assessment = accompaniment();
    assessment["improvisation"] = json!({"hand": "right"});
    let mut take = Take::default();
    let mut at = 0.0;
    for half in 0..16 {
        if half == 8 {
            // Pauses, and comes back in with the melody alone.
            at += 3000.0;
        } else {
            take.play(at, 1500.0, &CHORDS[half / 2 % 4]);
        }
        take.play(at, 400.0, &[60]);
        take.play(at + 1000.0, 400.0, &[64]);
        at += 2000.0;
    }
    let report = take.measure(assessment, Some(60), "4/4");
    let prescribed = report.prescribed.unwrap();
    assert_eq!(prescribed.moments_as_prescribed, 15);
    assert_eq!(prescribed.moments_with_other_notes, 0);
    assert_eq!(
        prescribed.moments_missed + prescribed.moments_not_reached,
        1
    );
    assert_eq!(report.improvisation.unwrap().notes, 32);
}

#[test]
fn free_improvisation_has_no_errors_to_report() {
    let mut take = Take::default();
    for note in 0..20_u8 {
        take.play(f64::from(note) * 370.0, 300.0, &[60 + note * 7 % 24]);
    }
    let report = take.measure(json!({"improvisation": {}}), None, "4/4");
    assert!(report.prescribed.is_none() && report.prescribed_unavailable.is_none());
    let improvisation = report.improvisation.unwrap();
    assert_eq!(improvisation.notes, 20);
    assert!(improvisation.outside_limits.is_empty());
    assert!(improvisation.placement.is_none());
    assert_eq!(report.playing.median_onset_interval_ms, Some(370));
    assert_eq!(report.playing.onset_interval_variation_percent, Some(0.0));
}

#[test]
fn compound_meters_count_tempo_in_dotted_quarters() {
    let events: Vec<_> = [1, 4]
        .iter()
        .map(|beat| json!({"bar": 1, "beat": beat, "pitches": [60]}))
        .collect();
    let mut take = Take::default();
    for beat in 0..12 {
        take.play(750.0 * f64::from(beat), 500.0, &[60]);
    }
    let report = take.measure(json!({"bars": 1, "events": events}), Some(80), "6/8");
    let tempo = report.prescribed.unwrap().tempo;
    assert_eq!(
        (tempo.median_bpm, tempo.difference_percent),
        (Some(80.0), Some(0.0))
    );
}

#[test]
fn the_pedal_blurs_a_change_only_when_it_stays_down() {
    let pedalled = |clean: bool| {
        let mut take = Take::default();
        for half in 0..16_usize {
            let at = 2000.0 * half as f64;
            take.play(at, 1500.0, &CHORDS[half / 2 % 4]);
            if clean {
                take.damper
                    .push(((at + 150.0) * 1000.0, (at + 2050.0) * 1000.0));
            }
        }
        if !clean {
            take.damper.push((0.0, 32e6));
        }
        let report = take.measure(accompaniment(), Some(60), "4/4");
        let gap = report.prescribed.unwrap().median_gap_ms;
        (
            report.pedal.chord_changes,
            report.pedal.held_through_chord_changes,
            gap,
        )
    };
    assert_eq!(pedalled(true), (Some(7), Some(0), Some(-50)));
    let (changes, blurred, _) = pedalled(false);
    assert_eq!((changes, blurred), (Some(7), Some(7)));
}

#[test]
fn a_false_start_and_an_unfinished_ending_are_partial_repetitions() {
    let mut take = Take::default();
    let mut at = 0.0;
    // Breaks off in the third bar, thinks, plays it whole twice, then stops early.
    for (from, to, pause) in [(0, 5, 2500.0), (0, 8, 0.0), (0, 8, 1200.0), (0, 3, 0.0)] {
        for half in from..to {
            take.play(at, 1800.0, &CHORDS[half / 2]);
            at += 2000.0;
        }
        at += pause;
    }
    let prescribed = take
        .measure(accompaniment(), Some(60), "4/4")
        .prescribed
        .unwrap();
    let played: Vec<_> = prescribed
        .repetitions
        .iter()
        .map(|r| r.moments_played)
        .collect();
    assert_eq!(played, [5, 8, 8, 3]);
    assert_eq!(prescribed.moments_missed, 0);
    assert_eq!(prescribed.moments_not_reached, 3);
    let pauses: Vec<_> = prescribed
        .pulse
        .breaks
        .iter()
        .map(|b| b.extra_beats)
        .collect();
    assert_eq!(pauses, [2.5, 1.2]);
    assert_eq!(prescribed.agreement, 1.0);
    assert_eq!(prescribed.tempo.median_bpm, Some(60.0));
    assert!(prescribed
        .pulse
        .breaks
        .iter()
        .all(|b| b.between_repetitions));
    assert_eq!(prescribed.pulse.within_tolerance_percent, Some(100));
}

#[test]
fn slow_drift_is_no_series_of_late_onsets() {
    let mut take = Take::default();
    let mut at = 0.0;
    for half in 0..160 {
        take.play(at, 1500.0, &CHORDS[half / 2 % 4]);
        // Breathes between 57 and 63 BPM.
        at += 2000.0 * (1.0 + 0.05 * (half as f64 / 12.0).sin());
    }
    let pulse = take
        .measure(accompaniment(), Some(60), "4/4")
        .prescribed
        .unwrap()
        .pulse;
    assert_eq!(pulse.within_tolerance_percent, Some(100));
    assert!(pulse.grid_deviation_ms.unwrap() > 200);
}

#[test]
fn hands_that_take_turns_are_one_pulse() {
    let mut events = Vec::new();
    for (bar, chord) in CHORDS.iter().enumerate() {
        let classes: Vec<_> = chord.iter().map(|pitch| pitch % 12).collect();
        for beat in [1, 3] {
            events.push(
                json!({"bar": bar + 1, "beat": beat, "duration_beats": 2, "hand": "left",
                "pitches": chord, "pitch_match": "pitch_classes"}),
            );
            events.push(json!({"bar": bar + 1, "beat": beat + 1, "hand": "right",
                "pitch_classes": classes, "voicing": {"max_notes": 1}}));
        }
    }
    let mut take = Take::default();
    for beat in 0..48_usize {
        let chord = CHORDS[beat / 4 % 4];
        let at = 1000.0 * beat as f64;
        match beat {
            // One right-hand note outside its chord, and one 150 ms late.
            13 => take.play(at, 700.0, &[77]),
            _ if beat % 2 == 0 => take.play(at, 1900.0, &chord),
            _ => take.play(
                at + if beat == 21 { 150.0 } else { 0.0 },
                700.0,
                &[chord[beat % 3] + 24],
            ),
        }
    }
    let assessment = json!({"bars": 4, "onset_tolerance_ms": 80, "events": events});
    let prescribed = take
        .measure(assessment, Some(60), "4/4")
        .prescribed
        .unwrap();
    assert_eq!(prescribed.repetitions.len(), 3);
    assert_eq!(prescribed.moments_as_prescribed, 47);
    assert_eq!(
        prescribed.moments_missed + prescribed.moments_with_other_notes,
        1
    );
    let late = prescribed.positions.iter().find(|p| p.at == "2.2").unwrap();
    assert!((late.worst_arrival_error_ms.unwrap() - 150).abs() <= 1);
}

#[test]
fn too_little_playing_yields_no_tempo() {
    let report = Take::default().measure(accompaniment(), Some(60), "4/4");
    assert!(report.prescribed.is_none() && report.prescribed_unavailable.is_some());
    assert_eq!(report.playing.notes, 0);

    let mut take = Take::default();
    take.play(500.0, 800.0, &C);
    let mut assessment = accompaniment();
    assessment["improvisation"] = json!({"hand": "right"});
    let report = take.measure(assessment, Some(60), "4/4");
    let prescribed = report.prescribed.unwrap();
    assert_eq!(prescribed.moments_as_prescribed, 1);
    assert_eq!(prescribed.tempo.median_bpm, None);
    assert_eq!(prescribed.tempo.difference_percent, None);
    assert_eq!(prescribed.pulse.within_tolerance_percent, None);
    assert_eq!(report.improvisation.unwrap().notes, 0);
}

#[test]
fn other_music_agrees_poorly() {
    let mut take = Take::default();
    let mut dice = Dice(7);
    let mut at = 0.0;
    for _ in 0..80 {
        take.play(at, 200.0, &[60 + (dice.roll() * 24.0) as u8]);
        at += 150.0 + 500.0 * dice.roll();
    }
    let prescribed = take
        .measure(accompaniment(), Some(60), "4/4")
        .prescribed
        .unwrap();
    assert!(prescribed.agreement < 0.6, "{}", prescribed.agreement);
}

#[test]
fn half_an_hour_of_playing_can_be_measured() {
    let mut take = Take::default();
    for half in 0..900 {
        take.play(2000.0 * half as f64, 1900.0, &CHORDS[half / 2 % 4]);
    }
    let prescribed = take
        .measure(accompaniment(), Some(60), "4/4")
        .prescribed
        .unwrap();
    assert_eq!(prescribed.moments_as_prescribed, 900);
}

/// Plays the targets of local lessons when their directory is supplied.
#[test]
fn the_supplied_lessons_agree_with_their_own_targets() {
    let Some(lessons) = std::env::var_os("PIANISSIMO_TEST_LESSONS") else {
        return;
    };
    let mut compared = 0;
    for file in std::fs::read_dir(lessons).unwrap() {
        let path = file.unwrap().path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let lesson: Lesson = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        lesson.validate().unwrap();
        for exercise in lesson.exercises {
            let Some(assessment) = exercise.assessment.filter(|a| !a.events.is_empty()) else {
                continue;
            };
            let meter = exercise.meter.unwrap();
            let score = Score::new(&assessment, &meter).unwrap();
            let mut take = Take::default();
            for index in 0..3 * score.moments.len() {
                for event in &score.moment(index).events {
                    let pitches = if event.pitches.is_empty() {
                        let voicing = event.voicing.clone().unwrap_or_default();
                        let mut classes = voicing.required_pitch_classes;
                        if classes.is_empty() {
                            classes.extend(event.pitch_classes.first());
                        }
                        let default = if event.hand == Some(Hands::Left) {
                            45
                        } else {
                            60
                        };
                        let lowest = voicing.lowest_pitch.unwrap_or(default);
                        let above = |class: &u8| lowest + (12 + class - lowest % 12) % 12;
                        classes.iter().map(above).collect()
                    } else {
                        event.pitches.clone()
                    };
                    let length = event.duration_beats.unwrap_or(0.5) * 600.0;
                    take.play(score.position(index) * 600.0, length, &pitches);
                }
            }
            let name = format!("{}: {}", path.display(), exercise.title);
            let report = take.measure(serde_json::to_value(assessment).unwrap(), Some(100), &meter);
            let prescribed = report.prescribed.expect(&name);
            assert_eq!(prescribed.moments_missed, 0, "{name}");
            assert_eq!(prescribed.moments_with_other_notes, 0, "{name}");
            assert_eq!(prescribed.repetitions.len(), 3, "{name}");
            compared += 1;
        }
    }
    assert!(compared > 0);
}

/// Small, repeatable random numbers from 0 to 1.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn around(&mut self, spread: f64) -> f64 {
        // The sum of uniform values is close enough to a normal distribution.
        ((0..6).map(|_| self.roll()).sum::<f64>() - 3.0) * spread * 2_f64.sqrt()
    }
}

/// What really happened in a simulated take, and what the report says about it.
struct Simulation {
    beat: f64,
    /// Place of the planted hesitation, and its length in milliseconds.
    late_at: usize,
    late: f64,
    missed: usize,
    wrong: usize,
    /// How often each note name was improvised.
    improvised: Option<BTreeMap<&'static str, usize>>,
    report: TakeReport,
}

/// Plays six repetitions like a learner: unevenly, with slips, pauses, and a
/// hesitation before the same chord each time.
fn simulate(seed: u64) -> Simulation {
    let mut dice = Dice(u64::wrapping_mul(seed, 0x9e37_79b9_7f4a_7c15));
    let mut assessment = accompaniment();
    let improvising = seed.is_multiple_of(2);
    if improvising {
        assessment["improvisation"] = json!({"hand": "right", "pitch_classes": [0, 2, 4, 7, 9]});
    }
    let beat = 750.0 + 700.0 * dice.roll();
    let late_at = [2, 4, 6][(dice.roll() * 3.0) as usize];
    let late = 120.0 + 200.0 * dice.roll();
    let mut take = Take::default();
    let (mut missed, mut wrong, mut at) = (0, 0, 2000.0);
    let mut improvised = BTreeMap::new();
    for half in 0..48_usize {
        if half % 8 == late_at {
            at += late;
        }
        if half % 8 == 0 && half > 0 && dice.roll() < 0.2 {
            at += beat * (1.0 + 4.0 * dice.roll());
        }
        let edge = half == 0 || half == 47;
        let slip = if edge { 1.0 } else { dice.roll() };
        let mut chord = CHORDS[half / 2 % 4];
        if slip < 0.04 {
            missed += 1;
        } else {
            if slip < 0.10 {
                wrong += 1;
                chord[1] += 1;
            }
            let onset = at + dice.around(18.0);
            for pitch in chord {
                take.play(onset + 12.0 * dice.roll(), 1.8 * beat, &[pitch]);
            }
        }
        for quarter in 0..if improvising { 4 } else { 0 } {
            if dice.roll() < 0.6 {
                let onset = at + beat * f64::from(quarter) / 2.0 + dice.around(25.0);
                // Every other improvisation stays close to the left hand.
                let reach = if seed.is_multiple_of(4) { 5.0 } else { 8.0 };
                let pitch = [60, 62, 64, 67, 69, 72, 74, 76][(dice.roll() * reach) as usize];
                take.play(onset, 0.45 * beat, &[pitch]);
                *improvised.entry(class_name(pitch)).or_default() += 1;
            }
        }
        at += 2.0 * beat;
    }
    Simulation {
        beat,
        late_at,
        late,
        missed,
        wrong,
        improvised: improvising.then_some(improvised),
        report: take.measure(assessment, Some(60), "4/4"),
    }
}

/// Four rounds of one held chord per bar in close inversions, with a melody that is
/// meant to start together with each. Also tells for how many of the chords it did,
/// nearly did, came in later, and stayed out.
fn land_together(seed: u64) -> ([usize; 4], TakeReport) {
    const INVERSIONS: [[u8; 3]; 4] = [[48, 52, 55], [48, 52, 57], [48, 53, 57], [50, 55, 59]];
    let mut dice = Dice(u64::wrapping_mul(seed, 0x9e37_79b9_7f4a_7c15));
    let events: Vec<_> = [("C", C), ("Am", AM), ("F", F), ("G", G)]
        .into_iter()
        .enumerate()
        .map(|(bar, (chord, pitches))| {
            json!({"bar": bar + 1, "beat": 1, "duration_beats": 4, "hand": "left",
                "chord": chord, "pitches": pitches, "pitch_match": "pitch_classes"})
        })
        .collect();
    let assessment = json!({"bars": 4, "events": events,
        "improvisation": {"hand": "right", "pitch_classes": [0, 2, 4, 7, 9]}});
    let beat = 780.0 + 120.0 * dice.roll();
    // From a player who nearly always lands to one who rarely tries.
    let (tries, looseness) = (0.2 + 0.8 * dice.roll(), 15.0 + 60.0 * dice.roll());
    // Doubles a note of each chord, or chooses freely from a low or a higher range.
    let choice = seed % 3;
    let mut take = Take::default();
    let mut outcomes = [3; 16];
    for bar in 0..16_usize {
        let at = 2000.0 + 4.0 * beat * bar as f64 + dice.around(25.0);
        let chord = INVERSIONS[bar % 4].map(|pitch| (at + 30.0 * dice.roll(), pitch));
        for (onset, pitch) in chord {
            take.play(onset, 3.7 * beat, &[pitch]);
        }
        let first = chord.iter().map(|(onset, _)| *onset);
        let first = first.fold(f64::INFINITY, f64::min);
        let mut melody = |onset: f64, dice: &mut Dice| {
            let pitch = match choice {
                0 => [64, 64, 69, 67][bar % 4],
                1 => [60, 62, 64, 67, 69][(dice.roll() * 5.0) as usize],
                _ => [67, 69, 72, 74, 76][(dice.roll() * 5.0) as usize],
            };
            take.play(onset, 0.8 * beat, &[pitch]);
        };
        if dice.roll() < tries {
            let (mut onset, mut apart);
            // Right at the limit, it depends on the exact beat.
            loop {
                onset = at + dice.around(looseness);
                apart = (onset - first).abs();
                if (apart - 0.2 * beat).abs() > 0.01 * beat {
                    break;
                }
            }
            match apart {
                _ if apart <= 60.0 => outcomes[bar] = 0,
                _ if apart <= 0.2 * beat => outcomes[bar] = 1,
                _ if onset > first => outcomes[bar] = 2,
                // Far too early for this chord, it still belongs to the one before.
                _ if bar > 0 => outcomes[bar - 1] = outcomes[bar - 1].min(2),
                _ => {}
            }
            melody(onset, &mut dice);
        }
        for extra in 1..=(dice.roll() * 3.0) as usize {
            melody(at + beat * extra as f64 + dice.around(20.0), &mut dice);
            outcomes[bar] = outcomes[bar].min(2);
        }
    }
    let truth = [0, 1, 2, 3].map(|kind| outcomes.iter().filter(|o| **o == kind).count());
    (truth, take.measure(assessment, Some(72), "4/4"))
}

/// How far off the counts are when the hands should land together.
fn landing_errors(seed: u64) -> usize {
    let (truth, report) = land_together(seed);
    let with = report.improvisation.unwrap().with_prescribed.unwrap();
    let found = [
        with.together,
        with.nearly_together,
        with.later,
        with.without,
    ];
    let differences = truth.iter().zip(found);
    differences
        .map(|(truth, found)| truth.abs_diff(found))
        .sum()
}

#[test]
fn melody_notes_that_land_with_a_chord_are_counted() {
    for seed in 1..=300 {
        assert_eq!(landing_errors(seed), 0, "seed {seed}");
    }
}

#[test]
fn a_melody_shows_whether_it_starts_with_the_chords_or_waits_for_them() {
    let mut assessment = accompaniment();
    assessment["improvisation"] = json!({"hand": "right"});
    let mut take = Take::default();
    for half in 0..16_usize {
        let at = 2000.0 * half as f64;
        take.play(at, 1900.0, &CHORDS[half / 2 % 4]);
        match half % 4 {
            0 => take.play(at + 20.0, 400.0, &[72]),
            1 => take.play(at - 110.0, 400.0, &[74]),
            2 => take.play(at + 1500.0, 400.0, &[76]),
            _ => {}
        }
    }
    let report = take.measure(assessment, Some(60), "4/4");
    let with = report.improvisation.as_ref().unwrap();
    let with = with.with_prescribed.as_ref().unwrap();
    let counts = [
        with.together,
        with.nearly_together,
        with.later,
        with.without,
    ];
    assert_eq!((with.moments, counts), (16, [4; 4]));
    // Four notes 20 ms after the chord, and four 110 ms before it.
    assert_eq!(
        (with.typical_ms, with.median_after_ms),
        (Some(65), Some(-45))
    );
    assert_eq!(with.median_wait_beats, Some(1.5));
    let together: Vec<_> = with
        .positions
        .iter()
        .map(|place| (place.at.as_str(), place.moments, place.together))
        .collect();
    assert_eq!(together[0], ("1.1", 2, 2));
    assert_eq!(together[1], ("1.3", 2, 0));
    assert_eq!(together.len(), 8);
    let line = crate::history::history(vec![session("s", 20, vec![report])]);
    assert_eq!(
        line.exercises[0].takes[0].improvised_together_percent,
        Some(25)
    );
}

/// How far a report is from the truth.
#[derive(Debug, Default)]
struct Errors {
    repetitions: usize,
    tempo_percent: f64,
    hesitation_ms: f64,
    hesitation_misplaced: bool,
    left_out: usize,
    wrong: usize,
    improvised: usize,
    landings: usize,
}

impl Simulation {
    fn errors(&self) -> Errors {
        let prescribed = self.report.prescribed.as_ref().unwrap();
        let arrival = |index: usize| prescribed.positions[index].median_arrival_error_ms.unwrap();
        let bpm = 60_000.0 / self.beat;
        // A chord left out next to a pause could be either.
        let left_out = prescribed.moments_missed + prescribed.moments_not_reached;
        let improvised = self
            .report
            .improvisation
            .as_ref()
            .map(|found| &found.note_names);
        let differs = improvised != self.improvised.as_ref();
        Errors {
            repetitions: prescribed.repetitions.len().abs_diff(6),
            tempo_percent: (prescribed.tempo.median_bpm.unwrap() / bpm - 1.0).abs() * 100.0,
            hesitation_ms: (arrival(self.late_at) as f64 - self.late).abs(),
            hesitation_misplaced: (1..8).max_by_key(|index| arrival(*index)) != Some(self.late_at),
            left_out: left_out.abs_diff(self.missed),
            wrong: prescribed.moments_with_other_notes.abs_diff(self.wrong),
            improvised: usize::from(differs),
            landings: 0,
        }
    }
}

#[test]
fn measurements_of_uneven_playing_stay_close_to_the_truth() {
    for seed in 1..=60 {
        let errors = simulate(seed).errors();
        let exact = errors.repetitions + errors.left_out + errors.wrong == 0;
        assert!(
            exact && !errors.hesitation_misplaced,
            "seed {seed}: {errors:?}"
        );
        assert!(errors.tempo_percent < 2.0, "seed {seed}: {errors:?}");
        assert!(errors.hesitation_ms < 60.0, "seed {seed}: {errors:?}");
        assert!(errors.improvised == 0, "seed {seed}: {errors:?}");
    }
}

/// Run this after changing how takes are measured:
/// `cargo test -p pianissimo-analysis --target … -- --ignored --nocapture accuracy`
#[test]
#[ignore = "takes several seconds on many cores"]
fn accuracy_over_many_performances() {
    const RUNS: u64 = 1000;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2)) as u64;
    let errors: Vec<Errors> = std::thread::scope(|scope| {
        let workers: Vec<_> = (1..=threads)
            .map(|first| {
                let seeds = (first..=RUNS).step_by(threads as usize);
                scope.spawn(move || {
                    seeds
                        .map(|seed| Errors {
                            landings: landing_errors(seed),
                            ..simulate(seed).errors()
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    let count = |wrong: fn(&Errors) -> bool| errors.iter().filter(|e| wrong(e)).count();
    let worst = |value: fn(&Errors) -> f64| errors.iter().map(value).fold(0.0, f64::max);
    let mean = |value: fn(&Errors) -> f64| errors.iter().map(value).sum::<f64>() / RUNS as f64;
    let miscounts = [
        ("repetitions", count(|e| e.repetitions > 0)),
        ("hesitation place", count(|e| e.hesitation_misplaced)),
        ("missed chords", count(|e| e.left_out > 0)),
        ("wrong chords", count(|e| e.wrong > 0)),
        ("improvised notes", count(|e| e.improvised > 0)),
        ("melody with chords", count(|e| e.landings > 0)),
    ];
    println!("{RUNS} simulated takes, by what was wrong:");
    for (name, takes) in miscounts {
        println!("  {name:<18} {takes:>4} takes");
    }
    println!(
        "  tempo              {:.2}% off on average, {:.2}% at worst",
        mean(|e| e.tempo_percent),
        worst(|e| e.tempo_percent)
    );
    println!(
        "  hesitation length  {:.0} ms off on average, {:.0} ms at worst",
        mean(|e| e.hesitation_ms),
        worst(|e| e.hesitation_ms)
    );
    for (name, takes) in miscounts {
        assert!(takes <= RUNS as usize / 50, "{name}: {takes} takes");
    }
}

/// A report on one session with the given takes of one exercise.
fn session(id: &str, day: u32, takes: Vec<TakeReport>) -> Report {
    Report {
        schema_version: crate::report::SCHEMA_VERSION,
        about: crate::report::ABOUT,
        session_id: id.into(),
        lesson_id: "lesson".into(),
        lesson_title: "Lesson".into(),
        lesson_instructions: String::new(),
        status: pianissimo_domain::SessionStatus::Finished,
        started_at: format!("2026-12-{day}T10:00:00.000000Z"),
        elapsed_minutes: 10.0,
        active_practice_minutes: 8.0,
        exercises: vec![exercise_report("chords", takes)],
    }
}

fn exercise_report(id: &str, takes: Vec<TakeReport>) -> ExerciseReport {
    ExerciseReport {
        exercise_id: id.into(),
        title: "Chords".into(),
        instructions: String::new(),
        target_bpm: Some(60),
        meter: Some("4/4".into()),
        active_practice_minutes: 8.0,
        completion_status: pianissimo_domain::CompletionStatus::Partial,
        target_repetitions: 4,
        completed_repetitions: 0,
        student_comments: None,
        acceptable_variations: Vec::new(),
        takes,
    }
}

/// Two repetitions with a hesitation of the given length before F.
fn hesitant(late: f64) -> TakeReport {
    let mut take = Take::default();
    let mut at = 0.0;
    for half in 0..16 {
        at += if half % 8 == 4 { late } else { 0.0 };
        take.play(at, 1900.0, &CHORDS[half / 2 % 4]);
        at += 2000.0;
    }
    take.measure(accompaniment(), Some(60), "4/4")
}

#[test]
fn uneven_loudness_is_placed_between_hands_within_chords_and_on_single_notes() {
    let mut assessment = accompaniment();
    assessment["improvisation"] = json!({"hand": "right"});
    let mut take = Take::default();
    for half in 0..24_usize {
        let at = 2000.0 * half as f64;
        // The middle finger always presses harder. One chord is an accent, and one
        // top note hardly sounds.
        let velocities = match half {
            12 => [70, 78, 70],
            18 => [40, 48, 8],
            _ => [40, 48, 40],
        };
        for (pitch, velocity) in CHORDS[half / 2 % 4].into_iter().zip(velocities) {
            take.play(at, 1500.0, &[pitch]);
            take.notes.last_mut().unwrap().velocity = velocity;
        }
        // The melody stays below the chords, apart from one note.
        take.play(at + 1000.0, 500.0, &[76 + (half % 3) as u8]);
        take.notes.last_mut().unwrap().velocity = if half == 5 { 64 } else { 34 };
    }
    let dynamics = take.measure(assessment, Some(60), "4/4").dynamics;
    let hands = dynamics.hands.unwrap();
    assert!(hands.left_mean > hands.right_mean);
    assert!(
        (-10.0..-8.0).contains(&hands.median_right_over_left.unwrap()),
        "{hands:?}"
    );
    // All but the loud note and the one over the faint chord.
    assert_eq!(hands.right_softer_percent, Some(92));
    let [balance] = dynamics.chord_balance.as_slice() else {
        panic!(
            "only the left hand played chords: {:?}",
            dynamics.chord_balance
        );
    };
    assert_eq!(
        (balance.hand, balance.loudest["inner"]),
        (Some(Hands::Left), 24)
    );
    let standouts: Vec<_> = dynamics
        .standouts
        .iter()
        .map(|s| (s.notes.as_str(), s.at.as_deref(), s.velocity > s.usual))
        .collect();
    let accent = CHORDS[2].map(note_name).join(" ");
    let faint = note_name(CHORDS[1][2]);
    assert_eq!(
        standouts,
        [
            ("F♯5", None, true),
            (accent.as_str(), Some("3.1"), true),
            (faint.as_str(), Some("2.1"), false),
        ]
    );
}

#[test]
fn ordinary_variation_in_loudness_does_not_stand_out() {
    let mut found = 0;
    for seed in 1..=20 {
        let mut dice = Dice(seed * 7919);
        let mut take = Take::default();
        for half in 0..64_usize {
            for pitch in CHORDS[half / 2 % 4] {
                take.play(2000.0 * half as f64, 1500.0, &[pitch]);
                take.notes.last_mut().unwrap().velocity = (50.0 + dice.around(6.0)) as u8;
            }
        }
        let dynamics = take.measure(accompaniment(), Some(60), "4/4").dynamics;
        assert!(dynamics.hands.is_none());
        found += dynamics.standouts.len() + dynamics.standouts_omitted;
    }
    // Every note is compared with its chord, and every chord with its neighbours.
    let compared = 20 * 64 * 4;
    assert!(found * 100 < compared, "{found} of {compared} stand out");
}

#[test]
fn history_finds_trouble_that_returns_and_counts_each_session_once() {
    let history = crate::history::history(vec![
        session("b", 29, vec![hesitant(180.0)]),
        session("a", 28, vec![hesitant(300.0)]),
        session("c", 30, vec![hesitant(20.0)]),
        session("b", 29, vec![hesitant(180.0)]),
    ]);
    let sessions: Vec<_> = history
        .sessions
        .iter()
        .map(|s| s.session_id.as_str())
        .collect();
    assert_eq!(sessions, ["a", "b", "c"]);
    let [exercise] = history.exercises.as_slice() else {
        panic!("one exercise was practised");
    };
    assert_eq!(exercise.takes.len(), 3);
    let [place] = exercise.recurring.as_slice() else {
        panic!("only F was late: {:?}", exercise.recurring);
    };
    assert_eq!(
        (place.at.as_str(), place.chord.as_deref()),
        ("3.1", Some("F"))
    );
    assert_eq!(
        (place.takes, place.takes_late, place.takes_with_other_notes),
        (3, 2, 0)
    );
}

/// The example in the rubric, for a session whose report supports it.
fn rubric_example() -> (Value, Value) {
    let rubric = include_str!("../../../docs/evaluation-rubric.md");
    let (_, example) = rubric.split_once("```json\n").unwrap();
    let mut example: Value = serde_json::from_str(example.split_once("```").unwrap().0).unwrap();
    let mut report = session("2026-12-30_16-12-10", 30, vec![hesitant(238.0)]);
    report.exercises[0].exercise_id = "left-hand-pulse".into();
    let report = serde_json::to_value(report).unwrap();
    for evidence in example["findings"][0]["evidence"].as_array_mut().unwrap() {
        let path = evidence["path"]
            .as_str()
            .unwrap()
            .replace("/exercises/1/", "/exercises/0/");
        evidence["value"] = report.pointer(&path).unwrap().clone();
        evidence["path"] = path.into();
    }
    (example, report)
}

#[test]
fn the_rubric_example_passes_its_own_check() {
    let (example, report) = rubric_example();
    let evaluation = serde_json::from_value(example).unwrap();
    assert_eq!(check(&evaluation, &report), Vec::<String>::new());
}

#[test]
fn unsupported_findings_are_rejected() {
    let evidence = "/findings/0/evidence/0";
    let cases = [
        ("/session_id", json!("other"), "report is about"),
        (
            "/findings/0/exercise_id",
            json!("scales"),
            "no exercise scales",
        ),
        (
            "/findings/0/confidence",
            json!("high"),
            "needs 32 expected moments",
        ),
        ("/findings/0/evidence", json!([]), "no evidence"),
        (
            "/findings/0/dimension",
            json!("notes"),
            "changes is missing",
        ),
        ("/not_assessed/0/reason", json!(" "), "needs a reason"),
        (&format!("{evidence}/value"), json!(12), "is 23"),
        (
            &format!("{evidence}/path"),
            json!("/exercises/0/nothing"),
            "nothing at",
        ),
        (
            &format!("{evidence}/path"),
            json!("/exercises/0/student_comments"),
            "is null",
        ),
    ];
    for (path, value, expected) in cases {
        let (mut example, report) = rubric_example();
        *example.pointer_mut(path).unwrap() = value;
        let problems = check(&serde_json::from_value(example).unwrap(), &report);
        assert!(
            problems.iter().any(|p| p.contains(expected)),
            "{path}: {problems:?}"
        );
    }
    let (example, mut report) = rubric_example();
    report["exercises"][0]["takes"][0]["prescribed"]["agreement"] = json!(0.4);
    let problems = check(&serde_json::from_value(example).unwrap(), &report);
    assert!(
        problems.iter().any(|p| p.contains("unreliable")),
        "{problems:?}"
    );
}

/// How well a simulated player does.
#[derive(Clone, Copy)]
struct Skill {
    /// Standard deviation of an onset, in percent of the time to the next one.
    timing: f64,
    /// Standard deviation in MIDI velocity.
    touch: f64,
    /// Share of moments with a wrong note.
    slips: f64,
    /// Silence before the next note, in percent of the time to it.
    gap: f64,
    /// Lateness of every chord change, in percent of a beat.
    late: f64,
    /// Standard deviation between the hands, in milliseconds.
    apart: f64,
    /// How much louder the tune is than the chords.
    tune: f64,
    /// Change of tempo over a take without the metronome, in percent.
    drift: f64,
    /// Extra timing deviation of the left hand under a melody.
    distracted: f64,
    /// Velocity of the left hand. `touch` and `tune` are for 55.
    level: f64,
    /// Holds a repeated chord under the melody.
    holds: bool,
    /// Goes straight into the next scale on the note that they share.
    joins: bool,
}

/// Timing and touch as published for winners of international competitions: 3.4%
/// mean error per interval and 4.1 MIDI velocity (Tominaga et al. 2016).
const EXPERT: Skill = Skill {
    timing: 3.0,
    touch: 4.1,
    slips: 0.0,
    gap: 0.0,
    late: 0.0,
    apart: 10.0,
    tune: 18.0,
    drift: 1.0,
    distracted: 0.0,
    level: 55.0,
    holds: false,
    joins: false,
};
const LEARNER: Skill = Skill {
    timing: 6.0,
    touch: 9.0,
    slips: 0.04,
    gap: 6.0,
    late: 9.0,
    apart: 30.0,
    tune: 7.0,
    drift: 9.0,
    distracted: 3.0,
    level: 55.0,
    holds: false,
    joins: false,
};
const BEGINNER: Skill = Skill {
    timing: 11.0,
    touch: 14.0,
    slips: 0.12,
    gap: 22.0,
    late: 26.0,
    apart: 60.0,
    tune: -3.0,
    drift: 18.0,
    distracted: 9.0,
    level: 55.0,
    holds: false,
    joins: false,
};

fn benchmark(skill: Skill, seed: u64) -> BenchmarkResult {
    score_benchmark(&benchmark_report(skill, seed)).unwrap()
}

/// Generates targets for the simulated benchmark without a loadable lesson.
fn benchmark_targets() -> [(&'static str, usize, Value); 7] {
    let chords = accompaniment();
    let mut with_melody = chords.clone();
    with_melody["improvisation"] = json!({"hand": "right", "pitch_classes": [0, 2, 4, 7, 9]});

    let scale = |hand: &str, base: u8| {
        let steps = [0, 2, 4, 5, 7, 9, 11, 12, 11, 9, 7, 5, 4, 2, 0];
        let events: Vec<_> = steps
            .into_iter()
            .enumerate()
            .map(|(index, step)| {
                json!({"bar": index / 8 + 1, "beat": 1.0 + (index % 8) as f64 / 2.0,
                "duration_beats": if index == 14 { 1.0 } else { 0.5 },
                "hand": hand, "pitches": [base + step]})
            })
            .collect();
        json!({"bars": 2, "onset_tolerance_ms": 80, "tempo_tolerance_percent": 5, "events": events})
    };
    let right = scale("right", 60);
    let left = scale("left", 48);
    let mut events = Vec::new();
    for (index, pitch) in [60, 62, 64, 65, 67, 65, 64, 62, 60].into_iter().enumerate() {
        let duration = if index == 8 { 4.0 } else { 0.5 };
        for (hand, pitch) in [("right", pitch), ("left", pitch - 12)] {
            events.push(
                json!({"bar": index / 8 + 1, "beat": 1.0 + (index % 8) as f64 / 2.0,
                "duration_beats": duration, "hand": hand, "pitches": [pitch]}),
            );
        }
    }
    let together = json!({"bars": 2, "onset_tolerance_ms": 80,
        "tempo_tolerance_percent": 5, "events": events});

    let mut events = Vec::new();
    for bar in 1..=8 {
        events.push(
            json!({"bar": bar, "beat": 1, "duration_beats": 4, "hand": "left",
            "pitches": CHORDS[(bar - 1) % 4]}),
        );
        for beat in 1..=4 {
            let pitch = [67, 64, 69, 72, 65][(bar + 2 * beat) % 5];
            events.push(json!({"bar": bar, "beat": beat, "duration_beats": 1,
                "hand": "right", "pitches": [pitch]}));
        }
    }
    let piece = json!({"bars": 8, "onset_tolerance_ms": 80, "tempo_tolerance_percent": 5, "events": events});
    [
        ("chords-with-metronome", 4, chords.clone()),
        ("chords-alone", 4, chords),
        ("chords-and-melody", 4, with_melody),
        ("scale-right", 3, right),
        ("scale-left", 3, left),
        ("hands-together", 3, together),
        ("ode-to-joy", 2, piece),
    ]
}

/// Plays the simulated benchmark.
fn benchmark_report(skill: Skill, seed: u64) -> Report {
    let mut dice = Dice(u64::wrapping_mul(seed, 0x9e37_79b9_7f4a_7c15));
    let mut report = session(&format!("s{seed}"), 10 + seed as u32 % 20, Vec::new());
    report.lesson_id = crate::benchmark::LESSON_ID.into();
    report.exercises.clear();
    for (id, repetitions, targets) in benchmark_targets() {
        let assessment = serde_json::from_value(targets.clone()).unwrap();
        let score = Score::new(&assessment, "4/4").unwrap();
        let count = repetitions * score.moments.len();
        let alone = id == "chords-alone";
        let timing = skill.timing
            + if id == "chords-and-melody" {
                skill.distracted
            } else {
                0.0
            };
        let mut take = Take::default();
        let (mut at, mut previous) = (1000.0, None);
        let joins = skill.joins && id.starts_with("scale");
        let holds = skill.holds && id == "chords-and-melody";
        for index in 0..count {
            let moment = score.moment(index);
            let mut beats = score.position(index + 1) - score.position(index);
            if joins && index % score.moments.len() == 0 && index > 0 {
                continue;
            }
            if joins && (index + 1) % score.moments.len() == 0 {
                beats = 0.5;
            }
            let progress = index as f64 / count as f64;
            let beat = 833.3
                * if alone {
                    1.0 + skill.drift / 100.0 * progress
                } else {
                    1.0
                };
            let length = beats * beat;
            let chord = moment.label();
            if id.starts_with("chords") && index > 0 && previous != chord {
                at += skill.late / 100.0 * beat;
            }
            previous = chord;
            let onset = at + dice.around(timing / 100.0 * length);
            let events = &moment.events[if holds && index % 2 == 1 { 1 } else { 0 }..];
            for event in events {
                let left = event.hand == Some(Hands::Left);
                let shift = if left { 0.0 } else { dice.around(skill.apart) };
                let two_hands = moment.events.len() > 1;
                let beats = event.duration_beats.unwrap() * if holds { 2.0 } else { 1.0 };
                let held = beats * beat * (1.0 - skill.gap / 100.0);
                let slip = dice.roll() < skill.slips;
                for (place, pitch) in event.pitches.iter().enumerate() {
                    let pitch = pitch + u8::from(slip && place == 0);
                    take.play(onset + if two_hands { shift } else { 0.0 }, held, &[pitch]);
                    let tune = if left { 0.0 } else { skill.tune };
                    let velocity = skill.level / 55.0 * (55.0 + tune + dice.around(skill.touch));
                    take.notes.last_mut().unwrap().velocity = velocity.clamp(1.0, 127.0) as u8;
                }
            }
            if assessment.improvisation.is_some() {
                take.play(at + beat, 0.8 * beat, &[[67, 69, 72, 76][index % 4]]);
            }
            at += length;
        }
        let mut measured = take.measure(targets, Some(72), "4/4");
        measured.metronome.running = if alone { "off" } else { "on" };
        report.exercises.push(exercise_report(id, vec![measured]));
    }
    report
}

/// Mean step of each measure over several sessions of players with one ability.
fn typical(skill: Skill) -> Vec<f64> {
    let results: Vec<_> = (1..=12).map(|seed| benchmark(skill, seed)).collect();
    let of = |measure: &Measure| {
        let found = results.iter().map(|result| {
            let mut measured = result.measures.iter();
            let measured = measured.find(|measured| measured.measure == measure.name);
            f64::from(measured.expect(measure.name).step)
        });
        found.sum::<f64>() / results.len() as f64
    };
    MEASURES.iter().map(of).collect()
}

#[test]
fn the_benchmark_places_players_by_ability() {
    let (beginner, learner, expert) = (typical(BEGINNER), typical(LEARNER), typical(EXPERT));
    for (index, measure) in MEASURES.iter().enumerate() {
        let (beginner, learner, expert) = (beginner[index], learner[index], expert[index]);
        println!("{beginner:.1} {learner:.1} {expert:.1}  {}", measure.name);
        assert!(beginner < learner && learner < expert, "{}", measure.name);
        assert!(
            expert >= 3.5 && expert - beginner >= 1.5,
            "{}",
            measure.name
        );
    }
}

#[test]
fn the_benchmark_skips_what_it_cannot_compare() {
    let report = session("a", 28, vec![hesitant(0.0)]);
    assert!(score_benchmark(&report)
        .unwrap_err()
        .contains("only benchmark-1"));
    let mut report = report;
    report.lesson_id = "benchmark-1".into();
    let result = score_benchmark(&report).unwrap();
    assert!(result.measures.is_empty());
    assert_eq!(result.not_measured.len(), MEASURES.len());

    let mut with_metronome = hesitant(0.0);
    with_metronome.metronome.running = "on";
    report.exercises = vec![exercise_report("chords-alone", vec![with_metronome])];
    let result = score_benchmark(&report).unwrap();
    let tempo = result
        .not_measured
        .iter()
        .find(|m| m.dimension == Dimension::Tempo);
    assert!(tempo.unwrap().reason.contains("metronome was on"));
}

/// A result with the given step for each dimension.
fn result(day: u32, steps: &[(Dimension, u8)]) -> BenchmarkResult {
    BenchmarkResult {
        benchmark: "benchmark-1".into(),
        session_id: format!("s{day}"),
        started_at: format!("2026-12-{day}T10:00:00.000000Z"),
        measures: steps
            .iter()
            .map(|(dimension, step)| Measured {
                dimension: *dimension,
                measure: "Measure".into(),
                value: 1.0,
                unit: "%".into(),
                step: *step,
                next: (*step < 4).then_some(2.0),
            })
            .collect(),
        not_measured: Vec::new(),
    }
}

fn priorities(profile: &Profile, priority: Priority) -> Vec<Dimension> {
    let areas = profile
        .areas
        .iter()
        .filter(|(_, area)| area.priority == priority);
    areas.map(|(dimension, _)| *dimension).collect()
}

#[test]
fn a_profile_starts_with_the_foundation_and_moves_on_from_it() {
    use Dimension::*;
    let mut profile = Profile::default();
    profile.update(vec![]);
    assert_eq!(priorities(&profile, Priority::Focus), []);
    assert_eq!(
        priorities(&profile, Priority::Maintain),
        [Notes, Pulse, Tempo, Changes]
    );

    // Weak dynamics wait until notes and pulse hold.
    profile.update(vec![result(
        10,
        &[(Notes, 1), (Pulse, 1), (Tempo, 3), (Dynamics, 0)],
    )]);
    assert_eq!(priorities(&profile, Priority::Focus), [Notes, Pulse]);
    assert_eq!(profile.areas[&Dynamics].priority, Priority::Later);

    let better = [(Notes, 3), (Pulse, 3), (Tempo, 3), (Dynamics, 0)];
    profile.update(vec![result(11, &better)]);
    assert_eq!(
        profile.areas[&Notes].step,
        Some(1),
        "one good day isn't enough"
    );
    assert_eq!(profile.areas[&Notes].latest_step, Some(3));
    profile.update(vec![result(12, &better), result(12, &better)]);
    assert_eq!(profile.results.len(), 3, "a session counts once");
    assert_eq!(profile.areas[&Notes].step, Some(3));
    let focus = priorities(&profile, Priority::Focus);
    assert_eq!(focus.len(), 2);
    assert!(focus.contains(&Dynamics));

    // Two bad days change nothing either, and three do.
    for (day, latest, confirmed) in [(13, 0, 3), (14, 1, 3), (15, 2, 2)] {
        profile.update(vec![result(day, &[(Notes, latest), (Pulse, 1)])]);
        assert_eq!(profile.areas[&Notes].step, Some(confirmed));
    }
}

#[test]
fn the_players_choices_win_and_survive_updates() {
    use Dimension::*;
    let mut profile: Profile = serde_json::from_value(json!({
        "schema_version": 1, "choices": {"improvisation": "focus", "tempo": "later"}
    }))
    .unwrap();
    profile.update(vec![result(
        10,
        &[(Notes, 2), (Pulse, 3), (Tempo, 0), (Changes, 1)],
    )]);
    assert_eq!(
        priorities(&profile, Priority::Focus),
        [Changes, Improvisation]
    );
    assert_eq!(profile.areas[&Tempo].priority, Priority::Later);
    let saved = serde_json::to_string(&profile).unwrap();
    assert_eq!(serde_json::from_str::<Profile>(&saved).unwrap(), profile);
}

#[test]
fn the_player_hears_only_about_what_they_work_on() {
    let (example, _) = rubric_example();
    let mut evaluation: Evaluation = serde_json::from_value(example).unwrap();
    let mut profile = Profile::default();
    profile.update(vec![]);
    assert_eq!(check_relevance(&evaluation, &profile), Vec::<String>::new());
    let finding = &mut evaluation.findings[0];
    finding.dimension = Dimension::Pedal;
    assert!(check_relevance(&evaluation, &profile)[0].contains("for later"));
    evaluation.findings[0].tell_player = false;
    assert_eq!(check_relevance(&evaluation, &profile), Vec::<String>::new());
    evaluation.findings[0].dimension = Dimension::Notes;
    evaluation.findings[0].tell_player = true;
    evaluation.findings = vec![evaluation.findings[0].clone(); 4];
    assert!(check_relevance(&evaluation, &profile)[0].contains("3 are enough"));
}

#[test]
fn the_documented_steps_are_the_ones_in_use() {
    let documentation = include_str!("../../../docs/player-profile.md");
    for measure in &MEASURES {
        let steps = measure.steps.map(|step| step.to_string()).join(" | ");
        let row = format!("| {} | {} | {steps} |", measure.name, measure.unit);
        assert!(documentation.contains(&row), "missing: {row}");
    }
}

/// Takes a few seconds, and prints what `docs/player-profile.md` says about trust.
#[test]
#[ignore = "measures how often the step of an unchanged player moves"]
fn steps_stay_put_while_a_player_does_not_change() {
    const CHECK_INS: u64 = 12;
    const PLAYERS: u64 = 24;
    const WORKERS: u64 = 6;
    let unchanged = |skill: Skill, player: u64| {
        let mut profile = Profile::default();
        let mut counts: BTreeMap<Dimension, [u64; 3]> = BTreeMap::new();
        for day in 0..CHECK_INS {
            let mut result = benchmark(skill, 1 + player * CHECK_INS + day);
            result.session_id = format!("s{day}");
            result.started_at = format!("2026-12-{:02}", day + 1);
            let before = profile.areas.clone();
            profile.update(vec![result]);
            for (dimension, area) in &profile.areas {
                let Some(step) = area.step else { continue };
                let old = before.get(dimension).and_then(|area| area.step);
                let [rises, falls, off] = counts.entry(*dimension).or_default();
                *rises += u64::from(old.is_some_and(|old| step > old));
                *falls += u64::from(old.is_some_and(|old| step < old));
                *off += u64::from(area.latest_step != Some(step));
            }
        }
        counts
    };
    let mut falls_in_all = 0;
    let mut areas = 0;
    for (name, skill) in [
        ("beginner", BEGINNER),
        ("learner", LEARNER),
        ("expert", EXPERT),
    ] {
        let mut total: BTreeMap<Dimension, [u64; 3]> = BTreeMap::new();
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..WORKERS)
                .map(|worker| {
                    let players = (worker..PLAYERS).step_by(WORKERS as usize);
                    let play = move || players.map(|p| unchanged(skill, p)).collect::<Vec<_>>();
                    scope.spawn(play)
                })
                .collect();
            for counts in workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap())
            {
                for (dimension, counts) in counts {
                    let total = total.entry(dimension).or_default();
                    total
                        .iter_mut()
                        .zip(counts)
                        .for_each(|(sum, count)| *sum += count);
                }
            }
        });
        println!("{name}: rises, falls, and results off the step in {CHECK_INS} check-ins");
        for (dimension, counts) in total {
            let [rises, falls, off] = counts.map(|count| count as f64 / PLAYERS as f64);
            println!("  {rises:.1} {falls:.1} {off:.1}  {dimension:?}");
            falls_in_all += counts[1];
            areas += 1;
        }
    }
    let falls = falls_in_all as f64 / (areas * PLAYERS * CHECK_INS) as f64;
    println!("an area fell in {:.1}% of check-ins", 100.0 * falls);
    assert!(falls < 0.03);
}

#[test]
fn a_weakness_shows_in_its_own_area() {
    use Dimension::*;
    // The area each weakness belongs to, and others that it really does disturb.
    let b = BEGINNER;
    let weaknesses: [(Skill, Dimension, &[Dimension]); 9] = [
        (
            Skill {
                timing: b.timing,
                ..EXPERT
            },
            Pulse,
            &[Evenness, Independence],
        ),
        (
            Skill {
                touch: b.touch,
                ..EXPERT
            },
            Dynamics,
            &[],
        ),
        (
            Skill {
                slips: b.slips,
                ..EXPERT
            },
            Notes,
            &[],
        ),
        (
            Skill {
                gap: b.gap,
                ..EXPERT
            },
            Connection,
            &[],
        ),
        (
            Skill {
                late: b.late,
                ..EXPERT
            },
            Changes,
            &[Pulse, Connection, Independence],
        ),
        (
            Skill {
                apart: b.apart,
                ..EXPERT
            },
            HandsTogether,
            &[],
        ),
        (
            Skill {
                tune: b.tune,
                ..EXPERT
            },
            Dynamics,
            &[],
        ),
        (
            Skill {
                drift: b.drift,
                ..EXPERT
            },
            Tempo,
            &[],
        ),
        (
            Skill {
                distracted: b.distracted,
                ..EXPERT
            },
            Independence,
            &[],
        ),
    ];
    let players = std::thread::scope(|scope| {
        let players = weaknesses
            .map(|(skill, own, others)| (own, others, scope.spawn(move || typical(skill))));
        players.map(|(own, others, player)| (own, others, player.join().unwrap()))
    });
    for (own, others, steps) in players {
        println!(
            "{own:?}: {}",
            steps
                .iter()
                .map(|s| format!("{s:.1}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let of = |dimension| {
            let measures = MEASURES.iter().zip(&steps);
            let found = measures.filter(|(measure, _)| measure.dimension == dimension);
            found.map(|(_, step)| *step).reduce(f64::min)
        };
        assert!(of(own).unwrap() <= 2.0, "{own:?} has to show");
        for measure in &MEASURES {
            let other = measure.dimension;
            if other != own && !others.contains(&other) {
                assert!(of(other).unwrap() >= 3.0, "{own:?} lowers {other:?}");
            }
        }
    }
}

// The first real benchmark was played like this, and none of it is a mistake.
#[test]
fn playing_softly_holding_chords_and_joining_scales_changes_no_step() {
    let real = |skill| Skill {
        level: 24.0,
        holds: true,
        joins: true,
        ..skill
    };
    for skill in [BEGINNER, LEARNER, EXPERT] {
        let (plain, real) = (typical(skill), typical(real(skill)));
        println!("{plain:.1?}\n{real:.1?}");
        for (index, measure) in MEASURES.iter().enumerate() {
            assert!(
                (plain[index] - real[index]).abs() <= 0.75,
                "{}",
                measure.name
            );
        }
    }
    let report = benchmark_report(real(EXPERT), 1);
    for exercise in &report.exercises {
        let take = exercise.takes[0].prescribed.as_ref().unwrap();
        assert_eq!(
            take.repeated_chords_held,
            exercise.exercise_id == "chords-and-melody"
        );
        assert_eq!(take.moments_missed, 0, "{}", exercise.exercise_id);
        assert_eq!(take.pulse.breaks, [], "{}", exercise.exercise_id);
    }
}

/// A dotted rhythm and a return to the first note, twice in a row.
fn dotted() -> Value {
    let event = |beat: f64, duration: f64, pitch: u8| json!({"bar": 1, "beat": beat, "duration_beats": duration, "pitches": [pitch]});
    json!({"bars": 1, "events": [
        event(1.0, 1.0, 60), event(2.0, 1.5, 64), event(3.5, 0.5, 62), event(4.0, 1.0, 60)
    ]})
}

fn kinds(take: &TakeReport) -> Vec<DifferenceKind> {
    let differences = &take.prescribed.as_ref().unwrap().played_differently;
    differences
        .iter()
        .map(|difference| difference.kind)
        .collect()
}

#[test]
fn playing_other_than_written_is_reported() {
    // Plays the bar with these lengths, some notes shifted, over and over.
    let play = |lengths: [f64; 4], beat: f64, wobble: f64| {
        let mut take = Take::default();
        let mut dice = Dice(7);
        let mut at = 1000.0;
        for _ in 0..6 {
            for (pitch, length) in [60, 64, 62, 60].into_iter().zip(lengths) {
                take.play(at + dice.around(wobble), 0.9 * length * beat, &[pitch]);
                at += length * beat;
            }
        }
        take
    };
    let written = play([1.0, 1.5, 0.5, 1.0], 800.0, 25.0);
    let written = written.measure(dotted(), Some(75), "4/4");
    assert_eq!(kinds(&written), []);

    let even = play([1.0, 1.0, 1.0, 1.0], 800.0, 25.0);
    let even = even.measure(dotted(), Some(75), "4/4").prescribed.unwrap();
    let [rhythm] = &even.played_differently[..] else {
        panic!("{:?}", even.played_differently)
    };
    assert_eq!(rhythm.kind, DifferenceKind::Rhythm);
    assert_eq!(
        (rhythm.at.as_slice(), rhythm.times),
        (&["1.3.5".to_owned()][..], 6)
    );
    assert_eq!(
        (rhythm.written.as_str(), rhythm.played.as_str()),
        ("1.5 and 0.5 beats", "about 1 and 1 beats")
    );

    // A hesitation in the same place is no other rhythm.
    let late = play([1.0, 1.9, 0.5, 1.0], 800.0, 25.0);
    assert_eq!(kinds(&late.measure(dotted(), Some(75), "4/4")), []);
}

#[test]
fn simulated_players_hear_only_about_real_differences() {
    // Uneven playing isn't another rhythm. Only the wildest can be misread, and rarely.
    for (skill, misread) in [(BEGINNER, 1), (LEARNER, 0), (EXPERT, 0)] {
        let exercises = (1..=12).flat_map(|seed| benchmark_report(skill, seed).exercises);
        let wrong: Vec<_> = exercises
            .filter_map(|exercise| {
                let differences = kinds(&exercise.takes[0]);
                (!differences.is_empty()).then_some((exercise.exercise_id, differences))
            })
            .collect();
        assert!(wrong.len() <= misread, "{wrong:?}");
    }
    let habits = Skill {
        holds: true,
        joins: true,
        ..LEARNER
    };
    for exercise in benchmark_report(habits, 1).exercises {
        let expected: &[_] = match exercise.exercise_id.as_str() {
            "chords-and-melody" => &[DifferenceKind::HeldChords],
            "scale-right" | "scale-left" => &[DifferenceKind::JoinedRepetitions],
            _ => &[],
        };
        assert_eq!(
            kinds(&exercise.takes[0]),
            expected,
            "{}",
            exercise.exercise_id
        );
        if let [held] = &exercise.takes[0]
            .prescribed
            .as_ref()
            .unwrap()
            .played_differently[..]
        {
            if held.kind == DifferenceKind::HeldChords {
                assert_eq!(held.written, "half notes, each chord struck again");
                assert_eq!(held.played, "whole notes, each chord struck once and held");
                assert_eq!((held.times, held.out_of), (16, 16));
            }
        }
    }
}

#[test]
fn an_evaluation_has_to_mention_what_was_played_differently() {
    let (example, mut report) = rubric_example();
    let mut evaluation: Evaluation = serde_json::from_value(example).unwrap();
    let difference = json!({"kind": "held_chords", "at": [], "written": "half notes",
        "played": "whole notes", "times": 4, "out_of": 4});
    report["exercises"][0]["takes"][0]["prescribed"]["played_differently"] = json!([difference]);
    let problems = check(&evaluation, &report);
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("half notes") && problems[0].contains("whole notes"));

    let evidence = json!({"path": "/exercises/0/takes/0/prescribed/played_differently/0/played", "value": "whole notes"});
    evaluation.findings[0]
        .evidence
        .push(serde_json::from_value(evidence).unwrap());
    evaluation.findings[0].tell_player = false;
    assert_eq!(
        check(&evaluation, &report).len(),
        1,
        "the player has to hear it"
    );
    evaluation.findings[0].tell_player = true;
    assert_eq!(check(&evaluation, &report), Vec::<String>::new());

    // It comes on top of the few other findings, and in any area.
    evaluation.findings[0].dimension = Dimension::Pedal;
    let mut profile = Profile::default();
    profile.update(vec![]);
    evaluation.findings = vec![evaluation.findings[0].clone(); 5];
    assert_eq!(check_relevance(&evaluation, &profile), Vec::<String>::new());
}
