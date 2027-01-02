//! Turns one take into measurements.
use std::collections::{BTreeMap, BTreeSet};

use pianissimo_domain::{Assessment, Exercise, Hands, Improvisation, TakeMetadata};

use crate::{
    align::{align, median, Alignment, Match},
    dynamics::{dynamics, Group},
    performance::{class_name, note_name, Note, Performance},
    report::*,
    score::{Moment, Score, Tempo},
};

/// A pulse that moves by this many beats was interrupted.
const BREAK_BEATS: f64 = 0.5;
/// How much more the held reading of repeated chords has to explain.
const CLEARLY_BETTER: f64 = 0.05;
/// Share of the shorter note that has to move for another rhythm. Swing moves a third.
const RHYTHM_CHANGE: f64 = 0.3;
/// Intervals to each side that define the pulse around an interval.
const NEIGHBOURS: usize = 4;
/// Rest that separates two phrases. Counts seconds when there is no beat.
const PHRASE_REST_BEATS: f64 = 1.5;
/// Largest difference between hands that are meant to sound at once. The first step
/// for `hands_together` in the benchmark uses the same limit.
const HANDS_TOGETHER_MS: u16 = 60;
/// Closer than a triplet or a sixteenth, so meant to be together.
const NEARLY_TOGETHER_BEATS: f64 = 0.2;
/// Keys on either side of an estimated split that both hands may reach.
const SHARED_KEYS: u8 = 7;
const POSITIONS_SHOWN: usize = 48;
const BREAKS_SHOWN: usize = 24;
/// Notes struck this close together count as one onset.
const TOGETHER_US: f64 = 40_000.0;

pub fn take(metadata: &TakeMetadata, performance: &Performance) -> TakeReport {
    let exercise = metadata.exercise.as_ref();
    // A whole-exercise rubric can count the supplied hand as missing. Only
    // apply it to an unaccompanied take.
    let assessment = exercise
        .filter(|_| metadata.reference.is_empty())
        .and_then(|exercise| exercise.assessment.as_ref());
    let mut score =
        exercise.and_then(|exercise| Score::new(assessment?, exercise.meter.as_deref()?));
    let improvisation = assessment.and_then(|assessment| assessment.improvisation.as_ref());
    let notes: Vec<&Note> = performance.notes.iter().collect();

    let mut prescribed = None;
    let mut unavailable = (!metadata.reference.is_empty()).then(|| {
        "The take includes reference playback. See the per-window reference measurements.".into()
    });
    let mut free = improvisation.map(|_| notes.clone());
    let mut played = None;
    let mut groups = Vec::new();
    if let (Some(exercise), Some(assessment), Some(score)) = (exercise, assessment, &mut score) {
        let metronome = metadata
            .metronome_at_start
            .as_ref()
            .map(|reading| &reading.state);
        let tempo = Tempo::new(exercise, metronome);
        let hands = HandSplit::new(assessment, &notes);
        // The events decide about notes near an estimated split.
        let (own, other): (Vec<_>, Vec<_>) = notes
            .iter()
            .partition(|note| hands.prescribed(note) || hands.unsure(note));
        let welcome = |note: &Note| {
            hands.unsure(note)
                && (!hands.prescribed(note)
                    || improvisation.is_some_and(|limits| allows(limits, note)))
        };
        let expected_beat = tempo.target_bpm.map(|bpm| tempo.beat_us(f64::from(bpm)));
        let mut reading = align(score, &own, expected_beat, welcome);
        let mut held = None;
        if let Some(variant) = score.held() {
            let other = align(&variant, &own, expected_beat, welcome);
            let explains = |reading: &Result<Alignment, _>| {
                reading
                    .as_ref()
                    .map_or(0.0, |alignment| alignment.explains())
            };
            if explains(&other) > explains(&reading) + CLEARLY_BETTER {
                held = Some(std::mem::replace(score, variant));
                reading = other;
            }
        }
        match reading {
            Ok(mut alignment) => {
                return_spare_notes(&mut alignment, score, &own, &hands);
                // Beyond the outermost note of the chords, it was the other hand.
                let used = alignment.matches.iter().flat_map(|found| &found.notes);
                let edge = hands.estimate(used.map(|index| own[*index]));
                let beyond = |note: &Note| {
                    edge.is_some_and(|edge| (note.pitch > edge) == hands.prescribed_low)
                };
                let (chosen, extra): (Vec<_>, Vec<_>) = alignment
                    .extra
                    .iter()
                    .map(|index| own[*index])
                    .partition(|note| welcome(note) || beyond(note));
                if improvisation.is_some() {
                    let mut chosen: Vec<_> = other.into_iter().chain(chosen).collect();
                    chosen.sort_by(|a, b| a.onset_us.total_cmp(&b.onset_us));
                    free = Some(chosen);
                }
                let comparison = Comparison {
                    exercise,
                    assessment,
                    score,
                    tempo,
                    performance,
                    notes: &own,
                    alignment: &alignment,
                    written: held.as_ref(),
                    click: self::metronome(metadata).bpm.map(f64::from),
                };
                prescribed = Some(comparison.report(&extra, &hands));
                groups = comparison.groups();
                played = Some((comparison.chord_changes(), alignment));
            }
            Err(reason) => unavailable = Some(reason),
        }
    }
    let beats = played
        .as_ref()
        .zip(score.as_ref())
        .map(|((_, alignment), score)| Beats { score, alignment })
        .filter(|beats| beats.alignment.matches.len() >= MOMENTS_FOR_TEMPO);
    match &free {
        Some(free) => groups.extend(struck_together(free, improvising_hand(assessment))),
        None if prescribed.is_none() => groups = struck_together(&notes, None),
        None => {}
    }
    TakeReport {
        take_id: metadata.take_id.clone(),
        take_number: metadata.take_number,
        recording_started_at: metadata.recording_started_at.clone(),
        duration_seconds: tenths(performance.elapsed_us / 1e6),
        student_comments: metadata.student_comments.clone(),
        completed_repetitions: metadata.completed_repetitions,
        metronome: metronome(metadata),
        playing: playing(&notes),
        dynamics: dynamics(groups),
        pedal: pedal(performance, played.as_ref().map(|(changes, _)| changes)),
        prescribed,
        prescribed_unavailable: unavailable,
        reference: crate::reference::measure(metadata, performance),
        improvisation: improvisation
            .zip(free)
            .map(|(limits, notes)| improvised(limits, &notes, beats)),
    }
}

