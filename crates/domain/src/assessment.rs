//! Optional machine-readable targets for judging a recorded exercise.
use serde::{Deserialize, Serialize};

use crate::{check_text, Hands};

const MAX_EVENTS: usize = 1024;
const MAX_CHORD_NOTES: usize = 16;

/// What one repetition of the exercise should sound like.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assessment {
    /// Length of one repetition. Event positions count from its first bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bars: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<ExpectedEvent>,
    /// Welcomes notes the student chooses, alone or around the events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub improvisation: Option<Improvisation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onset_tolerance_ms: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_tolerance_percent: Option<u8>,
    /// Freedoms the structured fields cannot express, one per entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acceptable_variations: Vec<String>,
}

/// Limits on freely chosen notes. Without any, the improvisation is unrestricted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Improvisation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand: Option<Hands>,
    /// Acceptable note names from 0 for C to 11 for B. An empty list accepts any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_classes: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lowest_pitch: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highest_pitch: Option<u8>,
}

/// Notes that start together at one position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedEvent {
    /// Counts from 1.
    pub bar: u16,
    /// Counts from 1 in units of the meter's lower number. Fractions fall between beats.
    pub beat: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_beats: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand: Option<Hands>,
    /// Display label such as `Am`. The pitches are authoritative.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chord: Option<String>,
    /// MIDI note numbers. Without these and `pitch_classes`, any pitch is
    /// accepted and only the rhythm counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitches: Vec<u8>,
    /// How closely to follow `pitches`, exactly unless given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_match: Option<PitchMatch>,
    /// Complete alternatives to `pitches`, compared using the same `pitch_match`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternative_voicings: Vec<Vec<u8>>,
    /// Acceptable note names from 0 for C to 11 for B, in place of `pitches`.
    /// Every note played must be one of them, and not all of them have to sound.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_classes: Vec<u8>,
    /// Limits on how the student arranges notes that aren't fixed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voicing: Option<Voicing>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PitchMatch {
    /// Exactly the listed notes.
    Exact,
    /// The listed notes, moved together by whole octaves.
    AnyOctave,
    /// The same set of note names in any octave, inversion, or doubling.
    PitchClasses,
}

/// Constraints on the notes played at one event. Each is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Voicing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lowest_pitch: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highest_pitch: Option<u8>,
    /// Note name of the lowest note played, which sets the inversion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bass_pitch_class: Option<u8>,
    /// Note names that must all sound, such as the third and seventh.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_pitch_classes: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_notes: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_notes: Option<u8>,
    /// Largest distance from the lowest to the highest note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_span_semitones: Option<u8>,
}

fn check_pitch_classes<'a>(classes: impl IntoIterator<Item = &'a u8>) -> Result<(), String> {
    let mut seen = [false; 12];
    for class in classes {
        match seen.get_mut(usize::from(*class)) {
            Some(seen) if !*seen => *seen = true,
            _ => return Err("Use distinct pitch classes from 0 (C) to 11 (B).".into()),
        }
    }
    Ok(())
}

fn check_range(lowest: Option<u8>, highest: Option<u8>) -> Result<(), String> {
    if lowest.unwrap_or(0) <= highest.unwrap_or(127) && highest.unwrap_or(127) <= 127 {
        Ok(())
    } else {
        Err("lowest_pitch and highest_pitch must be MIDI note numbers in ascending order.".into())
    }
}

impl Assessment {
    pub(crate) fn validate(&self, meter: Option<&str>) -> Result<(), String> {
        if self.bars.is_some_and(|bars| !(1..=999).contains(&bars)) {
            return Err("Assessment bars must be 1–999.".into());
        }
        if self.events.len() > MAX_EVENTS {
            return Err(format!(
                "Supply at most {MAX_EVENTS} expected events per exercise."
            ));
        }
        if self
            .tempo_tolerance_percent
            .is_some_and(|percent| percent > 100)
        {
            return Err("Tempo tolerance must be 0–100 percent.".into());
        }
        if self.acceptable_variations.len() > 32 {
            return Err("Supply at most 32 acceptable variations.".into());
        }
        for variation in &self.acceptable_variations {
            check_text(variation, 400, true)?;
        }
        if let Some(improvisation) = &self.improvisation {
            check_pitch_classes(&improvisation.pitch_classes)
                .and_then(|()| check_range(improvisation.lowest_pitch, improvisation.highest_pitch))
                .map_err(|error| format!("Improvisation: {error}"))?;
        }
        if self.events.is_empty() {
            return Ok(());
        }
        let beats = meter
            .and_then(|meter| meter.split_once('/')?.0.parse::<u8>().ok())
            .ok_or("Expected events need an exercise meter.")?;
        let bars = self.bars.ok_or("Expected events need assessment bars.")?;
        for (index, event) in self.events.iter().enumerate() {
            event
                .validate(bars, beats)
                .map_err(|error| format!("Expected event {}: {error}", index + 1))?;
        }
        Ok(())
    }
}

