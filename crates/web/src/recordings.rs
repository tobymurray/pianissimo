use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

use midly::{MetaMessage, Smf, Timing, TrackEventKind};
use pianissimo_domain::{date_directory, ExerciseLink, Recording, RecordingId, TakeMetadata};

const RECENT: usize = 30;
const MAX_MIDI_FOR_DURATION: u64 = 16 * 1024 * 1024;

/// Every day folder that contains recordings, newest first.
fn days(root: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let years = match directory(
        root,
        |name| name.len() == 4 && name.bytes().all(|byte| byte.is_ascii_digit()),
        true,
    ) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut days = Vec::new();
    for (year, path) in years {
        days.extend(directory(
            &path,
            |day| day.starts_with(&year) && date_directory(day),
            true,
        )?);
    }
    Ok(days)
}

/// Published MIDI files from one day, newest first.
fn takes(day: &str, path: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    directory(
        path,
        |file| {
            file.strip_suffix(".mid")
                .and_then(RecordingId::parse)
                .is_some_and(|id| id.date() == day)
        },
        false,
    )
}

pub fn list(root: &Path) -> io::Result<Vec<Recording>> {
    let mut recent = Vec::new();
    for (day, day_path) in days(root)? {
        for (filename, path) in takes(&day, &day_path)? {
            recent.push(describe(filename.trim_end_matches(".mid"), &path));
            if recent.len() == RECENT {
                return Ok(recent);
            }
        }
    }
    Ok(recent)
}

fn describe(id: &str, path: &Path) -> Recording {
    let sidecar = path.with_extension("json");
    let has_metadata = plain_file(&sidecar);
    let metadata = fs::read(&sidecar)
        .ok()
        .filter(|_| has_metadata)
        .and_then(|bytes| serde_json::from_slice::<TakeMetadata>(&bytes).ok());
    let Some(metadata) = metadata else {
        // The file itself still tells when, how long, and for which exercise.
        return Recording {
            id: id.into(),
            recorded_at: format!("{}T{}", &id[..10], id[11..19].replace('-', ":")),
            duration_ms: midi_duration(path).ok(),
            metronome_at_start: None,
            metronome_changes: None,
            has_metadata,
            exercise: RecordingId::parse(id).and_then(|id| id.exercise).map(
                |(lesson, exercise)| ExerciseLink {
                    lesson_id: lesson.into(),
                    lesson_title: lesson.into(),
                    exercise_id: exercise.into(),
                    exercise_title: exercise.into(),
                },
            ),
            session_id: None,
            take_number: None,
            comment: None,
        };
    };
    Recording {
        id: id.into(),
        duration_ms: Some(metadata.elapsed_us / 1000),
        exercise: metadata.link(),
        metronome_at_start: metadata.metronome_at_start.map(|reading| reading.state),
        metronome_changes: Some(metadata.metronome_changes.len()),
        has_metadata,
        session_id: metadata.session_id,
        take_number: metadata.take_number,
        recorded_at: metadata.recording_started_at,
        comment: metadata.student_comments,
    }
}

pub struct SessionTake {
    pub exercise_id: String,
    pub metadata: TakeMetadata,
    pub json: Vec<u8>,
    pub midi: Vec<u8>,
}

/// Takes of one session in the order they were recorded. The metadata files are
/// authoritative, so takes discarded or deleted at the piano are left out.
pub fn session_takes(
    root: &Path,
    session_id: &str,
    first_day: String,
    last_day: String,
) -> io::Result<Vec<SessionTake>> {
    let mut found = Vec::new();
    for (day, day_path) in days(root)? {
        if !(&first_day..=&last_day).contains(&&day) {
            continue;
        }
        for (filename, path) in takes(&day, &day_path)? {
            let take_id = filename.trim_end_matches(".mid");
            let Some((_, exercise_id)) = RecordingId::parse(take_id).and_then(|id| id.exercise)
            else {
                continue;
            };
            let sidecar = path.with_extension("json");
            if !plain_file(&sidecar) {
                eprintln!("pianissimo-web: take {take_id} has no metadata to export");
                continue;
            }
            // The delete gesture can remove a take while this runs.
            let Some(json) = published(&sidecar)? else {
                continue;
            };
            let metadata = match serde_json::from_slice::<TakeMetadata>(&json) {
                Ok(metadata) if metadata.take_id == take_id => metadata,
                result => {
                    let reason =
                        result.map_or_else(|e| e.to_string(), |m| format!("ID {}", m.take_id));
                    eprintln!("pianissimo-web: take {take_id} has unusable metadata: {reason}");
                    continue;
                }
            };
            if metadata.session_id.as_deref() != Some(session_id) {
                continue;
            }
            if let Some(midi) = published(&path)? {
                found.push(SessionTake {
                    exercise_id: exercise_id.into(),
                    metadata,
                    json,
                    midi,
                });
            }
        }
    }
    found.reverse();
    found.sort_by_key(|take| {
        take.metadata
            .recording_started_at
            .parse::<jiff::Timestamp>()
            .ok()
    });
    Ok(found)
}

fn published(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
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