/// The hand that improvises, if the lesson says so or leaves only one.
fn improvising_hand(assessment: Option<&Assessment>) -> Option<Hands> {
    let assessment = assessment?;
    let all = |hand| {
        let mut events = assessment.events.iter();
        !assessment.events.is_empty() && events.all(|event| event.hand == Some(hand))
    };
    match assessment.improvisation.as_ref()?.hand {
        Some(Hands::Both) => None,
        None if all(Hands::Left) => Some(Hands::Right),
        None if all(Hands::Right) => Some(Hands::Left),
        hand => hand,
    }
}

fn struck_together<'a>(notes: &[&'a Note], hand: Option<Hands>) -> Vec<Group<'a>> {
    let mut groups: Vec<Group> = Vec::new();
    let mut last = f64::NEG_INFINITY;
    for note in notes {
        match groups.last_mut() {
            Some(group) if note.onset_us - last <= TOGETHER_US => group.notes.push(note),
            _ => groups.push(Group {
                notes: vec![note],
                hand,
                place: None,
            }),
        }
        last = note.onset_us;
    }
    for group in &mut groups {
        group.notes.sort_by_key(|note| note.pitch);
    }
    groups
}

/// Which keys belong to the prescribed part when the other hand improvises.
struct HandSplit {
    /// First key above the lower hand.
    split: Option<u8>,
    prescribed_low: bool,
    estimated: bool,
    /// One hand has the prescribed part and the other improvises.
    separate: bool,
}

impl HandSplit {
    fn new(assessment: &Assessment, notes: &[&Note]) -> Self {
        let mut hands = Self {
            split: None,
            prescribed_low: true,
            estimated: false,
            separate: false,
        };
        let Some(improvisation) = &assessment.improvisation else {
            return hands;
        };
        let all = |hand| {
            assessment
                .events
                .iter()
                .all(|event| event.hand == Some(hand))
        };
        hands.prescribed_low = match improvisation.hand {
            Some(Hands::Right) | None if all(Hands::Left) => true,
            Some(Hands::Left) | None if all(Hands::Right) => false,
            _ => return hands,
        };
        hands.separate = true;
        let voicings = assessment.events.iter().map(|event| event.voicing.as_ref());
        // Prefer limits the lesson states over a guess from the playing.
        let stated = if hands.prescribed_low {
            let highest = voicings.map(|voicing| voicing?.highest_pitch);
            let highest = highest.collect::<Option<Vec<_>>>();
            improvisation
                .lowest_pitch
                .or(highest.and_then(|pitches| pitches.into_iter().max()?.checked_add(1)))
        } else {
            let lowest = voicings.map(|voicing| voicing?.lowest_pitch);
            let lowest = lowest.collect::<Option<Vec<_>>>();
            improvisation
                .highest_pitch
                .and_then(|pitch| pitch.checked_add(1))
                .or(lowest.and_then(|pitches| pitches.into_iter().min()))
        };
        hands.split = stated.or_else(|| {
            hands.estimated = true;
            estimate_split(notes)
        });
        hands.estimated &= hands.split.is_some();
        hands
    }

    /// Whether the improvising hand could have played a note of the prescribed part.
    fn unsure(&self, note: &Note) -> bool {
        self.split
            .is_none_or(|split| self.estimated && note.pitch.abs_diff(split) <= SHARED_KEYS)
    }

    /// Whether the events have to settle which hand played a note, because the lesson
    /// gives no range. The pitches may not show two hands at all when they are close.
    fn open(&self) -> bool {
        self.estimated || (self.separate && self.split.is_none())
    }

    /// Highest key of the lower hand, going by the notes the events took.
    fn estimate<'a>(&self, prescribed: impl Iterator<Item = &'a Note>) -> Option<u8> {
        let pitches = prescribed.map(|note| note.pitch);
        match self.prescribed_low {
            _ if !self.open() => None,
            true => pitches.max(),
            false => pitches.min()?.checked_sub(1),
        }
    }

    fn prescribed(&self, note: &Note) -> bool {
        self.split
            .is_none_or(|split| (note.pitch < split) == self.prescribed_low)
    }
}

/// Gives notes near an estimated split back to the improvising hand, unless the
/// chord they were taken for needs them. A melody note is likelier there than a
/// chord with more notes than prescribed.
fn return_spare_notes(
    alignment: &mut Alignment,
    score: &Score,
    notes: &[&Note],
    hands: &HandSplit,
) {
    for found in &mut alignment.matches {
        let moment = score.moment(found.index);
        // The outermost note is the likeliest melody.
        let mut outermost = found.notes.clone();
        outermost.sort_by_key(|index| notes[*index].pitch);
        if hands.prescribed_low {
            outermost.reverse();
        }
        for index in outermost {
            if !(hands.open() && hands.unsure(notes[index])) {
                continue;
            }
            let place = found.notes.iter().position(|other| *other == index);
            let others = found.notes.iter().filter(|other| **other != index);
            let others: Vec<_> = others.map(|other| notes[*other]).collect();
            if !others.is_empty() && moment.fit(&others).missing.len() <= found.fit.missing.len() {
                if let Some(place) = place {
                    found.notes.remove(place);
                    found.hands.remove(place);
                }
                alignment.extra.push(index);
                let onsets = others.iter().map(|note| note.onset_us);
                found.at = onsets.fold(f64::INFINITY, f64::min);
            }
        }
    }
    alignment.extra.sort_unstable();
}

/// Separates two hands where their pitches form two distinct groups, and
/// otherwise takes everything for one hand.
fn estimate_split(notes: &[&Note]) -> Option<u8> {
    let mut pitches: Vec<f64> = notes.iter().map(|note| f64::from(note.pitch)).collect();
    pitches.sort_by(f64::total_cmp);
    let count = pitches.len() as f64;
    let total: f64 = pitches.iter().sum();
    let mean = total / count;
    let variance = pitches
        .iter()
        .map(|pitch| (pitch - mean).powi(2))
        .sum::<f64>()
        / count;
    let mut best = None;
    let mut most = 0.0;
    let mut below = 0.0;
    for index in 1..pitches.len() {
        below += pitches[index - 1];
        if pitches[index] == pitches[index - 1] {
            continue;
        }
        let share = index as f64 / count;
        let distance = (total - below) / (count - index as f64) - below / index as f64;
        let between = share * (1.0 - share) * distance * distance;
        if between > most {
            most = between;
            best = (distance >= 10.0 && between >= 0.6 * variance).then_some(pitches[index] as u8);
        }
    }
    best
}

fn allows(limits: &Improvisation, note: &Note) -> bool {
    let range = limits.lowest_pitch.unwrap_or(0)..=limits.highest_pitch.unwrap_or(127);
    range.contains(&note.pitch)
        && (limits.pitch_classes.is_empty() || limits.pitch_classes.contains(&(note.pitch % 12)))
}

