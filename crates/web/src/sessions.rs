//! Session records on disk and their ZIP export.
use std::{
    fs,
    io::{self, Cursor, Write},
    path::{Path, PathBuf},
};

use jiff::{civil::Date, tz::TimeZone, Timestamp, ToSpan, Unit, ZonedDateTime};
use pianissimo_domain::{
    Lesson, RecordingId, SessionManifest, SessionRecord, SessionStatus, TakeEntry,
};
use serde::{Deserialize, Serialize};
use zip::{write::SimpleFileOptions, ZipWriter};

use crate::{competencies, practice::NewSession, recordings};

const RECENT: usize = 10;
/// Explains the archive to a reader that has never seen Pianissimo.
const FORMAT_GUIDE: &str = include_str!("../../../docs/session-export.md");

#[derive(Clone, Serialize, Deserialize)]
pub struct StoredSession {
    pub session: SessionRecord,
    pub lesson: Lesson,
}

pub struct Archive {
    pub filename: String,
    pub zip: Vec<u8>,
}

#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
    recordings: PathBuf,
}

impl Store {
    pub fn new(recordings: &Path) -> Self {
        Self {
            dir: recordings.join("sessions"),
            recordings: recordings.into(),
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// Names a session after its local start time, like a recording. `previous`
    /// covers a session that has yet to reach the disk.
    pub fn next(&self, previous: Option<&str>) -> NewSession {
        let start = ZonedDateTime::now();
        let stem = start.strftime("%Y-%m-%d_%H-%M-%S").to_string();
        let id = std::iter::once(stem.clone())
            .chain((1..).map(|suffix| format!("{stem}-{suffix}")))
            .find(|id| previous != Some(id) && !self.path(id).exists())
            .expect("an unused suffix exists");
        NewSession {
            id,
            started_at: start
                .timestamp()
                .round(Unit::Microsecond)
                .expect("a valid unit"),
        }
    }

    pub fn write(&self, stored: &StoredSession) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(".pianissimo-")
            .suffix(".tmp")
            .tempfile_in(&self.dir)?;
        serde_json::to_writer_pretty(&mut temporary, stored)?;
        temporary.as_file().sync_all()?;
        temporary.persist(self.path(&stored.session.session_id))?;
        Ok(())
    }

    /// Only the live session can still be in progress. Any other was cut short.
    pub fn read(&self, id: &str, live: Option<&str>) -> io::Result<StoredSession> {
        if !valid_id(id) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Unknown session."));
        }
        let mut stored: StoredSession = serde_json::from_slice(&fs::read(self.path(id))?)?;
        if stored.session.status == SessionStatus::InProgress && live != Some(id) {
            stored.session.status = SessionStatus::Interrupted;
        }
        Ok(stored)
    }

    pub fn recent(&self, live: Option<&str>) -> io::Result<Vec<SessionRecord>> {
        let entries = match fs::read_dir(&self.dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut ids: Vec<_> = entries
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().into_string().ok()?;
                let id = name.strip_suffix(".json")?;
                valid_id(id).then(|| id.to_string())
            })
            .collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        Ok(ids
            .into_iter()
            .take(RECENT)
            .filter_map(|id| match self.read(&id, live) {
                Ok(stored) => Some(stored.session),
                Err(error) => {
                    eprintln!("pianissimo-web: session {id}: {error}");
                    None
                }
            })
            .collect())
    }

    pub fn directory(&self) -> &Path {
        &self.dir
    }

    pub fn takes(&self, session: &SessionRecord) -> io::Result<Vec<recordings::SessionTake>> {
        let (first, last) = days(session)?;
        recordings::session_takes(&self.recordings, &session.session_id, first, last)
    }

    pub fn competency_sessions(&self, skill_id: Option<&str>) -> io::Result<Vec<StoredSession>> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(error),
        };
        let mut sessions = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .filter(|id| valid_id(id))
            else {
                continue;
            };
            let stored: StoredSession = serde_json::from_slice(&fs::read(self.path(id))?)?;
            if stored.session.status != SessionStatus::InProgress
                && stored.lesson.exercises.iter().any(|exercise| {
                    exercise
                        .skill_ids
                        .iter()
                        .any(|id| skill_id.is_none_or(|skill| skill == id))
                })
            {
                sessions.push(stored);
            }
        }
        Ok(sessions)
    }

    /// Builds the ZIP for a session, or `None` if there is no such session.
    pub fn export(&self, id: &str, live: Option<&str>) -> io::Result<Option<Archive>> {
        if !valid_id(id) {
            return Ok(None);
        }
        let stored = match self.read(id, live) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            stored => stored?,
        };
        let takes = self.takes(&stored.session)?;
        let competency = competencies::session_evidence(self, id, &takes)?;
        let options = SimpleFileOptions::default();
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut add = |name: &str, bytes: &[u8]| -> io::Result<()> {
            zip.start_file(name, options)?;
            zip.write_all(bytes)
        };
        add("README.md", FORMAT_GUIDE.as_bytes())?;
        add("lesson.json", &serde_json::to_vec_pretty(&stored.lesson)?)?;
        let mut entries = Vec::with_capacity(takes.len());
        for take in takes {
            let path = format!("takes/{}/{}", take.exercise_id, take.metadata.take_id);
            let midi_path = format!("{path}.mid");
            let metadata_path = format!("{path}.json");
            add(&midi_path, &take.midi)?;
            add(&metadata_path, &take.json)?;
            entries.push(TakeEntry {
                take_id: take.metadata.take_id,
                exercise_id: take.exercise_id,
                take_number: take.metadata.take_number.unwrap_or_default(),
                recording_started_at: take.metadata.recording_started_at,
                elapsed_us: take.metadata.elapsed_us,
                student_comments: take.metadata.student_comments,
                midi_path,
                metadata_path,
            });
        }
        let started: Timestamp = stored
            .session
            .started_at
            .parse()
            .map_err(io::Error::other)?;
        let filename = format!(
            "pianissimo-session-{}-{id}.zip",
            started.strftime("%Y%m%dT%H%M%SZ")
        );
        let manifest = SessionManifest::new(stored.session, entries);
        add("session.json", &serde_json::to_vec_pretty(&manifest)?)?;
        add("competency.json", &serde_json::to_vec_pretty(&competency)?)?;
        add(
            "COMPETENCY.md",
            include_bytes!("../../../docs/competency.md"),
        )?;
        Ok(Some(Archive {
            filename,
            zip: zip.finish()?.into_inner(),
        }))
    }
}

/// Recording folders use local dates. Allow for a session whose end was never
/// written and for a clock or time zone change along the way.
fn days(session: &SessionRecord) -> io::Result<(String, String)> {
    let first: Date = session.session_id[..10].parse().map_err(io::Error::other)?;
    let end = session
        .ended_at
        .as_ref()
        .and_then(|end| end.parse::<Timestamp>().ok())
        .map_or(first, |end| {
            end.to_zoned_datetime(TimeZone::system()).date()
        });
    Ok((
        first.saturating_sub(1.day()).to_string(),
        end.max(first).saturating_add(1.day()).to_string(),
    ))
}

fn valid_id(id: &str) -> bool {
    RecordingId::parse(id).is_some_and(|id| id.exercise.is_none())
}
