//! Matches what was played to the prescribed events, whatever the tempo, number of
//! repetitions, pauses, and slips. The result is the most plausible reading rather
//! than a certainty: a skipped beat and a long hesitation can sound the same.
use pianissimo_domain::Hands;

use crate::{
    performance::Note,
    score::{Fit, Score},
};

/// Moments paired with the clusters that play them, in order.
type Path = Vec<(usize, usize)>;

/// Notes that start together.
struct Cluster {
    at: f64,
    notes: Vec<usize>,
}

/// One prescribed moment that was played.
#[derive(Debug, Clone)]
pub struct Match {
    /// Counts moments from the start of the first repetition.
    pub index: usize,
    /// Onset of the first note that belongs to the moment.
    pub at: f64,
    /// Indices into the notes given to `align`.
    pub notes: Vec<usize>,
    /// The hand that each of those notes is prescribed for.
    pub hands: Vec<Option<Hands>>,
    /// Played with this moment but not part of it.
    pub unexpected: Vec<usize>,
    pub fit: Fit,
}

#[derive(Debug, Clone)]
pub struct Alignment {
    pub matches: Vec<Match>,
    /// Notes away from every moment.
    pub extra: Vec<usize>,
    /// Typical length of a beat.
    pub beat_us: f64,
}

impl Alignment {
    /// From 0 to 1, how much of the score was played and of the playing is in the score.
    pub fn explains(&self) -> f64 {
        let (Some(first), Some(last)) = (self.matches.first(), self.matches.last()) else {
            return 0.0;
        };
        let moments = self.matches.len() as f64 / (last.index - first.index + 1) as f64;
        let notes: usize = self.matches.iter().map(|found| found.notes.len()).sum();
        moments * notes as f64 / (notes + self.extra.len()).max(1) as f64
    }
}

// Every exact, punctual moment earns 1. The costs decide between readings of a slip.
const MISSED: f64 = 0.3;
const EXTRA: f64 = 0.3;
/// Improvised notes that happen to agree with part of a chord, taken for that chord.
const UNCONVINCING: f64 = -0.5;
/// Unrelated playing in one gap, however long.
const MANY_EXTRA: f64 = 0.9;
/// The pulse was lost before this moment.
const LOST: f64 = 1.0;
/// A pause before a new repetition is normal.
const RESTART: f64 = 0.15;
/// A new repetition without finishing the last.
const ABANDONED: f64 = 0.6;
/// Change of an interval, as a natural logarithm, that costs as much as losing the pulse.
const LOOSE: f64 = 0.35;
const NOTHING_PRESCRIBED: &str = "no notes that could belong to the prescribed events";
const SKIPPED_MOMENTS: usize = 6;
const SKIPPED_CLUSTERS: usize = 16;
const LARGEST_TABLE: usize = 4_000_000;
/// Clusters used to choose between tempos.
const TEMPO_SAMPLE: usize = 256;

/// `expected_beat` is the beat the exercise asks for. `welcome` tells which notes
/// the exercise leaves to the student.
pub fn align(
    score: &Score,
    notes: &[&Note],
    expected_beat: Option<f64>,
    welcome: impl Fn(&Note) -> bool,
) -> Result<Alignment, String> {
    if notes.is_empty() {
        return Err(NOTHING_PRESCRIBED.into());
    }
    let welcome: Vec<bool> = notes.iter().map(|note| welcome(note)).collect();
    let base = expected_beat.unwrap_or_else(|| typical_beat(score, notes));
    let clusters = cluster(notes, smallest_gap(score) * base);
    // Enough playing to settle the tempo, without searching a long take many times.
    let sample = &clusters[..clusters.len().min(TEMPO_SAMPLE)];
    let sample = Table::new(score, notes, &welcome, sample);
    // Practice tempo can be far from the target, so try a range around it.
    let mut best: Option<(f64, Path, f64)> = None;
    for step in -4..=4_i32 {
        let scale = 2_f64.powf(f64::from(step) / 4.0);
        let (gain, path) = sample.search(base * scale)?;
        // Between equal readings, prefer the tempo closest to the target.
        let gain = gain - 0.02 * path.len() as f64 * scale.ln().abs();
        if best.as_ref().is_none_or(|(most, ..)| gain > *most) {
            best = Some((gain, path, base * scale));
        }
    }
    let (_, mut path, mut beat_us) = best.expect("at least one tempo was tried");
    let table = Table::new(score, notes, &welcome, &clusters);
    for _ in 0..2 {
        beat_us = median_beat(score, &clusters, &path).unwrap_or(beat_us);
        let refined = table.search(beat_us)?.1;
        let settled = refined == path;
        path = refined;
        if settled {
            break;
        }
    }
    end_on_the_last_moment(score, &mut path);
    let path = fill_in_right_notes(score, notes, &welcome, &clusters, &path);
    let beat_us = median_beat(score, &clusters, &path).unwrap_or(beat_us);
    let alignment = gather(score, notes, &welcome, &clusters, &path, beat_us);
    if alignment.matches.is_empty() {
        return Err(NOTHING_PRESCRIBED.into());
    }
    Ok(alignment)
}