/// One interval between moments that were both played.
struct Interval {
    /// Index of the later match.
    to: usize,
    beats: f64,
    /// Difference from the pulse around it.
    error_us: f64,
    /// Whether nothing expected was missed in between.
    adjacent: bool,
    between_repetitions: bool,
    broken: bool,
    local_beat_us: f64,
}

impl Interval {
    /// Whether the interval should have kept the pulse. A pause between
    /// repetitions is a choice.
    fn is_arrival(&self) -> bool {
        !(self.broken && self.between_repetitions)
    }
}

/// Fewer moments than this say nothing about a tempo.
const MOMENTS_FOR_TEMPO: usize = 3;

struct Comparison<'a, 'n> {
    exercise: &'a Exercise,
    assessment: &'a Assessment,
    score: &'a Score,
    tempo: Tempo,
    performance: &'a Performance,
    notes: &'a [&'n Note],
    alignment: &'a Alignment,
    /// The lesson's score, when `score` is the one with repeated chords held.
    written: Option<&'a Score>,
    /// Tempo of the metronome if it ran throughout.
    click: Option<f64>,
}

impl<'n> Comparison<'_, 'n> {
    fn matches(&self) -> &[Match] {
        &self.alignment.matches
    }

    fn notes<'b>(&'b self, found: &'b Match) -> impl Iterator<Item = &'n Note> + use<'b, 'n> {
        found.notes.iter().map(|index| self.notes[*index])
    }

    fn position(&self, found: &Match) -> f64 {
        self.score.position(found.index)
    }

    fn intervals(&self) -> Vec<Interval> {
        let count = self.score.moments.len();
        let beats: Vec<(f64, f64)> = self
            .matches()
            .windows(2)
            .map(|pair| {
                let beats = self.position(&pair[1]) - self.position(&pair[0]);
                (beats, (pair[1].at - pair[0].at) / beats)
            })
            .collect();
        (0..beats.len())
            .map(|index| {
                // Leaves out the interval itself, which would hide part of its error.
                let end = beats.len().min(index + NEIGHBOURS + 1);
                let nearby = (index.saturating_sub(NEIGHBOURS)..end).filter(|near| *near != index);
                let nearby = nearby.map(|near| beats[near].1).collect();
                let local_beat_us = median(nearby).unwrap_or(self.alignment.beat_us);
                let (from, to) = (&self.matches()[index], &self.matches()[index + 1]);
                let (beats, beat) = beats[index];
                let error_us = (beat - local_beat_us) * beats;
                Interval {
                    to: index + 1,
                    beats,
                    error_us,
                    adjacent: to.index == from.index + 1,
                    between_repetitions: to.index / count > from.index / count,
                    broken: error_us.abs() >= BREAK_BEATS * local_beat_us,
                    local_beat_us,
                }
            })
            .collect()
    }

    fn report(&self, extra: &[&Note], hands: &HandSplit) -> Prescribed {
        let intervals = self.intervals();
        let count = self.score.moments.len();
        let first = self.matches().first().map_or(0, |found| found.index);
        let last = self.matches().last().map_or(0, |found| found.index);
        let mut played: BTreeMap<usize, &Match> = BTreeMap::new();
        for found in self.matches() {
            played.insert(found.index, found);
        }
        // What is left out around a pause was not reached, rather than missed. An
        // optional moment that wasn't played wasn't expected either.
        let unfinished: BTreeSet<usize> = intervals
            .iter()
            .filter(|interval| interval.broken && interval.between_repetitions)
            .flat_map(|interval| {
                self.matches()[interval.to - 1].index + 1..self.matches()[interval.to].index
            })
            .collect();
        let expected = |index: &usize| {
            played.contains_key(index)
                || !(unfinished.contains(index) || self.score.moment(*index).optional())
        };
        let moments: Vec<usize> = (first..=last).filter(expected).collect();
        let exact = moments
            .iter()
            .filter(|index| played.get(index).is_some_and(|found| as_prescribed(found)))
            .count();
        let agreement: f64 = moments
            .iter()
            .filter_map(|index| {
                let found = played.get(index)?;
                let correct = 2.0 * found.notes.len() as f64;
                let wrong = (found.fit.missing.len() + found.unexpected.len()) as f64;
                Some(correct / (correct + wrong).max(1.0))
            })
            .sum::<f64>()
            / moments.len().max(1) as f64;
        let (positions, positions_omitted) = self.positions(&played, &moments, &intervals);
        let spreads = self.matches().iter().filter_map(|found| self.spread(found));
        let held = (0..self.matches().len()).filter_map(|index| self.held(index, &intervals));
        let gaps = intervals.iter().filter_map(|interval| self.gap(interval));
        let velocities: Vec<_> = self.matches().iter().flat_map(|m| self.notes(m)).collect();
        Prescribed {
            agreement: (agreement * 100.0).round() / 100.0,
            repeated_chords_held: self.written.is_some(),
            played_differently: self.differences(&intervals, &played),
            moments_expected: moments.len(),
            moments_as_prescribed: exact,
            moments_with_other_notes: played.len() - exact,
            moments_missed: moments.len() - played.len(),
            moments_not_reached: unfinished
                .iter()
                .filter(|index| !self.score.moment(**index).optional())
                .count(),
            extra_notes: tally(extra.iter().map(|note| note_name(note.pitch))),
            tempo: self.tempo(&intervals),
            pulse: self.pulse(&intervals),
            median_chord_spread_ms: millis(median(spreads.collect())),
            hands_apart: self.hands_apart(),
            median_held_percent: whole(median(held.collect())),
            median_gap_ms: millis(median(gaps.collect())),
            velocity: velocity(&velocities),
            repetitions: (first / count..=last / count)
                .map(|number| self.repetition(number, &played))
                .collect(),
            positions,
            positions_omitted,
            estimated_hand_split: hands
                .estimate(self.matches().iter().flat_map(|found| self.notes(found)))
                .map(note_name),
        }
    }

    fn tempo(&self, intervals: &[Interval]) -> TempoReport {
        let median_bpm = (self.matches().len() >= MOMENTS_FOR_TEMPO)
            .then(|| self.tempo.bpm(self.alignment.beat_us));
        let target = self.exercise.tempo.map(f64::from);
        let steady: Vec<f64> = intervals
            .iter()
            .filter(|interval| !interval.broken)
            .map(|interval| interval.local_beat_us + interval.error_us / interval.beats)
            .collect();
        let third = steady.len() / 3;
        let change = (third >= 2).then(|| {
            let early = median(steady[..third].to_vec());
            let late = median(steady[steady.len() - third..].to_vec());
            early
                .zip(late)
                .map(|(early, late)| (early / late - 1.0) * 100.0)
        });
        TempoReport {
            target_bpm: self.exercise.tempo,
            median_bpm: median_bpm.map(tenths),
            difference_percent: median_bpm
                .zip(target)
                .map(|(bpm, target)| tenths((bpm / target - 1.0) * 100.0)),
            tolerance_percent: self.assessment.tempo_tolerance_percent,
            change_percent: change.flatten().map(tenths),
        }
    }

    fn pulse(&self, intervals: &[Interval]) -> Pulse {
        let count = self.score.moments.len();
        let steady = intervals.iter().filter(|interval| !interval.broken);
        let mut breaks: Vec<_> = intervals
            .iter()
            .filter(|interval| interval.broken)
            .filter_map(|interval| {
                let (from, to) = (
                    &self.matches()[interval.to - 1],
                    &self.matches()[interval.to],
                );
                // After an unfinished repetition, the next one was due right away.
                let due = if interval.between_repetitions {
                    self.score.position(from.index + 1) - self.position(from)
                } else {
                    interval.beats
                };
                let extra_beats = (to.at - from.at) / interval.local_beat_us - due;
                // Leaving out the last note to go straight on doesn't disturb the pulse.
                (extra_beats.abs() >= BREAK_BEATS).then(|| Break {
                    repetition: to.index / count + 1,
                    before: self.place(to.index),
                    extra_beats: tenths(extra_beats),
                    between_repetitions: interval.between_repetitions,
                })
            })
            .collect();
        let breaks_omitted = breaks.len().saturating_sub(BREAKS_SHOWN);
        breaks.truncate(BREAKS_SHOWN);

        let mut deviations = Vec::new();
        let mut freedom = 0;
        let mut stretch: Vec<(f64, f64)> = Vec::new();
        for (index, found) in self.matches().iter().enumerate() {
            if index > 0 && intervals[index - 1].broken {
                add_deviations(&stretch, &mut deviations, &mut freedom);
                stretch.clear();
            }
            stretch.push((self.position(found), found.at));
        }
        add_deviations(&stretch, &mut deviations, &mut freedom);
        let squares: f64 = deviations
            .iter()
            .map(|deviation| deviation * deviation)
            .sum();
        let within = self.assessment.onset_tolerance_ms.and_then(|tolerance| {
            let tolerance = f64::from(tolerance) * 1000.0;
            let arrivals: Vec<_> = intervals.iter().filter(|i| i.is_arrival()).collect();
            let within = arrivals.iter().filter(|i| i.error_us.abs() <= tolerance);
            percent(within.count(), arrivals.len())
        });
        Pulse {
            median_interval_error_ms: millis(median(
                steady.map(|interval| interval.error_us.abs()).collect(),
            )),
            mean_interval_error_percent: self.mean_error(intervals),
            grid_deviation_ms: millis((freedom > 0).then(|| (squares / freedom as f64).sqrt())),
            onset_tolerance_ms: self.assessment.onset_tolerance_ms,
            within_tolerance_percent: within,
            breaks,
            breaks_omitted,
        }
    }

    fn repetition(&self, number: usize, played: &BTreeMap<usize, &Match>) -> Repetition {
        let count = self.score.moments.len();
        let range = number * count..(number + 1) * count;
        let found: Vec<_> = played
            .range(range.clone())
            .map(|(_, found)| *found)
            .collect();
        let points: Vec<_> = found.iter().map(|m| (self.position(m), m.at)).collect();
        Repetition {
            number: number + 1,
            starts_at_seconds: tenths(found.first().map_or(0.0, |found| found.at) / 1e6),
            moments_in_full: range
                .filter(|index| played.contains_key(index) || !self.score.moment(*index).optional())
                .count(),
            moments_played: found.len(),
            moments_as_prescribed: found.iter().filter(|found| as_prescribed(found)).count(),
            bpm: (points.len() >= MOMENTS_FOR_TEMPO)
                .then(|| tenths(self.tempo.bpm(line(&points).1)))
                .filter(|bpm| bpm.is_finite()),
        }
    }

    fn positions(
        &self,
        played: &BTreeMap<usize, &Match>,
        moments: &[usize],
        intervals: &[Interval],
    ) -> (Vec<Position>, usize) {
        let count = self.score.moments.len();
        let mut positions: Vec<(f64, usize, Position)> = (0..count)
            .filter_map(|place| {
                let moment = &self.score.moments[place];
                let times: Vec<_> = moments
                    .iter()
                    .filter(|index| *index % count == place)
                    .collect();
                let found: Vec<_> = times.iter().filter_map(|index| played.get(index)).collect();
                let expected = times.len();
                if expected == 0 {
                    return None;
                }
                let here = |index: usize| self.matches()[index].index % count == place;
                let arrivals: Vec<f64> = intervals
                    .iter()
                    .filter(|interval| here(interval.to) && interval.adjacent)
                    .filter(|interval| interval.is_arrival())
                    .map(|interval| interval.error_us)
                    .collect();
                let gaps = intervals.iter().filter(|interval| here(interval.to));
                let held = (0..self.matches().len()).filter(|index| here(*index));
                let notes: Vec<_> = found.iter().flat_map(|found| self.notes(found)).collect();
                let exact = found.iter().filter(|found| as_prescribed(found)).count();
                let arrival = median(arrivals.clone());
                // Ranks places for a long score. Errors count like half a beat late.
                let weight = 2.0 * (expected - exact) as f64 / expected as f64
                    + 2.0 * arrival.unwrap_or(0.0).abs() / self.alignment.beat_us;
                let worst = arrivals
                    .into_iter()
                    .max_by(|a, b| a.abs().total_cmp(&b.abs()));
                let position = Position {
                    at: self.place(place),
                    chord: moment.label(),
                    times_expected: expected,
                    times_as_prescribed: exact,
                    times_missed: expected - found.len(),
                    missing_notes: tally(found.iter().flat_map(|m| m.fit.missing.iter().cloned())),
                    other_notes: tally(found.iter().flat_map(|found| {
                        let unexpected = found.unexpected.iter();
                        unexpected.map(|index| note_name(self.notes[*index].pitch))
                    })),
                    voicing_limits_broken: tally(
                        found.iter().flat_map(|m| m.fit.voicing.iter().cloned()),
                    ),
                    played: tally(found.iter().map(|found| self.voicing(found))),
                    median_arrival_error_ms: millis(arrival),
                    worst_arrival_error_ms: millis(worst),
                    median_gap_before_ms: millis(median(
                        gaps.filter_map(|interval| self.gap(interval)).collect(),
                    )),
                    median_spread_ms: millis(median(
                        found
                            .iter()
                            .filter_map(|found| self.spread(found))
                            .collect(),
                    )),
                    median_held_percent: whole(median(
                        held.filter_map(|index| self.held(index, intervals))
                            .collect(),
                    )),
                    mean_velocity: velocity(&notes).map(|velocity| velocity.mean.round() as i64),
                    note_velocities: note_velocities(&notes),
                };
                Some((weight, place, position))
            })
            .collect();
        let omitted = positions.len().saturating_sub(POSITIONS_SHOWN);
        if omitted > 0 {
            positions.sort_by(|a, b| b.0.total_cmp(&a.0));
            positions.truncate(POSITIONS_SHOWN);
            positions.sort_by_key(|(_, place, _)| *place);
        }
        (
            positions
                .into_iter()
                .map(|(.., position)| position)
                .collect(),
            omitted,
        )
    }

    fn place(&self, index: usize) -> String {
        place(self.score, index)
    }

    /// What was consistently played in another way than written.
    fn differences(
        &self,
        intervals: &[Interval],
        played: &BTreeMap<usize, &Match>,
    ) -> Vec<Difference> {
        let mut differences = Vec::new();
        differences.extend(self.held_chords());
        differences.extend(self.note_values());
        differences.extend(self.rhythms(intervals));
        differences.extend(self.joined_repetitions());
        differences.extend(self.restarts(played));
        differences
    }

    fn held_chords(&self) -> Option<Difference> {
        let written = self.written?;
        let longest = |score: &Score, moment: &Moment| {
            let same = score
                .moments
                .iter()
                .find(|other| other.position == moment.position);
            let chords = same?
                .events
                .iter()
                .filter(|event| event.pitches.len().max(event.pitch_classes.len()) > 1);
            chords
                .filter_map(|event| event.duration_beats)
                .reduce(f64::max)
        };
        let lengths =
            |moment: &Moment| Some((longest(written, moment)?, longest(self.score, moment)?));
        let held =
            |index: usize| lengths(self.score.moment(index)).filter(|(short, long)| short < long);
        let times = self
            .matches()
            .iter()
            .filter(|found| held(found.index).is_some())
            .count();
        let mut lengths: Vec<_> = (0..self.score.moments.len()).filter_map(held).collect();
        lengths.dedup();
        let [(short, long)] = lengths[..] else {
            return Some(Difference {
                kind: DifferenceKind::HeldChords,
                at: Vec::new(),
                written: "chords struck again".into(),
                played: "chords struck once and held".into(),
                times,
                out_of: times,
            });
        };
        Some(Difference {
            kind: DifferenceKind::HeldChords,
            at: Vec::new(),
            written: format!("{}, each chord struck again", self.note_value(short)),
            played: format!("{}, each chord struck once and held", self.note_value(long)),
            times,
            out_of: times,
        })
    }

    /// Only the metronome tells a longer note from a slower tempo.
    fn note_values(&self) -> Option<Difference> {
        let click = self.click?;
        let ratio = click / self.tempo.bpm(self.alignment.beat_us);
        let factor = [0.5, 2.0]
            .into_iter()
            .find(|factor| (ratio / factor - 1.0).abs() < 0.08)?;
        let moments = self.matches().len();
        Some(Difference {
            kind: DifferenceKind::NoteValues,
            at: Vec::new(),
            written: format!("the note values as written, with the metronome at {click}"),
            played: if factor > 1.0 {
                "every note twice as long".into()
            } else {
                "every note half as long".into()
            },
            times: moments,
            out_of: moments,
        })
    }

    /// Finds pairs of intervals where one gives time to the other in most
    /// repetitions. A hesitation makes one longer and leaves the other alone.
    fn rhythms(&self, intervals: &[Interval]) -> Vec<Difference> {
        type Pair = ((f64, f64), (f64, f64));
        let mut places: BTreeMap<usize, Vec<Pair>> = BTreeMap::new();
        let kept = |interval: &Interval| interval.adjacent && !interval.between_repetitions;
        for pair in intervals.windows(2).filter(|pair| pair.iter().all(kept)) {
            let beat = (pair[0].local_beat_us + pair[1].local_beat_us) / 2.0;
            let length = |interval: &Interval| {
                interval.beats
                    * (1.0 + interval.error_us / (interval.beats * interval.local_beat_us))
                    * interval.local_beat_us
                    / beat
            };
            let place = self.matches()[pair[0].to].index % self.score.moments.len();
            let written = (pair[0].beats, pair[1].beats);
            let played = (length(&pair[0]), length(&pair[1]));
            places.entry(place).or_default().push((written, played));
        }
        let mut found: Vec<Difference> = Vec::new();
        for (place, pairs) in places {
            let written = pairs[0].0;
            let enough = RHYTHM_CHANGE * written.0.min(written.1);
            let shifts: Vec<f64> = pairs
                .iter()
                .map(|(_, played)| played.0 - written.0)
                .collect();
            let later = median(shifts.clone()).unwrap_or(0.0) > 0.0;
            let traded = pairs.iter().zip(&shifts).filter(|((_, played), shift)| {
                let rest = (played.0 + played.1 - written.0 - written.1).abs();
                shift.abs() >= enough && (**shift > 0.0) == later && rest <= shift.abs() / 2.0
            });
            let traded: Vec<_> = traded.map(|((_, played), _)| *played).collect();
            if traded.len() < 2 || 3 * traded.len() < 2 * pairs.len() {
                continue;
            }
            let middle = |value: fn(&(f64, f64)) -> f64| {
                tenths(median(traded.iter().map(value).collect()).unwrap_or(0.0))
            };
            let written = format!("{} and {} beats", written.0, written.1);
            let played = format!("about {} and {} beats", middle(|p| p.0), middle(|p| p.1));
            let at = self.place(place);
            let same = found
                .iter_mut()
                .find(|other| other.written == written && other.played == played);
            if let Some(other) = same {
                other.at.push(at);
                other.times += traded.len();
                other.out_of += pairs.len();
                continue;
            }
            found.push(Difference {
                kind: DifferenceKind::Rhythm,
                at: vec![at],
                written,
                played,
                times: traded.len(),
                out_of: pairs.len(),
            });
        }
        found
    }

    fn joined_repetitions(&self) -> Option<Difference> {
        let count = self.score.moments.len();
        let (first, last) = (self.score.moments.first()?, self.score.moments.last()?);
        if count < 3 || first.label() != last.label() {
            return None;
        }
        let pairs = self.matches().windows(2);
        let borders = pairs.filter(|pair| pair[0].index / count < pair[1].index / count);
        let ending = self.score.length - last.position;
        let (mut times, mut out_of) = (0, 0);
        for pair in borders {
            out_of += 1;
            let left_out = pair[1].index - pair[0].index == 2;
            let next = pair[0].index + 1;
            let shared = next % count == 0 || next % count == count - 1;
            // Otherwise the pulse went on, and one of the notes was just missed.
            let beats = (pair[1].at - pair[0].at) / self.alignment.beat_us;
            let straight_on =
                beats < self.position(&pair[1]) - self.position(&pair[0]) - ending / 2.0;
            times += usize::from(left_out && shared && straight_on);
        }
        (times > 0).then(|| Difference {
            kind: DifferenceKind::JoinedRepetitions,
            at: Vec::new(),
            written: format!(
                "each time ends on {0} and starts again on {0}",
                first.label().unwrap_or_default()
            ),
            played: "one note for both, straight on".into(),
            times,
            out_of,
        })
    }

    fn restarts(&self, played: &BTreeMap<usize, &Match>) -> Option<Difference> {
        let count = self.score.moments.len();
        let last = self.matches().last()?.index / count;
        // Right after the previous note, it was the other hand coming late.
        let late_hand = |index: &usize| {
            let before = played.range(..index).next_back();
            before.is_some_and(|(_, before)| {
                played[index].at - before.at < 0.5 * self.alignment.beat_us
            })
        };
        let started: Vec<Vec<usize>> = (0..last)
            .map(|number| played.range(number * count..(number + 1) * count))
            .map(|moments| moments.map(|(index, _)| *index).collect())
            .filter(|moments: &Vec<_>| !moments.is_empty())
            .collect();
        let soon = |moments: &&Vec<usize>| {
            moments[0].is_multiple_of(count)
                && !late_hand(&moments[0])
                && moments.iter().all(|index| index % count * 4 < count)
        };
        let times = started.iter().filter(soon).count();
        (times > 0 && count >= 4).then(|| Difference {
            kind: DifferenceKind::Restart,
            at: Vec::new(),
            written: "straight through".into(),
            played: "stopped soon after starting, and started again".into(),
            times,
            out_of: started.len() + 1,
        })
    }

    /// Name of a length in beats, such as `half notes`.
    fn note_value(&self, beats: f64) -> String {
        let meter = self.exercise.meter.as_deref();
        let unit = meter.and_then(|meter| meter.split_once('/')?.1.parse::<f64>().ok());
        let whole = beats / unit.unwrap_or(4.0);
        let names = [
            (1.0, "whole notes"),
            (0.75, "dotted half notes"),
            (0.5, "half notes"),
            (0.375, "dotted quarter notes"),
            (0.25, "quarter notes"),
            (0.1875, "dotted eighth notes"),
            (0.125, "eighth notes"),
            (0.0625, "sixteenth notes"),
        ];
        let name = names
            .iter()
            .find(|(length, _)| (length - whole).abs() < 1e-6);
        name.map_or(format!("{beats} beats"), |(_, name)| (*name).into())
    }

    /// Mean size of the interval errors, in percent of each interval.
    fn mean_error(&self, intervals: &[Interval]) -> Option<f64> {
        let errors: Vec<f64> = intervals
            .iter()
            .filter(|interval| interval.is_arrival())
            .map(|interval| {
                let length = interval.beats * interval.local_beat_us;
                // A single stop shouldn't outweigh everything else.
                100.0 * (interval.error_us.abs() / length).min(0.5)
            })
            .collect();
        (!errors.is_empty()).then(|| tenths(errors.iter().sum::<f64>() / errors.len() as f64))
    }

    fn hands_apart(&self) -> Option<HandsApart> {
        let differences: Vec<f64> = self
            .matches()
            .iter()
            .filter_map(|found| {
                let first = |hand| {
                    let notes = self.notes(found).zip(&found.hands);
                    let own = notes.filter(|(_, own)| **own == Some(hand));
                    own.map(|(note, _)| note.onset_us).reduce(f64::min)
                };
                Some(first(Hands::Right)? - first(Hands::Left)?)
            })
            .collect();
        let sizes = differences.iter().map(|difference| difference.abs());
        Some(HandsApart {
            typical_ms: millis(median(sizes.collect()))?,
            median_right_after_left_ms: millis(median(differences))?,
        })
    }

    /// The notes of each hand at each moment.
    fn groups(&self) -> Vec<Group<'n>> {
        let mut groups = Vec::new();
        for found in self.matches() {
            for hand in [Some(Hands::Left), Some(Hands::Right), None] {
                let mut notes: Vec<_> = self
                    .notes(found)
                    .zip(&found.hands)
                    .filter(|(_, own)| own.filter(|own| *own != Hands::Both) == hand)
                    .map(|(note, _)| note)
                    .collect();
                notes.sort_by_key(|note| note.pitch);
                groups.push(Group {
                    notes,
                    hand,
                    place: Some((
                        found.index / self.score.moments.len() + 1,
                        self.place(found.index),
                    )),
                });
            }
        }
        groups
    }

    fn by_pitch(&self, found: &Match) -> Vec<&Note> {
        let mut notes: Vec<_> = self.notes(found).collect();
        notes.sort_by_key(|note| note.pitch);
        notes
    }

    fn voicing(&self, found: &Match) -> String {
        let notes = self.by_pitch(found);
        let names: Vec<_> = notes.iter().map(|note| note_name(note.pitch)).collect();
        names.join(" ")
    }

    fn spread(&self, found: &Match) -> Option<f64> {
        let last = self
            .notes(found)
            .map(|note| note.onset_us)
            .reduce(f64::max)?;
        (found.notes.len() > 1).then_some(last - found.at)
    }

    fn held(&self, index: usize, intervals: &[Interval]) -> Option<f64> {
        let found = &self.matches()[index];
        let beats = self.score.moment(found.index).duration()?;
        let near = intervals.get(index).or(intervals.last());
        let beat = near.map_or(self.alignment.beat_us, |interval| interval.local_beat_us);
        let lengths = self.notes(found).filter(|note| !note.cut_short);
        let held = median(
            lengths
                .map(|note| note.release_us - note.onset_us)
                .collect(),
        )?;
        Some(held / (beats * beat) * 100.0)
    }

    /// Silence between a moment and the one its sound should reach.
    fn gap(&self, interval: &Interval) -> Option<f64> {
        let (from, to) = (
            &self.matches()[interval.to - 1],
            &self.matches()[interval.to],
        );
        let reaches = self.score.moment(from.index).duration()? + 1e-6 >= interval.beats;
        let end = self
            .notes(from)
            .map(|note| self.performance.sounding_end(note))
            .reduce(f64::max)?;
        (reaches && !interval.broken).then_some(to.at - end)
    }

    /// Whether the damper blurred each change to different notes.
    fn chord_changes(&self) -> Vec<bool> {
        let classes = |found: &Match| -> BTreeSet<u8> {
            self.notes(found).map(|note| note.pitch % 12).collect()
        };
        self.matches()
            .windows(2)
            .filter(|pair| !pair[0].notes.is_empty() && !pair[1].notes.is_empty())
            .filter(|pair| classes(&pair[0]) != classes(&pair[1]))
            .map(|pair| {
                let settled = pair[1].at + (0.4 * (pair[1].at - pair[0].at)).min(400_000.0);
                let released = self.notes(&pair[0]).map(|note| note.release_us);
                let released = released.fold(f64::INFINITY, f64::min);
                self.performance
                    .damper
                    .iter()
                    .any(|(start, end)| *start <= released.min(pair[1].at) && *end >= settled)
            })
            .collect()
    }
}

