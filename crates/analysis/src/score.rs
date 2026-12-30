//! Expected events as a sequence of moments, and how well notes fit each one.
use pianissimo_domain::{
    Assessment, Exercise, ExpectedEvent, Hands, Metronome, PitchMatch, Voicing,
};

use crate::performance::{class_name, note_name, Note};

/// Widest reach of one hand, used to tell its notes from the other hand's.
const HAND_SPAN: u8 = 14;

/// Everything expected to start at one position of a repetition.
#[derive(Debug, Clone, PartialEq)]
pub struct Moment {
    pub bar: u16,
    pub beat: f64,
    /// Beats from the start of the repetition.
    pub position: f64,
    pub events: Vec<ExpectedEvent>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    pub moments: Vec<Moment>,
    /// Length of one repetition in beats.
    pub length: f64,
}

impl Score {
    /// `None` when the exercise prescribes no events.
    pub fn new(assessment: &Assessment, meter: &str) -> Option<Self> {
        let beats = f64::from(meter.split_once('/')?.0.parse::<u8>().ok()?);
        let bars = f64::from(assessment.bars?);
        let mut events = assessment.events.clone();
        events.sort_by(|a, b| a.bar.cmp(&b.bar).then(a.beat.total_cmp(&b.beat)));
        let mut moments: Vec<Moment> = Vec::new();
        for event in events {
            match moments.last_mut() {
                Some(moment) if moment.bar == event.bar && moment.beat == event.beat => {
                    moment.events.push(event);
                }
                _ => moments.push(Moment {
                    bar: event.bar,
                    beat: event.beat,
                    position: f64::from(event.bar - 1) * beats + event.beat - 1.0,
                    events: vec![event],
                }),
            }
        }
        for moment in &mut moments {
            // Notes with a fixed pitch go first, so that a chord with free voicing
            // can't claim them. The left hand then takes its notes from below.
            moment.events.sort_by_key(|event| {
                let fixed = !event.pitches.is_empty()
                    && event.pitch_match.unwrap_or(PitchMatch::Exact) == PitchMatch::Exact;
                let hand = match event.hand {
                    Some(Hands::Left) => 0,
                    Some(Hands::Right) => 1,
                    _ => 2,
                };
                (!fixed, hand)
            });
        }
        (!moments.is_empty()).then_some(Self {
            moments,
            length: bars * beats,
        })
    }

    /// The same score with each repeated chord held rather than struck again, if it
    /// has any. Many players do that, and it still is the prescribed harmony.
    pub fn held(&self) -> Option<Self> {
        let chord = |event: &ExpectedEvent| {
            let mut chord = event.clone();
            (chord.bar, chord.beat, chord.duration_beats) = (0, 0.0, None);
            chord
        };
        let mut moments: Vec<Moment> = Vec::new();
        let mut changed = false;
        for mut moment in self.moments.iter().cloned() {
            moment.events.retain(|event| {
                if event.pitches.len().max(event.pitch_classes.len()) < 2 {
                    return true;
                }
                let earlier = moments.iter_mut().flat_map(|earlier| {
                    let position = earlier.position;
                    earlier
                        .events
                        .iter_mut()
                        .map(move |event| (position, event))
                });
                let same = earlier.into_iter().find(|(position, earlier)| {
                    let end = earlier.duration_beats.map(|beats| position + beats);
                    end.is_some_and(|end| (end - moment.position).abs() < 1e-6)
                        && chord(earlier) == chord(event)
                });
                let Some((_, same)) = same else { return true };
                same.duration_beats = same
                    .duration_beats
                    .zip(event.duration_beats)
                    .map(|(a, b)| a + b);
                changed = true;
                false
            });
            if !moment.events.is_empty() {
                moments.push(moment);
            }
        }
        changed.then_some(Self {
            moments,
            length: self.length,
        })
    }

    /// Beats from the start of the first repetition.
    pub fn position(&self, index: usize) -> f64 {
        let count = self.moments.len();
        self.moments[index % count].position + self.length * (index / count) as f64
    }

    pub fn moment(&self, index: usize) -> &Moment {
        &self.moments[index % self.moments.len()]
    }
}

