use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Instant,
};

use pianissimo_domain::{
    Event, EventFrame, Lesson, LessonSelection, Piano, Recorder, RecordingUpdate, Snapshot,
    LESSON_LIMIT,
};
use tokio::sync::{broadcast, Mutex as AsyncMutex};

use crate::practice::Practice;

#[derive(Clone)]
pub struct App {
    inner: Arc<Mutex<Model>>,
    pub daemon: PathBuf,
    pub recordings: PathBuf,
    pub instrument_lock: Arc<AsyncMutex<()>>,
    pub command_lock: Arc<AsyncMutex<()>>,
}

pub struct Model {
    pub recorder: Recorder,
    pub selection: LessonSelection,
    pub practice: Practice,
    lesson_path: PathBuf,
    pending_exercise_tempo: Option<u16>,
    revision: u64,
    events: broadcast::Sender<EventFrame>,
}

impl App {
    pub fn open(daemon: PathBuf, recordings: PathBuf, lesson_path: PathBuf) -> io::Result<Self> {
        let selection = load_lesson(&lesson_path)?;
        let practice = Practice::new(&selection);
        let pending_exercise_tempo = exercise_tempo(&selection);
        let (events, _) = broadcast::channel(32);
        Ok(Self {
            inner: Arc::new(Mutex::new(Model {
                recorder: Recorder::default(),
                selection,
                practice,
                lesson_path,
                pending_exercise_tempo,
                revision: 0,
                events,
            })),
            daemon,
            recordings,
            instrument_lock: Arc::new(AsyncMutex::new(())),
            command_lock: Arc::new(AsyncMutex::new(())),
        })
    }

    pub fn model(&self) -> MutexGuard<'_, Model> {
        self.inner.lock().unwrap()
    }

    pub fn failed(&self, operation: &str, message: &str) {
        self.model().publish(Event::OperationFailed {
            operation: operation.into(),
            message: message.into(),
        });
    }
}

impl Model {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            recorder: self.recorder.clone(),
            selection: self.selection.clone(),
            practice: self.practice.snapshot(Instant::now()),
        }
    }

    pub fn subscribe(&self) -> (EventFrame, broadcast::Receiver<EventFrame>) {
        (self.snapshot_event(), self.events.subscribe())
    }

    pub fn snapshot_event(&self) -> EventFrame {
        EventFrame {
            revision: self.revision,
            event: Event::Snapshot(self.snapshot()),
        }
    }

    pub fn publish(&mut self, event: Event) {
        self.revision += 1;
        let _ = self.events.send(EventFrame {
            revision: self.revision,
            event,
        });
    }

    pub fn observe_recorder(&mut self, next: Recorder) {
        let previous = std::mem::replace(&mut self.recorder, next.clone());
        if previous.piano != next.piano {
            if matches!(next.piano, Piano::Offline | Piano::Disconnected) {
                self.pending_exercise_tempo = exercise_tempo(&self.selection);
            }
            match (previous.piano.metronome(), next.piano.metronome()) {
                (Some(_), Some(metronome)) => self.publish(Event::Metronome(metronome.clone())),
                _ => self.publish(Event::Piano(next.piano)),
            }
        }
        if previous.recording != next.recording
            || previous.recordings_revision != next.recordings_revision
            || previous.exercise_capture != next.exercise_capture
        {
            self.publish(Event::Recording(RecordingUpdate {
                active: next.recording,
                revision: next.recordings_revision,
                exercise_capture: next.exercise_capture,
            }));
        }
    }

    pub fn take_exercise_tempo(&mut self) -> Option<u16> {
        if self.recorder.recording {
            return None;
        }
        let current_bpm = self.recorder.piano.metronome()?.bpm;
        self.pending_exercise_tempo
            .take()
            .filter(|bpm| *bpm != current_bpm)
    }

    pub fn override_exercise_tempo(&mut self) {
        self.pending_exercise_tempo = None;
    }

    pub fn select(&mut self, selection: LessonSelection, replace: bool) -> io::Result<()> {
        let parent = self
            .lesson_path
            .parent()
            .ok_or_else(|| io::Error::other("lesson file needs a parent"))?;
        std::fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut temporary, &selection)?;
        temporary.flush()?;
        temporary.as_file().sync_all()?;
        temporary.persist(&self.lesson_path)?;
        let now = Instant::now();
        if replace {
            self.practice = Practice::new(&selection);
        } else {
            self.practice.select(selection.exercise_index, now);
        }
        let practice = self.practice.snapshot(now);
        self.pending_exercise_tempo = exercise_tempo(&selection);
        self.selection = selection.clone();
        self.publish(Event::LessonChanged {
            selection,
            practice,
        });
        Ok(())
    }
}

fn exercise_tempo(selection: &LessonSelection) -> Option<u16> {
    selection.current_exercise()?.tempo
}

fn load_lesson(path: &Path) -> io::Result<LessonSelection> {
    let selection: LessonSelection = match File::open(path) {
        Ok(file) => serde_json::from_reader(file.take((LESSON_LIMIT * 2) as u64))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => LessonSelection {
            lesson: Some(serde_json::from_str::<Lesson>(include_str!(
                "../../../lessons/example.json"
            ))?),
            exercise_index: 0,
        },
        Err(e) => return Err(e),
    };
    if let Some(lesson) = &selection.lesson {
        lesson.validate().map_err(io::Error::other)?;
        if selection.current_exercise().is_none() {
            return Err(io::Error::other("Saved exercise index is out of bounds."));
        }
    }
    Ok(selection)
}