/// Bar and beat of a moment, such as `2.3`.
fn place(score: &Score, index: usize) -> String {
    let moment = score.moment(index);
    format!("{}.{}", moment.bar, moment.beat)
}

fn as_prescribed(found: &Match) -> bool {
    found.fit.missing.is_empty() && found.fit.voicing.is_empty() && found.unexpected.is_empty()
}

/// Intercept and slope of the least-squares line through the points.
fn line(points: &[(f64, f64)]) -> (f64, f64) {
    let count = points.len() as f64;
    let x = points.iter().map(|(x, _)| x).sum::<f64>() / count;
    let y = points.iter().map(|(_, y)| y).sum::<f64>() / count;
    let covariance: f64 = points.iter().map(|(px, py)| (px - x) * (py - y)).sum();
    let variance: f64 = points.iter().map(|(px, _)| (px - x).powi(2)).sum();
    let slope = covariance / variance;
    (y - slope * x, slope)
}

fn add_deviations(stretch: &[(f64, f64)], deviations: &mut Vec<f64>, freedom: &mut usize) {
    // Fewer points say too little about whether they are even.
    if stretch.len() < 4 {
        return;
    }
    let (start, slope) = line(stretch);
    deviations.extend(stretch.iter().map(|(x, y)| y - (start + slope * x)));
    *freedom += stretch.len() - 2;
}

