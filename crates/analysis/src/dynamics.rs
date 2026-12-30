//! Loudness between the hands, within a chord, and of notes that stand out.
//!
//! All of it compares the playing with itself. Whether a difference was meant is
//! for the student to say.
use std::collections::BTreeMap;

use pianissimo_domain::Hands;

use crate::{
    align::median,
    performance::{note_name, Note},
    report::{tenths, ChordBalance, Dynamics, HandBalance, Standout},
};

/// Notes that one hand strikes together.
pub struct Group<'a> {
    /// From low to high.
    pub notes: Vec<&'a Note>,
    pub hand: Option<Hands>,
    /// Repetition, and bar and beat, of a prescribed moment.
    pub place: Option<(usize, String)>,
}

/// Notes to each side that define how loud the playing is around a note.
const NEIGHBOURS: usize = 6;
/// Smallest difference in velocity worth pointing out.
const NOTICEABLE: f64 = 10.0;
/// Multiple of the usual variation that makes a note stand out.
const UNUSUAL: f64 = 3.0;
const STANDOUTS_SHOWN: usize = 12;
/// A chord struck this much later still counts as under the melody note.
const TOGETHER_US: f64 = 60_000.0;
/// Older chords have faded too far to compare with.
const FADED_US: f64 = 4e6;

impl Group<'_> {
    fn at(&self) -> f64 {
        let onsets = self.notes.iter().map(|note| note.onset_us);
        onsets.fold(f64::INFINITY, f64::min)
    }

    fn mean(&self) -> f64 {
        self.notes.iter().map(|note| velocity(note)).sum::<f64>() / self.notes.len() as f64
    }
}

fn velocity(note: &Note) -> f64 {
    f64::from(note.velocity)
}

pub fn dynamics(mut groups: Vec<Group>) -> Dynamics {
    groups.retain(|group| !group.notes.is_empty());
    groups.sort_by(|a, b| a.at().total_cmp(&b.at()));
    let mut standouts = Vec::new();
    let mut chord_balance = Vec::new();
    for hand in [Some(Hands::Left), Some(Hands::Right), None] {
        let own: Vec<_> = groups.iter().filter(|group| group.hand == hand).collect();
        add_standouts(&own, &mut standouts);
        // Without a hand or a place, notes that coincide needn't be one chord.
        let chords: Vec<_> = own
            .into_iter()
            .filter(|group| group.notes.len() > 1 && (hand.is_some() || group.place.is_some()))
            .collect();
        chord_balance.extend(balance(hand, &chords));
    }
    let standouts_omitted = standouts.len().saturating_sub(STANDOUTS_SHOWN);
    standouts.sort_by(|a, b| difference(b).total_cmp(&difference(a)));
    standouts.truncate(STANDOUTS_SHOWN);
    standouts.sort_by(|a, b| a.at_seconds.total_cmp(&b.at_seconds));
    Dynamics {
        hands: hands(&groups),
        chord_balance,
        standouts,
        standouts_omitted,
    }
}

fn difference(standout: &Standout) -> f64 {
    (standout.velocity - standout.usual).abs()
}

fn standout(group: &Group, notes: &[&Note], velocity: f64, usual: f64) -> Standout {
    let names: Vec<_> = notes.iter().map(|note| note_name(note.pitch)).collect();
    Standout {
        at_seconds: tenths(group.at() / 1e6),
        repetition: group.place.as_ref().map(|(repetition, _)| *repetition),
        at: group.place.as_ref().map(|(_, place)| place.clone()),
        hand: group.hand,
        notes: names.join(" "),
        velocity: tenths(velocity),
        usual: tenths(usual),
    }
}

/// How far a value has to be from the usual one, given all such differences.
fn limit(differences: &[f64]) -> f64 {
    let sizes = differences.iter().map(|difference| difference.abs());
    // The median size of normally distributed errors is about 1/1.48 of their
    // standard deviation, and a few outliers don't change it.
    let usual = 1.48 * median(sizes.collect()).unwrap_or(0.0);
    (UNUSUAL * usual).max(NOTICEABLE)
}

/// How much louder each place of a chord usually is than the chord's median, by
/// the number of notes. A finger that is always louder is no surprise.
fn habits(groups: &[&Group]) -> BTreeMap<(usize, usize), f64> {
    let mut offsets: BTreeMap<(usize, usize), Vec<f64>> = BTreeMap::new();
    for group in groups.iter().filter(|group| group.notes.len() > 1) {
        let middle = median(group.notes.iter().map(|note| velocity(note)).collect());
        for (place, note) in group.notes.iter().enumerate() {
            offsets
                .entry((group.notes.len(), place))
                .or_default()
                .push(velocity(note) - middle.unwrap_or_default());
        }
    }
    offsets
        .into_iter()
        .filter(|(_, offsets)| offsets.len() > NEIGHBOURS)
        .filter_map(|(place, offsets)| Some((place, median(offsets)?)))
        .collect()
}

