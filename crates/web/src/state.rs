use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use pianissimo_domain::{
    ContextUpdate, Event, EventFrame, ExerciseCapture, LessonSelection, Piano, PracticeAction,
    PracticeState, Recorder, RecorderObservation, RecordingUpdate, SessionStatus, Snapshot,
    TakeContext, STORED_LESSON_LIMIT,
};
use tokio::sync::{broadcast, Mutex as AsyncMutex, Notify};

use crate::{
    practice::Practice,
    sessions::{Store, StoredSession},
};

/// A forgotten session would otherwise claim whatever is played next.
const IDLE_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);

#[derive(Clone)]
pub struct App {
    inner: Arc<Mutex<Model>>,
    pub daemon: PathBuf,
    pub recordings: PathBuf,
    pub sessions: Store,
    pub instrument_lock: Arc<AsyncMutex<()>>,
    pub command_lock: Arc<AsyncMutex<()>>,
    pub competency_lock: Arc<AsyncMutex<()>>,
    /// Signals that the session changed and needs saving and sending to the recorder.
    pub session_changed: Arc<Notify>,
    save_lock: Arc<AsyncMutex<()>>,
}

pub struct Model {
    pub recorder: Recorder,
    pub selection: LessonSelection,
    pub practice: Practice,
    sessions: Store,
    session_changed: Arc<Notify>,
    session_unsaved: bool,
    last_activity: Instant,
    key_cursor: Option<(u128, u64)>,
    last_activity_checkpoint: Instant,
    /// Sessions that ended before their final record was saved.
    closed_sessions: Vec<StoredSession>,
    context_instance: u128,
    context_revision: u64,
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
        let sessions = Store::new(&recordings);
        let session_changed = Arc::new(Notify::new());
        let context_instance = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos());
        Ok(Self {
            inner: Arc::new(Mutex::new(Model {
                recorder: Recorder::default(),
                selection,
                practice,
                sessions: sessions.clone(),
                session_changed: session_changed.clone(),
                session_unsaved: false,
                last_activity: Instant::now(),
                key_cursor: None,
                last_activity_checkpoint: Instant::now(),
                closed_sessions: Vec::new(),
                context_instance,
                context_revision: 0,
                lesson_path,
                pending_exercise_tempo,
                revision: 0,
                events,
            })),
            daemon,
            recordings,
            sessions,
            instrument_lock: Arc::new(AsyncMutex::new(())),
            command_lock: Arc::new(AsyncMutex::new(())),
            competency_lock: Arc::new(AsyncMutex::new(())),
            session_changed,
            save_lock: Arc::new(AsyncMutex::new(())),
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

    /// Writes changed session records. Keeps failed ones for the next attempt.
    pub async fn save_sessions(&self) -> io::Result<()> {
        let _guard = self.save_lock.lock().await;
        let pending = self.model().take_unsaved_sessions(Instant::now());
        if pending.is_empty() {
            return Ok(());
        }
        let store = self.sessions.clone();
        let (failed, result) = tokio::task::spawn_blocking(move || {
            let mut failed = Vec::new();
            let mut result = Ok(());
            for session in pending {
                if let Err(error) = store.write(&session) {
                    failed.push(session);
                    result = Err(error);
                }
            }
            (failed, result)
        })
        .await
        .map_err(io::Error::other)?;
        self.model().closed_sessions.extend(failed);
        result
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
            event: Event::Snapshot(Box::new(self.snapshot())),
        }
    }

    pub fn publish(&mut self, event: Event) {
        self.revision += 1;
        let _ = self.events.send(EventFrame {
            revision: self.revision,
            event,
        });
    }

    fn stored_session(&self, now: Instant) -> Option<StoredSession> {
        let lesson = self.selection.lesson.as_ref()?;
        Some(StoredSession {
            session: self.practice.record(lesson, now)?,
            lesson: lesson.clone(),
        })
    }

    fn take_unsaved_sessions(&mut self, now: Instant) -> Vec<StoredSession> {
        let mut pending = std::mem::take(&mut self.closed_sessions);
        let live = self.practice.session_id();
        // A failed write of the live session is superseded by its current record.
        let superseded = pending
            .iter()
            .any(|stored| live == Some(&stored.session.session_id));
        pending.retain(|stored| live != Some(&stored.session.session_id));
        if std::mem::take(&mut self.session_unsaved) || superseded {
            pending.extend(self.stored_session(now));
        }
        pending
    }

    /// Brings the clocks of a running session up to date at the next save.
    pub fn refresh_session(&mut self) {
        self.session_unsaved |= self.practice.session_id().is_some();
    }

    pub fn session_unsaved(&self) -> bool {
        self.session_unsaved
    }

    /// Ends a session that saw no recording, button, or navigation for hours, as
    /// of its last sign of life.
    pub fn end_idle_session(&mut self, now: Instant) {
        let idle = now.saturating_duration_since(self.last_activity) >= IDLE_LIMIT;
        if idle && !self.recorder.recording && self.practice.snapshot(now).session_running {
            self.practice.finish(self.last_activity);
            self.publish_practice(now);
        }
    }

    fn practice_changed(&mut self) {
        self.last_activity = Instant::now();
        self.context_revision += 1;
        self.session_unsaved =
            self.practice.session_id().is_some() || !self.closed_sessions.is_empty();
        self.session_changed.notify_one();
    }

    fn publish_practice(&mut self, now: Instant) -> PracticeState {
        self.practice_changed();
        let state = self.practice.snapshot(now);
        self.publish(Event::Practice(state.clone()));
        state
    }

    /// Keeps the final record of a session that `change` replaces.
    fn change_practice<T>(&mut self, now: Instant, change: impl FnOnce(&mut Practice) -> T) -> T {
        let before = self.stored_session(now).filter(|_| self.session_unsaved);
        let result = change(&mut self.practice);
        self.closed_sessions.extend(before.filter(|stored| {
            self.practice.session_id() != Some(stored.session.session_id.as_str())
        }));
        result
    }

    pub fn practice(&mut self, action: PracticeAction) -> Result<PracticeState, String> {
        let now = Instant::now();
        let sessions = self.sessions.clone();
        self.change_practice(now, |practice| {
            let previous = practice.session_id().map(str::to_string);
            practice.apply(action, now, || sessions.next(previous.as_deref()))
        })?;
        Ok(self.publish_practice(now))
    }

    /// Opens a session if needed and returns the state to restore if recording fails.
    pub fn begin_take(&mut self) -> Practice {
        let now = Instant::now();
        let before = self.practice.clone();
        let sessions = self.sessions.clone();
        self.change_practice(now, |practice| {
            let previous = practice.session_id().map(str::to_string);
            practice.begin_take(now, || sessions.next(previous.as_deref()));
        });
        self.publish_practice(now);
        before
    }

    pub fn cancel_take(&mut self, before: Practice) {
        self.practice = before;
        self.publish_practice(Instant::now());
    }

    /// The web service is stopping, so the session cannot continue.
    pub fn interrupt_session(&mut self) {
        let now = Instant::now();
        if !self.practice.snapshot(now).session_running {
            return;
        }
        self.practice.finish(now);
        if let Some(mut stored) = self.stored_session(now) {
            stored.session.status = SessionStatus::Interrupted;
            self.closed_sessions.push(stored);
        }
        self.practice = Practice::new(&self.selection);
        self.session_unsaved = false;
    }

    fn context_token(&self) -> String {
        format!("{:x}-{}", self.context_instance, self.context_revision)
    }

    /// What the recorder should know about the session, unless it already does.
    pub fn stale_context(&self) -> Option<ContextUpdate> {
        let token = self.context_token();
        if self.recorder.context_token.as_ref() == Some(&token) {
            return None;
        }
        let practice = self.practice.snapshot(Instant::now());
        let context = practice.session_id.clone().and_then(|session_id| {
            let lesson = self.selection.lesson.as_ref()?;
            Some(TakeContext {
                session_id,
                lesson_id: lesson.recording_id(),
                lesson_title: lesson.title.clone(),
                exercise: self.selection.current_exercise()?.clone(),
                practice,
                last_take_number: self.practice.last_take_number(),
            })
        });
        Some(ContextUpdate { token, context })
    }

    fn follow_capture(&mut self, capture: &ExerciseCapture) {
        let now = Instant::now();
        let changed = match capture {
            ExerciseCapture::Recording { exercise } => {
                self.practice.take_started(&exercise.exercise_id, now)
            }
            ExerciseCapture::Saved {
                exercise,
                session_id,
                take_number,
                ..
            } => self
                .practice
                .take_saved(session_id, &exercise.exercise_id, *take_number),
            _ => false,
        };
        if changed {
            self.publish_practice(now);
        }
    }

    pub fn observe_recorder(&mut self, next: Recorder) {
        let previous = std::mem::replace(&mut self.recorder, next.clone());
        if previous.reference != next.reference {
            self.publish(Event::Reference(next.reference.clone()));
        }
        if previous.recording || next.recording {
            self.last_activity = Instant::now();
        }
        if previous.exercise_capture != next.exercise_capture {
            if let Some(capture) = &next.exercise_capture {
                self.follow_capture(capture);
            }
        }
        if previous.piano != next.piano {
            if matches!(next.piano, Piano::Offline | Piano::Disconnected) {
                self.pending_exercise_tempo = exercise_tempo(&self.selection);
                let now = Instant::now();
                if self.practice.stop_playing(now) {
                    self.publish_practice(now);
                }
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

    pub fn observe_instrument(&mut self, observation: RecorderObservation) {
        self.observe_recorder(observation.recorder);
        let Some(activity) = observation.key_activity else {
            return;
        };
        let now = Instant::now();
        let previous = self
            .key_cursor
            .filter(|(generation, _)| *generation == activity.generation)
            .map_or(0, |(_, sequence)| sequence);
        if activity.last_sequence <= previous {
            return;
        }
        let count = activity.ages_us.len() as u64;
        let first = activity.last_sequence.saturating_sub(count);
        if previous < first
            || self
                .key_cursor
                .is_some_and(|(generation, _)| generation != activity.generation)
        {
            // There are unobserved events. Do not bridge the gap in the practice clock.
            self.practice.break_playing();
        }
        self.key_cursor = Some((activity.generation, activity.last_sequence));
        let mut changed = false;
        for age in activity
            .ages_us
            .into_iter()
            .skip(previous.saturating_sub(first) as usize)
        {
            if let Some(at) = now.checked_sub(Duration::from_micros(age)) {
                changed |= self.practice.key_activity(at);
            }
        }
        if changed {
            self.last_activity = now;
            self.context_revision += 1;
            if now.duration_since(self.last_activity_checkpoint) >= Duration::from_secs(5) {
                self.last_activity_checkpoint = now;
                self.session_unsaved = true;
            }
            self.publish(Event::Practice(self.practice.snapshot(now)));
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
            if self.practice.snapshot(now).session_running {
                self.practice.finish(now);
                self.session_unsaved = true;
            }
            self.change_practice(now, |practice| *practice = Practice::new(&selection));
        } else {
            self.practice.select(selection.exercise_index, now);
        }
        self.pending_exercise_tempo = exercise_tempo(&selection);
        self.selection = selection.clone();
        self.practice_changed();
        let practice = self.practice.snapshot(now);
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
    let mut selection: LessonSelection = match File::open(path) {
        Ok(file) => serde_json::from_reader(file.take(STORED_LESSON_LIMIT as u64))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => LessonSelection::default(),
        Err(e) => return Err(e),
    };
    if let Some(lesson) = &mut selection.lesson {
        lesson.validate().map_err(io::Error::other)?;
        lesson.assign_ids();
        if selection.current_exercise().is_none() {
            return Err(io::Error::other("Saved exercise index is out of bounds."));
        }
    }
    Ok(selection)
}