/// Where a repetition ends as it began, an early last moment can pass for the start
/// of another one. It only is a start if the repetition goes on.
fn end_on_the_last_moment(score: &Score, path: &mut Path) {
    let count = score.moments.len();
    let label = |index: usize| score.moment(index).label();
    if count < 2 || label(0) != label(count - 1) {
        return;
    }
    for step in 1..path.len() {
        let (row, _) = path[step];
        let starts = row % count == 0 && path[step - 1].0 + 2 == row;
        let goes_on = path
            .get(step + 1)
            .is_some_and(|(next, _)| *next < row + count);
        if starts && !goes_on {
            path[step].0 = row - 1;
        }
    }
}

/// The right notes in the right order were played, even if their rhythm was so
/// different that they looked like others.
fn fill_in_right_notes(
    score: &Score,
    notes: &[&Note],
    welcome: &[bool],
    clusters: &[Cluster],
    path: &Path,
) -> Path {
    let right = |(row, column): &(usize, usize)| {
        let own = &clusters[*column].notes;
        let played: Vec<_> = own.iter().map(|index| notes[*index]).collect();
        let fit = score.moment(*row).fit(&played);
        let improvised = own.iter().all(|index| welcome[*index]);
        !improvised && fit.missing.is_empty() && fit.unused.iter().all(|i| welcome[own[*i]])
    };
    let mut filled = Path::with_capacity(path.len());
    for (row, column) in path {
        if let Some((earlier, previous)) = filled.last().copied() {
            let between: Path = (earlier + 1..*row).zip(previous + 1..*column).collect();
            let complete = row - earlier == column - previous;
            if complete && between.len() <= SKIPPED_MOMENTS && between.iter().all(right) {
                filled.extend(between);
            }
        }
        filled.push((*row, *column));
    }
    filled
}

fn smallest_gap(score: &Score) -> f64 {
    let count = score.moments.len();
    (0..count)
        .map(|index| score.position(index + 1) - score.position(index))
        .fold(score.length, f64::min)
}

/// Assumes that typical intervals in the performance and the score agree.
fn typical_beat(score: &Score, notes: &[&Note]) -> f64 {
    let gaps = (0..score.moments.len()).map(|i| score.position(i + 1) - score.position(i));
    let onsets = cluster(notes, f64::INFINITY);
    let intervals = onsets.windows(2).map(|pair| pair[1].at - pair[0].at);
    match (median(gaps.collect()), median(intervals.collect())) {
        (Some(beats), Some(interval)) if beats > 0.0 => interval / beats,
        _ => 1e6,
    }
}

fn cluster(notes: &[&Note], gap_us: f64) -> Vec<Cluster> {
    // Wide enough for a rolled chord, and far less than the time between moments.
    let together = (0.25 * gap_us).min(130_000.0);
    let whole = (0.4 * gap_us).min(400_000.0);
    let mut clusters: Vec<Cluster> = Vec::new();
    let mut last = f64::NEG_INFINITY;
    for (index, note) in notes.iter().enumerate() {
        match clusters.last_mut() {
            Some(cluster)
                if note.onset_us - last <= together && note.onset_us - cluster.at <= whole =>
            {
                cluster.notes.push(index);
            }
            _ => clusters.push(Cluster {
                at: note.onset_us,
                notes: vec![index],
            }),
        }
        last = note.onset_us;
    }
    clusters
}

fn median_beat(score: &Score, clusters: &[Cluster], path: &[(usize, usize)]) -> Option<f64> {
    let intervals = path.windows(2).map(|pair| {
        let [(from, start), (to, end)] = [pair[0], pair[1]];
        (clusters[end].at - clusters[start].at) / (score.position(to) - score.position(from))
    });
    median(intervals.collect()).filter(|beat| *beat > 0.0)
}

