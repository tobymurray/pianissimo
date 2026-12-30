use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

use midly::{MetaMessage, Smf, Timing, TrackEventKind};
use pianissimo_domain::{Metronome, Recording};
use serde::Deserialize;

const RECENT: usize = 30;
const MAX_METADATA: u64 = 16 * 1024 * 1024;
const MAX_MIDI_FOR_DURATION: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
struct Sidecar {
    version: u32,
    recording_started_at: String,
    elapsed_us: u64,
    metronome_at_start: Option<Metronome>,
    #[serde(default)]
    metronome_changes: Vec<serde::de::IgnoredAny>,
}

pub fn list(root: &Path) -> io::Result<Vec<Recording>> {
    let years = match directory(root, |name| digits(name, 4), true) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut recent = Vec::new();
    for (year, year_path) in years {
        let days = directory(
            &year_path,
            |day| day.starts_with(&year) && valid_day(day),
            true,
        )?;
        for (day, day_path) in days {
            let takes = directory(
                &day_path,
                |file| {
                    file.strip_suffix(".mid")
                        .is_some_and(|id| valid_id(id) && id.starts_with(&day))
                },
                false,
            )?;
            for (filename, path) in takes {
                let id = filename.trim_end_matches(".mid");
                let metadata = path.with_extension("json");
                let has_metadata = plain_file(&metadata);
                let sidecar = if has_metadata {
                    read_sidecar(&metadata)
                        .ok()
                        .filter(|sidecar| sidecar.version == 1)
                } else {
                    None
                };
                let recorded_at = sidecar.as_ref().map_or_else(
                    || format!("{}T{}", &id[..10], id[11..19].replace('-', ":")),
                    |sidecar| sidecar.recording_started_at.clone(),
                );
                let duration_ms = sidecar
                    .as_ref()
                    .map(|sidecar| sidecar.elapsed_us / 1000)
                    .or_else(|| midi_duration(&path).ok());
                let metronome_changes = sidecar
                    .as_ref()
                    .map(|sidecar| sidecar.metronome_changes.len());
                recent.push(Recording {
                    id: id.into(),
                    recorded_at,
                    duration_ms,
                    metronome_at_start: sidecar.and_then(|sidecar| sidecar.metronome_at_start),
                    metronome_changes,
                    has_metadata,
                });
                if recent.len() == RECENT {
                    return Ok(recent);
                }
            }
        }
    }
    Ok(recent)
}

fn directory(
    path: &Path,
    filter: impl Fn(&str) -> bool,
    folders: bool,
) -> io::Result<Vec<(String, PathBuf)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if (folders && !ty.is_dir()) || (!folders && !ty.is_file()) {
            continue;
        }
        if let Some(name) = entry.file_name().to_str().filter(|name| filter(name)) {
            entries.push((name.to_string(), entry.path()));
        }
    }
    entries.sort_unstable_by(|(a, _), (b, _)| {
        // Whole-second stems sort by time. Numbered collisions sort newest first.
        let key = |value: &str| {
            value
                .get(20..)
                .and_then(|tail| tail.strip_suffix(".mid"))
                .and_then(|suffix| suffix.parse::<u32>().ok())
                .unwrap_or(0)
        };
        let length = if folders { usize::MAX } else { 19 };
        b[..b.len().min(length)]
            .cmp(&a[..a.len().min(length)])
            .then_with(|| key(b).cmp(&key(a)))
    });
    Ok(entries)
}

fn digits(value: &str, count: usize) -> bool {
    value.len() == count && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_day(day: &str) -> bool {
    let mut parts = day.split('-');
    matches!((parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(y), Some(m), Some(d), None) if digits(y, 4) && digits(m, 2) && digits(d, 2))
}

fn valid_id(id: &str) -> bool {
    let Some((day, time)) = id.split_once('_') else {
        return false;
    };
    let mut parts = time.split('-');
    valid_day(day)
        && matches!((parts.next(), parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(h), Some(m), Some(s), suffix, None) if digits(h, 2) && digits(m, 2)
            && digits(s, 2) && suffix.is_none_or(|value| (1..=10).any(|n| digits(value, n))))
}

fn plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

pub fn download_path(root: &Path, id: &str, metadata: bool) -> Option<PathBuf> {
    if !valid_id(id) {
        return None;
    }
    let day = root.join(&id[..4]).join(&id[..10]);
    if ![&day, &day.parent()?.to_path_buf()]
        .into_iter()
        .all(|path| fs::symlink_metadata(path).is_ok_and(|entry| entry.is_dir()))
    {
        return None;
    }
    let midi = day.join(format!("{id}.mid"));
    if !plain_file(&midi) {
        return None;
    }
    let path = if metadata {
        midi.with_extension("json")
    } else {
        midi
    };
    plain_file(&path).then_some(path)
}

fn read_sidecar(path: &Path) -> io::Result<Sidecar> {
    serde_json::from_reader(File::open(path)?.take(MAX_METADATA)).map_err(io::Error::other)
}

fn midi_duration(path: &Path) -> io::Result<u64> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_MIDI_FOR_DURATION + 1)
        .read_to_end(&mut bytes)?;
    // The daemon has always produced single-track metrical MIDI files.
    let smf = Smf::parse(&bytes).map_err(io::Error::other)?;
    let (Timing::Metrical(ticks), [track]) = (smf.header.timing, smf.tracks.as_slice()) else {
        return Err(io::Error::other("Expected a single metrical track."));
    };
    if bytes.len() as u64 > MAX_MIDI_FOR_DURATION || ticks.as_int() == 0 {
        return Err(io::Error::other("Invalid MIDI duration input."));
    }
    let mut tempo = 500_000;
    let mut elapsed = 0;
    for event in track {
        elapsed += u128::from(event.delta.as_int()) * u128::from(tempo);
        if let TrackEventKind::Meta(MetaMessage::Tempo(new_tempo)) = event.kind {
            tempo = new_tempo.as_int();
        }
    }
    Ok((elapsed / u128::from(ticks.as_int()) / 1000).min(u128::from(u64::MAX)) as u64)
}