/// Finds chords and single notes that differ from what the same hand plays around
/// them, and notes that differ from the rest of their chord.
fn add_standouts(groups: &[&Group], standouts: &mut Vec<Standout>) {
    if groups.len() <= NEIGHBOURS {
        return;
    }
    let habits = habits(groups);
    let habit = |group: &Group, place| habits.get(&(group.notes.len(), place)).copied();
    // The median keeps one odd note from changing the level of its chord.
    let levels: Vec<f64> = groups
        .iter()
        .map(|group| {
            let notes = group.notes.iter().enumerate();
            let level = notes.map(|(i, note)| velocity(note) - habit(group, i).unwrap_or(0.0));
            median(level.collect()).unwrap_or_default()
        })
        .collect();

    let usual: Vec<f64> = (0..levels.len())
        .map(|index| {
            let end = levels.len().min(index + NEIGHBOURS + 1);
            let nearby = (index.saturating_sub(NEIGHBOURS)..end).filter(|other| *other != index);
            median(nearby.map(|other| levels[other]).collect()).unwrap_or(levels[index])
        })
        .collect();
    let differences: Vec<_> = levels.iter().zip(&usual).map(|(a, b)| a - b).collect();
    let most = limit(&differences);
    for (index, group) in groups.iter().enumerate() {
        if differences[index].abs() >= most {
            standouts.push(standout(group, &group.notes, levels[index], usual[index]));
        }
    }

    let mut notes = Vec::new();
    let mut variation = Vec::new();
    for (group, level) in groups.iter().zip(levels) {
        let first = notes.len();
        for (place, note) in group.notes.iter().enumerate() {
            if let Some(habit) = habit(group, place) {
                notes.push((*group, *note, level + habit));
            }
        }
        let difference = |(_, note, usual): &(_, &Note, f64)| velocity(note) - usual;
        let mut own: Vec<f64> = notes[first..].iter().map(difference).collect();
        own.sort_by(|a, b| a.abs().total_cmp(&b.abs()));
        // The note that sets the level can't differ from it, and would make the
        // variation look smaller than it is.
        variation.extend(own.into_iter().skip(1));
    }
    let most = limit(&variation);
    for (group, note, usual) in notes {
        if (velocity(note) - usual).abs() >= most {
            standouts.push(standout(group, &[note], velocity(note), usual));
        }
    }
}

fn balance(hand: Option<Hands>, chords: &[&Group]) -> Option<ChordBalance> {
    let mean = |values: Vec<f64>| {
        (!values.is_empty()).then(|| tenths(values.iter().sum::<f64>() / values.len() as f64))
    };
    let inner = |chord: &Group| {
        let inner = &chord.notes[1..chord.notes.len() - 1];
        inner.iter().map(|note| velocity(note)).collect::<Vec<_>>()
    };
    let mut loudest = BTreeMap::from([("lowest", 0), ("inner", 0), ("highest", 0)]);
    for chord in chords {
        let (low, high) = (
            velocity(chord.notes[0]),
            velocity(chord.notes[chord.notes.len() - 1]),
        );
        let middle = inner(chord).into_iter().fold(0.0, f64::max);
        let most = low.max(middle).max(high);
        let places = [("lowest", low), ("inner", middle), ("highest", high)];
        let mut places = places.iter().filter(|(_, velocity)| *velocity == most);
        // Equally loud notes leave no loudest one.
        if let (Some((place, _)), None) = (places.next(), places.next()) {
            *loudest.entry(*place).or_default() += 1;
        }
    }
    Some(ChordBalance {
        hand,
        chords: chords.len(),
        lowest: mean(
            chords
                .iter()
                .map(|chord| velocity(chord.notes[0]))
                .collect(),
        )?,
        inner: mean(chords.iter().flat_map(|chord| inner(chord)).collect()),
        highest: mean(
            chords
                .iter()
                .map(|c| velocity(c.notes[c.notes.len() - 1]))
                .collect(),
        )?,
        loudest,
    })
}

fn hands(groups: &[Group]) -> Option<HandBalance> {
    let of = |hand| groups.iter().filter(move |group| group.hand == Some(hand));
    let mean = |hand| {
        let notes: Vec<_> = of(hand).flat_map(|group| &group.notes).collect();
        let total: f64 = notes.iter().map(|note| velocity(note)).sum();
        (!notes.is_empty()).then(|| tenths(total / notes.len() as f64))
    };
    let over_left: Vec<f64> = of(Hands::Right)
        .flat_map(|group| &group.notes)
        .filter_map(|note| {
            let under = of(Hands::Left)
                .take_while(|left| left.at() <= note.onset_us + TOGETHER_US)
                .last()
                .filter(|left| note.onset_us - left.at() <= FADED_US)?;
            Some(velocity(note) - under.mean())
        })
        .collect();
    let softer = over_left
        .iter()
        .filter(|difference| **difference < 0.0)
        .count();
    Some(HandBalance {
        left_mean: mean(Hands::Left)?,
        right_mean: mean(Hands::Right)?,
        right_softer_percent: (!over_left.is_empty())
            .then(|| (100.0 * softer as f64 / over_left.len() as f64).round() as i64),
        median_right_over_left: median(over_left).map(tenths),
    })
}