impl Moment {
    /// The chord labels, or the prescribed notes when there are none.
    pub fn label(&self) -> Option<String> {
        let labels: Vec<_> = self
            .events
            .iter()
            .filter_map(|event| {
                event.chord.clone().or_else(|| {
                    let names: Vec<_> = event.pitches.iter().map(|p| note_name(*p)).collect();
                    (!names.is_empty()).then(|| names.join(" "))
                })
            })
            .collect();
        (!labels.is_empty()).then(|| labels.join(" + "))
    }

    pub fn optional(&self) -> bool {
        self.events.iter().all(|event| event.optional)
    }

    pub fn duration(&self) -> Option<f64> {
        let durations = self.events.iter().filter_map(|event| event.duration_beats);
        durations.reduce(f64::max)
    }

    pub fn fit(&self, notes: &[&Note]) -> Fit {
        let mut free = vec![true; notes.len()];
        let mut fit = Fit::default();
        for event in &self.events {
            let available: Vec<_> = (0..notes.len()).filter(|index| free[*index]).collect();
            let best = wants(event)
                .iter()
                .map(|want| want.choose(event, notes, &available))
                .max_by(|a, b| a.quality(0).total_cmp(&b.quality(0)));
            let best = best.unwrap_or_default();
            if best.used.is_empty() && event.optional {
                continue;
            }
            for index in &best.used {
                free[*index] = false;
            }
            fit.hands
                .extend(std::iter::repeat_n(event.hand, best.used.len()));
            fit.used.extend(best.used);
            fit.missing.extend(best.missing);
            fit.voicing.extend(best.voicing);
        }
        fit.unused = (0..notes.len()).filter(|index| free[*index]).collect();
        fit
    }
}

/// How a group of notes answers the events of one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fit {
    /// Indices of the notes that belong to an event.
    pub used: Vec<usize>,
    /// The hand that each of those notes is prescribed for.
    pub hands: Vec<Option<Hands>>,
    pub unused: Vec<usize>,
    /// Names of the prescribed notes that weren't played.
    pub missing: Vec<String>,
    /// Voicing constraints the notes break.
    pub voicing: Vec<String>,
}

impl Fit {
    /// From 0 for no agreement to 1 for exactly the prescribed notes.
    pub fn quality(&self, unexpected: usize) -> f64 {
        let used = 2.0 * self.used.len() as f64;
        let total = used + (self.missing.len() + unexpected) as f64;
        if total == 0.0 {
            0.0
        } else {
            used / total
        }
    }
}

/// One complete way to satisfy an event.
enum Want {
    Pitches(Vec<u8>),
    Classes {
        required: Vec<u8>,
        /// `None` accepts every note name.
        acceptable: Option<Vec<u8>>,
    },
}

fn classes(pitches: &[u8]) -> Vec<u8> {
    let mut classes: Vec<_> = pitches.iter().map(|pitch| pitch % 12).collect();
    classes.sort_unstable();
    classes.dedup();
    classes
}

fn wants(event: &ExpectedEvent) -> Vec<Want> {
    if event.pitches.is_empty() {
        let voicing = event.voicing.as_ref();
        return vec![Want::Classes {
            required: voicing.map_or_else(Vec::new, |v| v.required_pitch_classes.clone()),
            acceptable: (!event.pitch_classes.is_empty()).then(|| event.pitch_classes.clone()),
        }];
    }
    let voicings = std::iter::once(&event.pitches).chain(&event.alternative_voicings);
    match event.pitch_match.unwrap_or(PitchMatch::Exact) {
        PitchMatch::Exact => voicings.cloned().map(Want::Pitches).collect(),
        PitchMatch::PitchClasses => voicings
            .map(|pitches| Want::Classes {
                required: classes(pitches),
                acceptable: Some(classes(pitches)),
            })
            .collect(),
        PitchMatch::AnyOctave => voicings
            .flat_map(|pitches| {
                (-10..=10).filter_map(|octaves| {
                    pitches
                        .iter()
                        .map(|p| u8::try_from(i16::from(*p) + 12 * octaves).ok())
                        .collect::<Option<Vec<_>>>()
                        .filter(|pitches| pitches.iter().all(|pitch| *pitch < 128))
                })
            })
            .map(Want::Pitches)
            .collect(),
    }
}