pub fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    match values.len() {
        0 => None,
        count if count % 2 == 1 => Some(values[middle]),
        _ => Some((values[middle - 1] + values[middle]) / 2.0),
    }
}

struct Table<'a> {
    score: &'a Score,
    clusters: &'a [Cluster],
    /// Gain for the pitches of each cluster at each moment of a repetition.
    pitch: Vec<f64>,
    /// Cost of all clusters before each one, if they were extra.
    extra: Vec<f64>,
}

impl<'a> Table<'a> {
    fn new(score: &'a Score, notes: &[&Note], welcome: &[bool], clusters: &'a [Cluster]) -> Self {
        let pitch = score.moments.iter().flat_map(|moment| {
            clusters.iter().map(|cluster| {
                let played: Vec<_> = cluster.notes.iter().map(|index| notes[*index]).collect();
                let fit = moment.fit(&played);
                let improvised = cluster.notes.iter().all(|index| welcome[*index]);
                if improvised && !fit.missing.is_empty() {
                    return UNCONVINCING;
                }
                let unexpected = fit.unused.iter().filter(|i| !welcome[cluster.notes[**i]]);
                fit.quality(unexpected.count())
            })
        });
        let mut extra = vec![0.0];
        for cluster in clusters {
            let wanted = cluster.notes.iter().all(|index| welcome[*index]);
            extra.push(extra.last().unwrap() + if wanted { 0.0 } else { EXTRA });
        }
        Self {
            score,
            clusters,
            pitch: pitch.collect(),
            extra,
        }
    }

    /// Finds the most plausible sequence of (moment, cluster) pairs at one tempo.
    fn search(&self, beat_us: f64) -> Result<(f64, Path), String> {
        let count = self.score.moments.len();
        let width = self.clusters.len();
        let length = self.clusters[width - 1].at - self.clusters[0].at;
        // Leaves room for faster playing and for repetitions with missing moments.
        let by_time = (1.3 * length / (self.score.length * beat_us)).ceil() as usize + 1;
        let by_notes = 2 * width / count + 1;
        let rows = by_time.min(by_notes).max(1) * count;
        if rows.saturating_mul(width) > LARGEST_TABLE {
            return Err("too long to match against its events".into());
        }
        let positions: Vec<_> = (0..rows).map(|row| self.score.position(row)).collect();
        // Intervals are compared as logarithms, taken once here.
        let intervals: Vec<_> = (0..width)
            .flat_map(|column| {
                (1..=SKIPPED_CLUSTERS).map(move |back| {
                    let previous = self.clusters[column.saturating_sub(back)].at;
                    (self.clusters[column].at - previous).ln()
                })
            })
            .collect();
        const NONE: u32 = u32::MAX;
        let mut gain = vec![f64::NEG_INFINITY; rows * width];
        let mut from = vec![(NONE, NONE); rows * width];
        // Best gain in each row up to but excluding a cluster, for jumps of any length.
        let mut reach = vec![(f64::NEG_INFINITY, NONE); rows * width];
        for row in 0..rows {
            let first_of_repetition = row % count == 0;
            let expected: Vec<_> = (1..=SKIPPED_MOMENTS.min(row))
                .map(|back| ((positions[row] - positions[row - back]) * beat_us).ln())
                .collect();
            for column in 0..width {
                let mut best = (f64::NEG_INFINITY, (NONE, NONE));
                let mut consider = |value: f64, source| {
                    if value > best.0 {
                        best = (value, source);
                    }
                };
                if row < count {
                    let late_start = MISSED * row as f64;
                    let before = self.extra[column].min(MANY_EXTRA);
                    consider(-late_start - before, (NONE, NONE));
                }
                for earlier in row.saturating_sub(SKIPPED_MOMENTS)..row {
                    let missed = MISSED * (row - earlier - 1) as f64;
                    let expected = expected[row - earlier - 1];
                    for previous in column.saturating_sub(SKIPPED_CLUSTERS)..column {
                        let before = gain[earlier * width + previous];
                        if before == f64::NEG_INFINITY {
                            continue;
                        }
                        let interval = intervals[column * SKIPPED_CLUSTERS + column - previous - 1];
                        let change = (interval - expected) / LOOSE;
                        let extra = self.extra[column] - self.extra[previous + 1];
                        let cost = missed + extra + (change * change).min(LOST);
                        consider(before - cost, (earlier as u32, previous as u32));
                    }
                    let (before, previous) = reach[earlier * width + column];
                    if previous != NONE {
                        let cost = missed + MANY_EXTRA + LOST;
                        consider(before - cost, (earlier as u32, previous));
                    }
                }
                if first_of_repetition && row > 0 {
                    for earlier in row - count..row {
                        let tail = MISSED * (row - earlier - 1) as f64;
                        let cost = RESTART + tail.min(ABANDONED);
                        if column > 0 {
                            let before = gain[earlier * width + column - 1];
                            consider(before - cost, (earlier as u32, column as u32 - 1));
                        }
                        let (before, previous) = reach[earlier * width + column];
                        if previous != NONE {
                            let extra = self.extra[column] - self.extra[previous as usize + 1];
                            let cost = cost + extra.min(MANY_EXTRA);
                            consider(before - cost, (earlier as u32, previous));
                        }
                    }
                }
                let cell = row * width + column;
                if best.0 > f64::NEG_INFINITY {
                    gain[cell] = best.0 + self.pitch[(row % count) * width + column];
                    from[cell] = best.1;
                }
                if column + 1 < width {
                    let (most, previous) = reach[cell];
                    reach[cell + 1] = if gain[cell] > most {
                        (gain[cell], column as u32)
                    } else {
                        (most, previous)
                    };
                }
            }
        }
        let after = |column: usize| (self.extra[width] - self.extra[column + 1]).min(MANY_EXTRA);
        let (total, mut cell) = (0..rows * width)
            .map(|cell| (gain[cell] - after(cell % width), cell))
            .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))
            .expect("the table has cells");
        let mut path = Vec::new();
        loop {
            path.push((cell / width, cell % width));
            let (row, column) = from[cell];
            if row == NONE {
                break;
            }
            cell = row as usize * width + column as usize;
        }
        path.reverse();
        Ok((total, path))
    }
}