impl ExpectedEvent {
    fn validate(&self, bars: u16, beats: u8) -> Result<(), String> {
        if !(1..=bars).contains(&self.bar) {
            return Err(format!("bar must be 1–{bars}."));
        }
        if !(1.0..f64::from(beats) + 1.0).contains(&self.beat) {
            return Err(format!(
                "beat must be at least 1 and below {}.",
                u16::from(beats) + 1
            ));
        }
        if self
            .duration_beats
            .is_some_and(|beats| !(beats > 0.0 && beats <= 1000.0))
        {
            return Err("duration_beats must be above 0 and at most 1000.".into());
        }
        if let Some(chord) = &self.chord {
            check_text(chord, 40, true)?;
        }
        let exact = matches!(self.pitch_match, None | Some(PitchMatch::Exact));
        if self.pitches.is_empty() && !(self.alternative_voicings.is_empty() && exact) {
            return Err("alternative_voicings and pitch_match need primary pitches.".into());
        }
        if self.alternative_voicings.len() > 32
            || self.alternative_voicings.iter().any(Vec::is_empty)
        {
            return Err("Supply at most 32 alternative voicings, each with a pitch.".into());
        }
        for voicing in std::iter::once(&self.pitches).chain(&self.alternative_voicings) {
            if voicing.len() > MAX_CHORD_NOTES || voicing.iter().any(|note| *note > 127) {
                return Err(format!(
                    "Use at most {MAX_CHORD_NOTES} MIDI note numbers from 0 to 127."
                ));
            }
        }
        if !self.pitches.is_empty() && !self.pitch_classes.is_empty() {
            return Err("Use either pitches or pitch_classes.".into());
        }
        check_pitch_classes(&self.pitch_classes)?;
        match &self.voicing {
            Some(_) if !self.pitches.is_empty() && exact => {
                Err("voicing can't constrain pitches that must match exactly.".into())
            }
            Some(voicing) => voicing.validate(&self.pitch_classes),
            None => Ok(()),
        }
    }
}