/// Beat positions between and around the moments that were played.
struct Beats<'a> {
    score: &'a Score,
    alignment: &'a Alignment,
}

impl Beats<'_> {
    fn position(&self, at: f64) -> Option<f64> {
        let matches = &self.alignment.matches;
        let beat = self.alignment.beat_us;
        let next = matches.partition_point(|found| found.at <= at);
        let known = |index: usize| (matches[index].at, self.score.position(matches[index].index));
        match next {
            0 => {
                let (start, position) = known(0);
                (start - at <= beat).then(|| position - (start - at) / beat)
            }
            _ if next == matches.len() => {
                let (end, position) = known(next - 1);
                (at - end <= self.score.length * beat).then(|| position + (at - end) / beat)
            }
            _ => {
                let ((start, from), (end, to)) = (known(next - 1), known(next));
                // A pause has no beats to place a note on.
                let steady = (end - start - (to - from) * beat).abs() < BREAK_BEATS * beat;
                steady.then(|| from + (to - from) * (at - start) / (end - start))
            }
        }
    }
}

/// Whether the chosen notes start together with the prescribed ones.
fn with_prescribed(beats: &Beats, chosen: &[&Note]) -> WithPrescribed {
    let Beats { score, alignment } = beats;
    let limit = f64::from(HANDS_TOGETHER_MS) * 1000.0;
    let near = limit.max(NEARLY_TOGETHER_BEATS * alignment.beat_us);
    let count = score.moments.len();
    let (mut together, mut nearly) = (0, 0);
    let (mut differences, mut waits) = (Vec::new(), Vec::new());
    let mut places: BTreeMap<usize, TogetherAt> = BTreeMap::new();
    for (index, found) in alignment.matches.iter().enumerate() {
        let place = places
            .entry(found.index % count)
            .or_insert_with(|| TogetherAt {
                at: place(score, found.index),
                moments: 0,
                together: 0,
            });
        place.moments += 1;
        let after = chosen.partition_point(|note| note.onset_us < found.at);
        let next = chosen.get(after).map(|note| note.onset_us - found.at);
        let previous = after.checked_sub(1).map(|i| chosen[i].onset_us - found.at);
        let closest = [previous, next].into_iter().flatten();
        let closest = closest.min_by(|a, b| a.abs().total_cmp(&b.abs()));
        match closest.filter(|difference| difference.abs() <= near) {
            Some(difference) => {
                let landed = difference.abs() <= limit;
                together += usize::from(landed);
                nearly += usize::from(!landed);
                place.together += usize::from(landed);
                differences.push(difference);
            }
            None => {
                let following = alignment.matches.get(index + 1);
                // The last moment lasts until the repetition would start again.
                let end = following.map_or(score.length * alignment.beat_us, |following| {
                    following.at - near - found.at
                });
                waits.extend(next.filter(|wait| *wait < end));
            }
        }
    }
    let moments = alignment.matches.len();
    let sizes = differences.iter().map(|difference| difference.abs());
    let positions_omitted = places.len().saturating_sub(POSITIONS_SHOWN);
    WithPrescribed {
        moments,
        together,
        within_ms: HANDS_TOGETHER_MS,
        nearly_together: nearly,
        later: waits.len(),
        without: moments - together - nearly - waits.len(),
        typical_ms: millis(median(sizes.collect())),
        median_after_ms: millis(median(differences)),
        median_wait_beats: median(waits).map(|wait| tenths(wait / alignment.beat_us)),
        positions: places.into_values().take(POSITIONS_SHOWN).collect(),
        positions_omitted,
    }
}