impl Want {
    fn choose(&self, event: &ExpectedEvent, notes: &[&Note], available: &[usize]) -> Fit {
        let mut fit = Fit::default();
        let unlimited = Voicing::default();
        let voicing = event.voicing.as_ref().unwrap_or(&unlimited);
        match self {
            Self::Pitches(pitches) => {
                for pitch in pitches {
                    let found = available
                        .iter()
                        .find(|index| notes[**index].pitch == *pitch && !fit.used.contains(index));
                    match found {
                        Some(index) => fit.used.push(*index),
                        None => fit.missing.push(note_name(*pitch)),
                    }
                }
            }
            Self::Classes {
                required,
                acceptable,
            } => {
                let range =
                    voicing.lowest_pitch.unwrap_or(0)..=voicing.highest_pitch.unwrap_or(127);
                let mut candidates: Vec<_> = available
                    .iter()
                    .copied()
                    .filter(|index| {
                        let pitch = notes[*index].pitch;
                        range.contains(&pitch)
                            && acceptable
                                .as_ref()
                                .is_none_or(|classes| classes.contains(&(pitch % 12)))
                    })
                    .collect();
                candidates.sort_by_key(|index| notes[*index].pitch);
                if event.hand == Some(Hands::Right) {
                    candidates.reverse();
                }
                // One hand can't reach further, so the rest is someone else's.
                if let (Some(first), Some(Hands::Left | Hands::Right)) =
                    (candidates.first().copied(), event.hand)
                {
                    let first = notes[first].pitch;
                    candidates.retain(|index| notes[*index].pitch.abs_diff(first) <= HAND_SPAN);
                }
                for class in required {
                    let found = candidates
                        .iter()
                        .position(|i| notes[*i].pitch % 12 == *class);
                    match found {
                        Some(position) => fit.used.push(candidates.remove(position)),
                        None => fit.missing.push(class_name(*class).into()),
                    }
                }
                let most = usize::from(voicing.max_notes.unwrap_or(u8::MAX));
                let room = most.saturating_sub(fit.used.len());
                fit.used.extend(candidates.into_iter().take(room));
                let fewest = usize::from(voicing.min_notes.unwrap_or(1));
                for _ in fit.used.len() + fit.missing.len()..fewest {
                    fit.missing.push("any".into());
                }
            }
        }
        let mut pitches: Vec<_> = fit.used.iter().map(|index| notes[*index].pitch).collect();
        pitches.sort_unstable();
        if let (Some(lowest), Some(highest)) = (pitches.first(), pitches.last()) {
            if let Some(bass) = voicing
                .bass_pitch_class
                .filter(|class| *class != lowest % 12)
            {
                fit.voicing.push(format!(
                    "{} in the bass, not {}",
                    class_name(*lowest),
                    class_name(bass)
                ));
            }
            if voicing
                .max_span_semitones
                .is_some_and(|most| highest - lowest > most)
            {
                fit.voicing
                    .push(format!("spans {} semitones", highest - lowest));
            }
        }
        fit
    }
}

/// How the exercise counts time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tempo {
    /// Beats of the meter's lower number in one beat of the tempo.
    pub beats_per_tempo_beat: f64,
    pub target_bpm: Option<u16>,
}

impl Tempo {
    /// `metronome` settles meters for which the FP-10 has no fixed convention.
    pub fn new(exercise: &Exercise, metronome: Option<&Metronome>) -> Self {
        let unit = |name: &str| match name {
            "half" => Some(0.5),
            "dotted-quarter" => Some(0.375),
            "quarter" => Some(0.25),
            "eighth" => Some(0.125),
            _ => None,
        };
        let meter = exercise.meter.as_deref();
        let (beats, lower) = meter
            .and_then(|meter| meter.split_once('/'))
            .and_then(|(beats, unit)| Some((beats.parse::<u8>().ok()?, unit.parse::<u8>().ok()?)))
            .unwrap_or((4, 4));
        let length = match (beats, lower) {
            (_, 2) => Some(0.5),
            (_, 4) => Some(0.25),
            (3, 8) => Some(0.125),
            (6 | 9 | 12, 8) => Some(0.375),
            _ => metronome
                .filter(|metronome| Some(metronome.beat.as_str()) == meter)
                .and_then(|metronome| unit(&metronome.tempo_unit)),
        };
        Self {
            beats_per_tempo_beat: length.map_or(1.0, |length| length * f64::from(lower)),
            target_bpm: exercise.tempo,
        }
    }

    pub fn beat_us(&self, bpm: f64) -> f64 {
        60e6 / bpm / self.beats_per_tempo_beat
    }

    pub fn bpm(&self, beat_us: f64) -> f64 {
        60e6 / beat_us / self.beats_per_tempo_beat
    }
}