impl Voicing {
    fn validate(&self, acceptable: &[u8]) -> Result<(), String> {
        check_range(self.lowest_pitch, self.highest_pitch)?;
        check_pitch_classes(&self.required_pitch_classes)?;
        check_pitch_classes(&self.bass_pitch_class)?;
        let mut demanded = self
            .required_pitch_classes
            .iter()
            .chain(&self.bass_pitch_class);
        if !acceptable.is_empty() && demanded.any(|class| !acceptable.contains(class)) {
            return Err("voicing asks for a note outside pitch_classes.".into());
        }
        let fewest = self.min_notes.unwrap_or(1);
        let most = self.max_notes.unwrap_or(MAX_CHORD_NOTES as u8);
        if fewest == 0
            || fewest > most
            || usize::from(most) > MAX_CHORD_NOTES
            || self.required_pitch_classes.len() > usize::from(most)
        {
            return Err(format!(
                "min_notes and max_notes must be 1–{MAX_CHORD_NOTES}, in ascending order, \
                 and leave room for the required pitch classes."
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn assessment(event: serde_json::Value) -> Assessment {
        serde_json::from_value(json!({"bars": 2, "events": [event]})).unwrap()
    }

    #[test]
    fn accepts_voicings_rhythm_only_events_and_positions_between_beats() {
        for event in [
            json!({"bar": 1, "beat": 1, "duration_beats": 2, "hand": "left", "chord": "C",
                "pitches": [48, 52, 55], "alternative_voicings": [[52, 55, 60]]}),
            json!({"bar": 2, "beat": 4.5}),
            // Earlier versions saved the default with every event.
            json!({"bar": 2, "beat": 4.5, "pitch_match": "exact"}),
            json!({"bar": 1, "beat": 3, "pitches": [60, 64, 67], "pitch_match": "pitch_classes"}),
            // A shell voicing: root in the bass, third and seventh, fifth optional.
            json!({"bar": 1, "beat": 1, "chord": "G7", "pitch_classes": [7, 11, 2, 5],
                "voicing": {"lowest_pitch": 36, "highest_pitch": 60, "bass_pitch_class": 7,
                    "required_pitch_classes": [11, 5], "min_notes": 3, "max_notes": 4,
                    "max_span_semitones": 12}}),
            json!({"bar": 1, "beat": 2, "pitch_classes": [0, 4, 7], "voicing": {"max_notes": 1}}),
        ] {
            assessment(event).validate(Some("4/4")).unwrap();
        }
    }

    #[test]
    fn rejects_positions_and_pitches_outside_the_exercise() {
        let valid = json!({"bar": 1, "beat": 1, "pitches": [60]});
        assert!(assessment(valid).validate(None).is_err());
        for event in [
            json!({"bar": 3, "beat": 1}),
            json!({"bar": 0, "beat": 1}),
            json!({"bar": 1, "beat": 0.5}),
            json!({"bar": 1, "beat": 5}),
            json!({"bar": 1, "beat": 1, "duration_beats": 0}),
            json!({"bar": 1, "beat": 1, "pitches": [128]}),
            json!({"bar": 1, "beat": 1, "alternative_voicings": [[60]]}),
            json!({"bar": 1, "beat": 1, "pitches": [60], "alternative_voicings": [[]]}),
            json!({"bar": 1, "beat": 1, "pitch_match": "any_octave"}),
        ] {
            assert!(
                assessment(event.clone()).validate(Some("4/4")).is_err(),
                "{event}"
            );
        }
        assert!(serde_json::from_value::<Assessment>(json!({"bars": 1, "pitchs": []})).is_err());
    }

    #[test]
    fn rejects_targets_that_contradict_themselves() {
        for event in [
            json!({"bar": 1, "beat": 1, "pitch_classes": [12]}),
            json!({"bar": 1, "beat": 1, "pitch_classes": [0, 0]}),
            json!({"bar": 1, "beat": 1, "pitches": [60], "pitch_classes": [0]}),
            json!({"bar": 1, "beat": 1, "pitches": [60], "voicing": {"max_notes": 1}}),
            json!({"bar": 1, "beat": 1, "pitch_classes": [0, 4], "voicing": {"bass_pitch_class": 7}}),
            json!({"bar": 1, "beat": 1, "voicing": {"lowest_pitch": 60, "highest_pitch": 48}}),
            json!({"bar": 1, "beat": 1, "voicing": {"highest_pitch": 128}}),
            json!({"bar": 1, "beat": 1, "voicing": {"min_notes": 0}}),
            json!({"bar": 1, "beat": 1, "voicing": {"min_notes": 4, "max_notes": 3}}),
            json!({"bar": 1, "beat": 1,
                "voicing": {"required_pitch_classes": [0, 4, 7], "max_notes": 2}}),
        ] {
            assert!(
                assessment(event.clone()).validate(Some("4/4")).is_err(),
                "{event}"
            );
        }
    }

    #[test]
    fn improvisation_stands_alone_or_joins_a_prescribed_part() {
        let parse = |value| serde_json::from_value::<Assessment>(value).unwrap();
        // Unrestricted improvisation needs neither bars nor a meter.
        let free = json!({"improvisation": {}});
        parse(free.clone()).validate(None).unwrap();
        assert_eq!(serde_json::to_value(parse(free.clone())).unwrap(), free);

        let over_chords = json!({
            "bars": 1,
            "events": [{"bar": 1, "beat": 1.0, "duration_beats": 2.0, "hand": "left",
                "pitch_classes": [0, 4, 7]}],
            "improvisation": {"hand": "right", "pitch_classes": [0, 2, 4, 7, 9], "lowest_pitch": 60}
        });
        parse(over_chords.clone()).validate(Some("4/4")).unwrap();
        assert_eq!(
            serde_json::to_value(parse(over_chords.clone())).unwrap(),
            over_chords
        );
        for improvisation in [
            json!({"pitch_classes": [14]}),
            json!({"lowest_pitch": 80, "highest_pitch": 60}),
        ] {
            let assessment = parse(json!({"improvisation": improvisation}));
            assert!(assessment.validate(None).is_err());
        }
        let mut unmeasured = parse(over_chords);
        unmeasured.bars = None;
        assert!(unmeasured.validate(Some("4/4")).is_err());
    }
}