fn improvised(limits: &Improvisation, notes: &[&Note], beats: Option<Beats>) -> Improvised {
    let beat_us = beats.as_ref().map(|beats| beats.alignment.beat_us);
    let lengths = notes.iter().filter(|note| !note.cut_short);
    let lengths: Vec<_> = lengths
        .map(|note| note.release_us - note.onset_us)
        .collect();
    let span = notes
        .first()
        .zip(notes.last())
        .map(|(a, b)| b.onset_us - a.onset_us);
    let positions = beats.as_ref().map(|beats| {
        notes
            .iter()
            .filter_map(|note| beats.position(note.onset_us))
    });
    let placement = positions.and_then(|positions| {
        let mut counts = [0; 4];
        for position in positions {
            // From 0 on the beat to a half in the middle between beats.
            let distance = (position - position.round()).abs();
            counts[match distance {
                d if d < 1.0 / 8.0 => 0,
                d if d > 5.0 / 12.0 => 1,
                d if d > 1.0 / 4.0 => 2,
                _ => 3,
            }] += 1;
        }
        let total = counts.iter().sum();
        Some(Placement {
            on_beat_percent: percent(counts[0], total)?,
            halfway_percent: percent(counts[1], total)?,
            thirds_percent: percent(counts[2], total)?,
            elsewhere_percent: percent(counts[3], total)?,
        })
    });
    let melody = notes
        .windows(2)
        .filter(|pair| pair[1].onset_us - pair[0].onset_us > TOGETHER_US);
    let leaps: Vec<_> = melody
        .map(|pair| f64::from(pair[1].pitch.abs_diff(pair[0].pitch)))
        .collect();
    Improvised {
        notes: notes.len(),
        lowest: lowest(notes),
        highest: highest(notes),
        distinct_pitches: notes
            .iter()
            .map(|note| note.pitch)
            .collect::<BTreeSet<_>>()
            .len(),
        note_names: notes.iter().fold(BTreeMap::new(), |mut names, note| {
            *names.entry(class_name(note.pitch)).or_default() += 1;
            names
        }),
        outside_limits: tally(
            notes
                .iter()
                .filter(|note| !allows(limits, note))
                .map(|note| note_name(note.pitch)),
        ),
        velocity: velocity(notes),
        notes_per_beat: beat_us
            .zip(span)
            .filter(|(_, span)| *span > 0.0)
            .map(|(beat, span)| tenths((notes.len() - 1) as f64 / (span / beat))),
        median_note_length_beats: beat_us
            .zip(median(lengths))
            .map(|(beat, length)| tenths(length / beat)),
        placement,
        with_prescribed: beats.as_ref().map(|beats| with_prescribed(beats, notes)),
        phrases: phrases(notes, PHRASE_REST_BEATS * beat_us.unwrap_or(1e6)),
        median_melodic_interval_semitones: whole(median(leaps.clone())),
        largest_melodic_interval_semitones: whole(leaps.into_iter().reduce(f64::max)),
    }
}