/// Collects the notes of each moment, including late ones such as in a rolled chord.
fn gather(
    score: &Score,
    notes: &[&Note],
    welcome: &[bool],
    clusters: &[Cluster],
    path: &[(usize, usize)],
    beat_us: f64,
) -> Alignment {
    let mut taken = vec![false; notes.len()];
    for (_, column) in path {
        for index in &clusters[*column].notes {
            taken[*index] = true;
        }
    }
    let mut matches = Vec::with_capacity(path.len());
    for (step, (row, column)) in path.iter().enumerate() {
        let moment = score.moment(*row);
        let cluster = &clusters[*column];
        let mut candidates = cluster.notes.clone();
        let own: Vec<_> = candidates.iter().map(|index| notes[*index]).collect();
        if !moment.fit(&own).missing.is_empty() {
            let gap = (score.position(row + 1) - score.position(*row)) * beat_us;
            let mut end = cluster.at + (0.45 * gap).min(500_000.0);
            if let Some((_, next)) = path.get(step + 1) {
                end = end.min(clusters[*next].at);
            }
            let start = cluster.at - (0.25 * gap).min(350_000.0);
            candidates.extend(
                (0..notes.len()).filter(|index| {
                    !taken[*index] && (start..end).contains(&notes[*index].onset_us)
                }),
            );
        }
        let played: Vec<_> = candidates.iter().map(|index| notes[*index]).collect();
        let mut fit = moment.fit(&played);
        let used: Vec<_> = fit.used.iter().map(|index| candidates[*index]).collect();
        if !fit.missing.is_empty() && candidates.iter().all(|index| welcome[*index]) {
            // A few improvised notes are no sign of the chord.
            for index in &cluster.notes {
                taken[*index] = false;
            }
            continue;
        }
        let unexpected: Vec<_> = fit
            .unused
            .iter()
            .map(|index| candidates[*index])
            .filter(|index| cluster.notes.contains(index) && !welcome[*index])
            .collect();
        for index in &used {
            taken[*index] = true;
        }
        for index in &cluster.notes {
            // Welcome notes that merely coincide belong to the improvisation.
            taken[*index] = used.contains(index) || unexpected.contains(index);
        }
        fit.used.clear();
        fit.unused.clear();
        let onsets = used.iter().map(|index| notes[*index].onset_us);
        matches.push(Match {
            index: *row,
            at: onsets.reduce(f64::min).unwrap_or(cluster.at),
            notes: used,
            hands: std::mem::take(&mut fit.hands),
            unexpected,
            fit,
        });
    }
    Alignment {
        matches,
        extra: (0..notes.len()).filter(|index| !taken[*index]).collect(),
        beat_us,
    }
}
