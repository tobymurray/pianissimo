use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

use midly::{MetaMessage, Smf, Timing, TrackEventKind};
use pianissimo_domain::{date_directory, ExerciseLink, Metronome, Recording, RecordingId};
use serde::Deserialize;

const RECENT: usize = 30;
const MAX_METADATA: u64 = 16 * 1024 * 1024;
const MAX_MIDI_FOR_DURATION: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
struct Sidecar {
    version: u32,
    recording_started_at: String,
    elapsed_us: u64,
    exercise: Option<ExerciseLink>,
    metronome_at_start: Option<Metronome>,
    #[serde(default)]
    metronome_changes: Vec<serde::de::IgnoredAny>,
}

pub fn list(root: &Path) -> io::Result<Vec<Recording>> {
    let years = match directory(
        root,
        |name| name.len() == 4 && name.bytes().all(|byte| byte.is_ascii_digit()),
        true,
    ) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut recent = Vec::new();
    for (year, year_path) in years {
        let days = directory(
            &year_path,
            |day| day.starts_with(&year) && date_directory(day),
            true,
        )?;
        for (day, day_path) in days {
            let takes = directory(
                &day_path,
                |file| {
                    file.strip_suffix(".mid")
                        .and_then(RecordingId::parse)
                        .is_some_and(|id| id.date() == day)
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
                let exercise = sidecar
                    .as_ref()
                    .and_then(|sidecar| sidecar.exercise.clone())
                    .or_else(|| {
                        RecordingId::parse(id)?
                            .exercise
                            .map(|(lesson, exercise)| ExerciseLink {
                                lesson_id: lesson.into(),
                                lesson_title: lesson.into(),
                                exercise_id: exercise.into(),
                                exercise_title: exercise.into(),
                            })
                    });
                recent.push(Recording {
                    id: id.into(),
                    exercise,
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
    if folders {
        entries.sort_unstable_by(|(a, _), (b, _)| b.cmp(a));
    } else {
        entries.sort_unstable_by(|(a, _), (b, _)| {
            let a_id = RecordingId::parse(a.trim_end_matches(".mid")).unwrap();
            let b_id = RecordingId::parse(b.trim_end_matches(".mid")).unwrap();
            b_id.timestamp
                .cmp(a_id.timestamp)
                .then_with(|| b_id.sequence.cmp(&a_id.sequence))
                .then_with(|| b.cmp(a))
        });
    }
    Ok(entries)
}

fn plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

pub fn download_path(root: &Path, id: &str, metadata: bool) -> Option<PathBuf> {
    let date = RecordingId::parse(id)?.date();
    let day = root.join(&date[..4]).join(date);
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