fn phrases(notes: &[&Note], rest_us: f64) -> Option<Phrases> {
    let mut end = notes.first()?.onset_us;
    let (start, mut resting) = (end, 0.0);
    let mut sizes = vec![0.0];
    for note in notes {
        let rest = (note.onset_us - end).max(0.0);
        resting += rest;
        if rest >= rest_us {
            sizes.push(0.0);
        }
        *sizes.last_mut()? += 1.0;
        end = end.max(note.release_us);
    }
    Some(Phrases {
        count: sizes.len(),
        median_notes: whole(median(sizes))?,
        rest_percent: (resting / (end - start).max(1.0) * 100.0).round() as i64,
    })
}

fn metronome(metadata: &TakeMetadata) -> MetronomeUse {
    let start = metadata
        .metronome_at_start
        .as_ref()
        .map(|reading| &reading.state);
    let states: Vec<_> = std::iter::once(start)
        .chain(
            metadata
                .metronome_changes
                .iter()
                .map(|change| change.state.as_ref()),
        )
        .collect();
    let known: Option<Vec<_>> = states.iter().copied().collect();
    let running = match &known {
        None => "unknown",
        Some(states) if states.iter().all(|state| !state.running) => "off",
        Some(states) => {
            let same = |state: &&pianissimo_domain::Metronome| {
                state.running && state.bpm == states[0].bpm && state.beat == states[0].beat
            };
            if states.iter().all(same) {
                "on"
            } else {
                "changed"
            }
        }
    };
    let steady = start.filter(|_| running == "on");
    MetronomeUse {
        running,
        bpm: steady.map(|state| state.bpm),
        tempo_unit: steady.map(|state| state.tempo_unit.clone()),
    }
}

fn playing(notes: &[&Note]) -> Playing {
    let mut onsets: Vec<f64> = Vec::new();
    for note in notes {
        if onsets
            .last()
            .is_none_or(|last| note.onset_us - last > TOGETHER_US)
        {
            onsets.push(note.onset_us);
        }
    }
    let intervals: Vec<f64> = onsets.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let (mean, deviation) = spread_of(&intervals);
    Playing {
        notes: notes.len(),
        lowest: lowest(notes),
        highest: highest(notes),
        velocity: velocity(notes),
        median_onset_interval_ms: millis(median(intervals.clone())),
        onset_interval_variation_percent: (intervals.len() >= 3)
            .then(|| tenths(deviation / mean * 100.0)),
    }
}

fn pedal(performance: &Performance, changes: Option<&Vec<bool>>) -> Pedal {
    let down: f64 = performance
        .damper
        .iter()
        .map(|(start, end)| end - start)
        .sum();
    Pedal {
        damper_presses: performance.damper.len(),
        damper_down_percent: tenths(down / performance.elapsed_us.max(1.0) * 100.0),
        chord_changes: changes.map(Vec::len),
        held_through_chord_changes: changes
            .map(|changes| changes.iter().filter(|blurred| **blurred).count()),
    }
}

fn lowest(notes: &[&Note]) -> Option<String> {
    notes.iter().map(|note| note.pitch).min().map(note_name)
}

fn highest(notes: &[&Note]) -> Option<String> {
    notes.iter().map(|note| note.pitch).max().map(note_name)
}

fn spread_of(values: &[f64]) -> (f64, f64) {
    let count = values.len().max(1) as f64;
    let mean = values.iter().sum::<f64>() / count;
    let variance = values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / count;
    (mean, variance.sqrt())
}

fn velocity(notes: &[&Note]) -> Option<Velocity> {
    let values: Vec<_> = notes.iter().map(|note| f64::from(note.velocity)).collect();
    let (mean, deviation) = spread_of(&values);
    (!values.is_empty()).then(|| Velocity {
        mean: tenths(mean),
        deviation: tenths(deviation),
    })
}

fn note_velocities(notes: &[&Note]) -> BTreeMap<String, i64> {
    let mut by_name: BTreeMap<String, Vec<&Note>> = BTreeMap::new();
    for note in notes {
        by_name.entry(note_name(note.pitch)).or_default().push(note);
    }
    by_name
        .into_iter()
        .filter_map(|(name, notes)| Some((name, velocity(&notes)?.mean.round() as i64)))
        .collect()
}

fn tally(names: impl Iterator<Item = String>) -> BTreeMap<String, usize> {
    names.fold(BTreeMap::new(), |mut counts, name| {
        *counts.entry(name).or_default() += 1;
        counts
    })
}

fn percent(part: usize, whole: usize) -> Option<i64> {
    (whole > 0).then(|| (part as f64 / whole as f64 * 100.0).round() as i64)
}

fn whole(value: Option<f64>) -> Option<i64> {
    value.map(|value| value.round() as i64)
}

fn millis(microseconds: Option<f64>) -> Option<i64> {
    whole(microseconds.map(|value| value / 1000.0))
}
