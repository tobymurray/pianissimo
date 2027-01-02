use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use futures_util::StreamExt;
use pianissimo_domain::{
    Event, EventFrame, ExerciseCapture, KeyActivity, LessonSelection, Metronome, Piano,
    PracticeAction, PracticePhase, Recorder, RecorderObservation, Recording, SessionRecord,
    SessionStatus, Snapshot, API,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::client::IntoClientRequest};

use crate::{
    http::{router, Access},
    state::App,
};

struct Fixture {
    _dir: tempfile::TempDir,
    app: App,
    endpoint: String,
    web: tokio::task::JoinHandle<()>,
    client: reqwest::Client,
}

impl Fixture {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<title>Pianissimo</title>").unwrap();
        let app = App::open(
            dir.path().join("daemon.sock"),
            dir.path().join("recordings"),
            dir.path().join("lesson.json"),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("{}{}", listener.local_addr().unwrap(), API);
        let router = router(
            app.clone(),
            dir.path(),
            Access {
                bind: Ipv4Addr::LOCALHOST,
                prefix: 24,
                hostname: None,
            },
        );
        let web = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            _dir: dir,
            app,
            endpoint,
            web,
            client: reqwest::Client::new(),
        }
    }
    fn http(&self, path: &str) -> String {
        format!("http://{}{path}", self.endpoint)
    }
    fn ws(&self) -> String {
        format!("ws://{}/events", self.endpoint)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.web.abort();
    }
}

fn lesson() -> Value {
    json!({
        "schema_version": 1, "title": "New lesson <script>", "exercises": [
            { "title": "First", "tempo": 80, "meter": "4/4", "repetitions": 2 },
            { "title": "Second", "content": {"type": "text", "text": "A generic exercise"} }
        ]
    })
}

fn select_recordable_exercise(app: &App) {
    let lesson = serde_json::from_value(json!({
        "schema_version": 1, "id": "warm-up", "title": "Fixture",
        "exercises": [{"id": "g-major-scale", "title": "First", "recording": true}]
    }))
    .unwrap();
    app.model()
        .select(
            LessonSelection {
                lesson: Some(lesson),
                exercise_index: 0,
            },
            true,
        )
        .unwrap();
}

#[tokio::test]
async fn lesson_api_validates_persists_and_rejects_cross_origin_requests() {
    let setup = Fixture::start().await;
    let index = setup.endpoint.strip_suffix(API).unwrap();
    let navigation = setup
        .client
        .get(format!("http://{index}/"))
        .header("Sec-Fetch-Site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(navigation.status(), 200);
    let path = setup.http("/lesson");
    let initial: LessonSelection = setup
        .client
        .get(&path)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(initial, LessonSelection::default());
    let response = setup
        .client
        .put(&path)
        .json(&lesson())
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    let response = setup
        .client
        .put(&path)
        .header("Origin", "http://example.org")
        .json(&lesson())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
    let response = setup
        .client
        .delete(&path)
        .header("Sec-Fetch-Site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
    let response = setup
        .client
        .get(&path)
        .header("Host", "public.example.org")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
    let mut foreign_ws = setup.ws().into_client_request().unwrap();
    foreign_ws
        .headers_mut()
        .insert("Origin", "http://example.org".parse().unwrap());
    assert!(connect_async(foreign_ws).await.is_err());
    let response = setup
        .client
        .put(&path)
        .json(&json!({"schema_version":2,"title":"bad","exercises":[]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 422);
    let response = setup
        .client
        .put(&path)
        .header("Content-Type", "application/json")
        .body(vec![b'x'; pianissimo_domain::LESSON_LIMIT + 1])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 413);
    let response = setup
        .client
        .post(setup.http("/lesson/navigation"))
        .json(&json!({"direction":"next"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response
            .json::<LessonSelection>()
            .await
            .unwrap()
            .exercise_index,
        1
    );
    let reloaded = App::open(
        setup.app.daemon.clone(),
        setup.app.recordings.clone(),
        setup._dir.path().join("lesson.json"),
    )
    .unwrap();
    assert_eq!(reloaded.model().selection.exercise_index, 1);
    assert_eq!(
        reloaded.model().selection.current_exercise().unwrap().title,
        "Second"
    );
    let response = setup.client.delete(&path).send().await.unwrap();
    assert!(response
        .json::<LessonSelection>()
        .await
        .unwrap()
        .lesson
        .is_none());
}

async fn frame<S>(socket: &mut S) -> EventFrame
where
    S: futures_util::Stream<
            Item = Result<
                tokio_tungstenite::tungstenite::Message,
                tokio_tungstenite::tungstenite::Error,
            >,
        > + Unpin,
{
    let message = tokio::time::timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

#[tokio::test]
async fn websocket_snapshots_then_deltas_then_fresh_snapshot_on_reconnect() {
    let setup = Fixture::start().await;
    let (mut socket, _) = connect_async(setup.ws()).await.unwrap();
    assert!(matches!(frame(&mut socket).await.event, Event::Snapshot(_)));
    setup
        .client
        .put(setup.http("/lesson"))
        .json(&lesson())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let lesson_frame = frame(&mut socket).await;
    assert!(matches!(lesson_frame.event, Event::LessonChanged { .. }));
    let mut recorder = Recorder {
        piano: Piano::Ready {
            metronome: Metronome {
                bpm: 80,
                tempo_unit: "quarter".into(),
                beat: "4/4".into(),
                volume: 5,
                running: false,
                accented: true,
            },
        },
        recording: true,
        recordings_revision: 1,
        ..Recorder::default()
    };
    setup.app.model().observe_recorder(recorder.clone());
    let piano = frame(&mut socket).await;
    assert_eq!(piano.revision, lesson_frame.revision + 1);
    assert!(matches!(piano.event, Event::Piano(Piano::Ready { .. })));
    assert!(matches!(frame(&mut socket).await.event, Event::Recording(update) if update.active));
    let Piano::Ready { metronome } = &mut recorder.piano else {
        unreachable!()
    };
    metronome.bpm = 90;
    setup.app.model().observe_recorder(recorder.clone());
    assert!(matches!(frame(&mut socket).await.event, Event::Metronome(metro) if metro.bpm == 90));
    setup
        .client
        .post(setup.http("/practice"))
        .json(&json!({"action":"start"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        matches!(frame(&mut socket).await.event, Event::Practice(practice) if practice.session_running)
    );
    socket.close(None).await.unwrap();
    setup
        .client
        .post(setup.http("/lesson/navigation"))
        .json(&json!({"direction":"next"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let (mut reconnected, _) = connect_async(setup.ws()).await.unwrap();
    let Event::Snapshot(snapshot) = frame(&mut reconnected).await.event else {
        panic!("expected fresh snapshot")
    };
    assert_eq!(snapshot.recorder, recorder);
    assert_eq!(snapshot.selection.exercise_index, 1);
    assert!(snapshot.practice.session_running);
    let via_http = setup
        .client
        .get(setup.http("/state"))
        .send()
        .await
        .unwrap()
        .json::<Snapshot>()
        .await
        .unwrap();
    assert_eq!(via_http.selection, snapshot.selection);
    let failed = setup
        .client
        .post(setup.http("/metronome"))
        .json(&json!({"command":"tempo","bpm":110}))
        .send()
        .await
        .unwrap();
    assert_eq!(failed.status(), 503);
    assert!(matches!(
        frame(&mut reconnected).await.event,
        Event::Piano(Piano::Offline)
    ));
    assert!(
        matches!(frame(&mut reconnected).await.event, Event::Recording(update) if !update.active)
    );
    assert!(
        matches!(frame(&mut reconnected).await.event, Event::OperationFailed { operation, .. } if operation == "metronome")
    );
}

const MIDI: &[u8] =
    b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x00\x60MTrk\x00\x00\x00\x04\x00\xff\x2f\x00";

/// A complete metadata file, with the fields of `practice` when the take has any.
fn take_metadata(id: &str, practice: Value) -> Value {
    let metronome = |running| {
        json!({"bpm": 80, "tempo_unit": "quarter", "beat": "4/4", "volume": 5,
            "running": running, "accented": true})
    };
    let mut metadata = json!({
        "schema_version": 3, "take_id": id,
        "recording_started_at": "2026-12-30T16:25:30.000000Z",
        "recording_stopped_at": "2026-12-30T16:25:33.250000Z", "elapsed_us": 3_250_000,
        "student_comments": null, "completed_repetitions": null,
        "timing": {"midi_events": "measured", "metronome_changes": "estimated",
            "metronome_beats": "unavailable"},
        "midi_zero_offset_us": 1200, "midi_tick_us": 50, "pedals_at_start": {},
        "released_by_recorder": {"notes": [], "pedals": []},
        "metronome_at_start": {"observed_at_us": -90_000, "state": metronome(true)},
        "metronome_changes": [
            {"not_before_us": -100_000, "observed_at_us": 410_000, "state": metronome(false)}
        ],
        "metronome_beats_us": null
    });
    for field in [
        "session_id",
        "take_number",
        "lesson_id",
        "lesson_title",
        "exercise",
        "progress_at_start",
        "progress_at_stop",
    ] {
        metadata[field] = practice[field].clone();
    }
    metadata
}

#[tokio::test]
async fn export_holds_the_lesson_the_session_and_only_its_own_takes() {
    let setup = Fixture::start().await;
    let post = |path: &str, body: Value| {
        let request = setup.client.post(setup.http(path)).json(&body);
        async move { request.send().await.unwrap() }
    };
    let mut prescribed = lesson();
    prescribed["exercises"][0]["assessment"] = json!({
        "bars": 1, "onset_tolerance_ms": 60,
        "events": [{"bar": 1, "beat": 2.5, "pitches": [48, 52, 55], "pitch_match": "exact",
            "alternative_voicings": [[52, 55, 60]]}]
    });
    setup
        .client
        .put(setup.http("/lesson"))
        .json(&prescribed)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let early = json!({"action": "comment", "exercise_id": "e1-first", "comment": "Too early"});
    assert_eq!(post("/practice", early).await.status(), 422);
    let started = post("/practice", json!({"action": "start"})).await;
    let state: Value = started.json().await.unwrap();
    let session = state["session_id"].as_str().unwrap().to_string();
    for body in [
        json!({"action": "complete"}),
        json!({"action": "comment", "exercise_id": "e1-first", "comment": " Left hand lagged. "}),
    ] {
        post("/practice", body).await.error_for_status().unwrap();
    }

    let day = setup
        .app
        .recordings
        .join(&session[..4])
        .join(&session[..10]);
    std::fs::create_dir_all(&day).unwrap();
    let mut exercise = setup
        .app
        .model()
        .selection
        .lesson
        .clone()
        .unwrap()
        .exercises[0]
        .clone();
    exercise.repetitions = 7;
    let write_take = |time: &str, session_id: &str, number: u32| {
        let id = format!("{}_{time}__new-lesson-script__e1-first", &session[..10]);
        let progress = json!({"target_repetitions": 2, "completed_repetitions": 0,
            "session_elapsed_us": 10, "active_practice_us": 10});
        let mut metadata = take_metadata(
            &id,
            json!({"session_id": session_id, "take_number": number,
                "lesson_id": "new-lesson-script", "lesson_title": "New lesson",
                "exercise": exercise, "progress_at_start": progress, "progress_at_stop": progress}),
        );
        let started = format!("2026-12-30T{}.000000Z", time.replace('-', ":"));
        metadata["recording_started_at"] = json!(started);
        std::fs::write(day.join(format!("{id}.mid")), MIDI).unwrap();
        let text = metadata.to_string();
        std::fs::write(day.join(format!("{id}.json")), &text).unwrap();
        (id, text)
    };
    let (second, _) = write_take("16-30-00", &session, 3);
    let (first, first_metadata) = write_take("16-25-30", &session, 1);
    write_take("16-20-00", "2026-12-30_09-00-00", 1);
    // Metadata that names another recording can't be trusted to describe this one.
    let (copied, _) = write_take("16-40-00", &session, 4);
    std::fs::write(day.join(format!("{copied}.json")), &first_metadata).unwrap();

    let path = setup.http(&format!("/sessions/{session}/export"));
    setup.app.model().observe_recorder(Recorder {
        recording: true,
        ..Recorder::default()
    });
    let busy = setup.client.get(&path).send().await.unwrap();
    assert_eq!(busy.status(), 409);
    setup.app.model().observe_recorder(Recorder::default());

    let response = setup.client.get(&path).send().await.unwrap();
    assert_eq!(response.headers()["Content-Type"], "application/zip");
    let started = state_started(&setup).await;
    assert_eq!(
        response.headers()["Content-Disposition"],
        format!("attachment; filename=\"pianissimo-session-{started}-{session}.zip\"").as_str()
    );
    let bytes = response.bytes().await.unwrap();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut names: Vec<_> = archive
        .file_names()
        .map(|name| name.unwrap().into_owned())
        .collect();
    names.sort_unstable();
    let mut expected = vec![
        "COMPETENCY.md".into(),
        "README.md".into(),
        "competency.json".into(),
        "lesson.json".into(),
        "session.json".into(),
    ];
    for id in [&first, &second] {
        expected.extend([
            format!("takes/e1-first/{id}.json"),
            format!("takes/e1-first/{id}.mid"),
        ]);
    }
    expected.sort_unstable();
    assert_eq!(names, expected);
    let mut read = |name: &str| {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut archive.by_name(name).unwrap(), &mut bytes).unwrap();
        bytes
    };
    assert_eq!(read(&format!("takes/e1-first/{first}.mid")), MIDI);
    assert_eq!(
        read(&format!("takes/e1-first/{first}.json")),
        first_metadata.as_bytes()
    );
    let exported: Value = serde_json::from_slice(&read("lesson.json")).unwrap();
    assert_eq!(
        exported["exercises"][0]["assessment"],
        prescribed["exercises"][0]["assessment"]
    );
    let manifest: Value = serde_json::from_slice(&read("session.json")).unwrap();
    assert_eq!(manifest["schema_version"], 2);
    assert_eq!(manifest["session_id"], session.as_str());
    assert_eq!(manifest["lesson_id"], exported["id"]);
    assert_eq!(manifest["status"], "in_progress");
    assert_eq!(manifest["ended_at"], Value::Null);
    assert!(manifest["active_practice_us"].as_u64() <= manifest["elapsed_us"].as_u64());
    let [practiced, untouched] = &manifest["exercises"].as_array().unwrap()[..] else {
        panic!("every exercise of the lesson is reported")
    };
    assert_eq!(practiced["exercise_id"], "e1-first");
    assert_eq!(practiced["completed_repetitions"], 1);
    assert_eq!(practiced["completion_status"], "partial");
    assert_eq!(practiced["student_comments"], "Left hand lagged.");
    assert_eq!(practiced["take_ids"], json!([first, second]));
    assert_eq!(untouched["completion_status"], "not_started");
    assert_eq!(untouched["active_practice_us"], 0);
    assert_eq!(untouched["student_comments"], Value::Null);
    assert_eq!(untouched["take_ids"], json!([]));
    let takes = manifest["takes"].as_array().unwrap();
    assert_eq!(takes.len(), 2);
    assert_eq!(takes[1]["take_number"], 3);
    for take in takes {
        // The index, the paths, and the files they lead to all describe one take.
        assert_eq!(take["exercise_id"], "e1-first");
        read(take["midi_path"].as_str().unwrap());
        let metadata = read(take["metadata_path"].as_str().unwrap());
        let metadata: Value = serde_json::from_slice(&metadata).unwrap();
        for field in [
            "take_id",
            "take_number",
            "recording_started_at",
            "elapsed_us",
        ] {
            assert_eq!(metadata[field], take[field], "{field}");
        }
        for field in ["session_id", "lesson_id"] {
            assert_eq!(metadata[field], manifest[field], "{field}");
        }
    }

    for id in ["2026-12-30_09-00-00", "..%2F..%2Flesson", "nonsense"] {
        let missing = setup.http(&format!("/sessions/{id}/export"));
        assert_eq!(
            setup.client.get(missing).send().await.unwrap().status(),
            404
        );
    }
}

/// The start of the only session, as it appears in the name of its export.
async fn state_started(setup: &Fixture) -> String {
    let request = setup.client.get(setup.http("/sessions"));
    let sessions: Vec<SessionRecord> = request.send().await.unwrap().json().await.unwrap();
    let compact = sessions[0].started_at.replace(['-', ':'], "");
    format!("{}Z", compact.split_once('.').unwrap().0)
}

#[tokio::test]
async fn sessions_survive_a_new_lesson_and_a_restart() {
    let setup = Fixture::start().await;
    select_recordable_exercise(&setup.app);
    let sessions = || {
        let request = setup.client.get(setup.http("/sessions"));
        async move {
            let response = request.send().await.unwrap();
            response.json::<Vec<SessionRecord>>().await.unwrap()
        }
    };
    let start = || async {
        let request = setup.client.post(setup.http("/practice"));
        let response = request.json(&json!({"action": "start"})).send().await;
        response.unwrap().error_for_status().unwrap();
        setup.app.save_sessions().await.unwrap();
    };
    assert!(sessions().await.is_empty());
    start().await;
    let live = sessions().await;
    assert_eq!(live[0].status, SessionStatus::InProgress);
    // Another lesson ends the session, whose own lesson stays with it.
    setup
        .client
        .put(setup.http("/lesson"))
        .json(&lesson())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    // Without a new session, nothing else would have it saved.
    assert!(setup.app.model().session_unsaved());
    setup.app.save_sessions().await.unwrap();
    let ended = sessions().await;
    assert_eq!(ended[0].session_id, live[0].session_id);
    assert_eq!(ended[0].status, SessionStatus::Finished);
    assert_eq!(ended[0].lesson_id, "warm-up");

    // Started within the same second or not, the next session gets its own ID.
    start().await;
    setup.app.model().interrupt_session();
    setup.app.save_sessions().await.unwrap();
    let after = sessions().await;
    assert_eq!(after.len(), 2);
    assert_ne!(after[0].session_id, after[1].session_id);
    assert_eq!(after[0].status, SessionStatus::Interrupted);
    assert_eq!(after[0].lesson_id, "new-lesson-script");
}

#[tokio::test]
async fn a_forgotten_session_ends_at_its_last_activity() {
    let setup = Fixture::start().await;
    select_recordable_exercise(&setup.app);
    let mut model = setup.app.model();
    model.practice(PracticeAction::Start).unwrap();
    let hours = |hours: u64| std::time::Instant::now() + Duration::from_secs(hours * 3600);
    model.end_idle_session(hours(1));
    assert!(model.snapshot().practice.session_running);
    model.recorder.recording = true;
    model.end_idle_session(hours(3));
    assert!(model.snapshot().practice.session_running);
    model.recorder.recording = false;
    model.end_idle_session(hours(3));
    let practice = model.snapshot().practice;
    assert!(practice.session_finished);
    assert!(practice.session_us < 60_000_000 && practice.active_us < 60_000_000);
}

#[tokio::test]
async fn takes_move_the_session_and_a_failed_start_leaves_none_behind() {
    let setup = Fixture::start().await;
    select_recordable_exercise(&setup.app);
    let exercise = setup.app.model().selection.exercise_recording().unwrap();
    let failed = setup
        .client
        .post(setup.http("/recordings/capture"))
        .json(&json!({"action": "start", "exercise": exercise}))
        .send()
        .await
        .unwrap();
    assert_eq!(failed.status(), 503);
    let context = |setup: &Fixture| setup.app.model().stale_context().unwrap();
    assert!(context(&setup).context.is_none());
    setup.app.save_sessions().await.unwrap();
    assert!(!setup.app.recordings.join("sessions").exists());

    // A take started at the piano resumes the clock of a paused session.
    let practice = |action| setup.app.model().practice(action).unwrap();
    practice(PracticeAction::Start);
    let paused = practice(PracticeAction::Pause);
    let session_id = paused.session_id.unwrap();
    let observe = |capture| {
        let mut model = setup.app.model();
        let context_token = model.stale_context().map(|update| update.token);
        model.observe_recorder(Recorder {
            exercise_capture: Some(capture),
            context_token,
            ..Recorder::default()
        });
        model.stale_context()
    };
    let recording = observe(ExerciseCapture::Recording {
        exercise: exercise.clone(),
    });
    let active = recording.unwrap().context.unwrap();
    assert_eq!(active.practice.phase, PracticePhase::Active);
    assert_eq!(active.link(), exercise);
    let saved = |session_id: &str, take_number| ExerciseCapture::Saved {
        exercise: exercise.clone(),
        id: "2026-12-30_10-20-00__warm-up__g-major-scale".into(),
        session_id: session_id.into(),
        take_number,
    };
    let next = observe(saved(&session_id, 4)).unwrap().context.unwrap();
    assert_eq!(next.last_take_number, 4);
    assert!(observe(saved("2026-12-30_09-00-00", 9)).is_none());
}

#[tokio::test]
async fn recordings_list_and_download_ignore_trash_symlinks_and_incomplete_files() {
    let setup = Fixture::start().await;
    let day = setup.app.recordings.join("2026/2026-12-30");
    std::fs::create_dir_all(&day).unwrap();
    let id = "2026-12-30_11-25-30";
    let midi = MIDI;
    std::fs::write(day.join(format!("{id}.mid")), midi).unwrap();
    let sidecar = take_metadata(id, Value::Null);
    std::fs::write(day.join(format!("{id}.json")), sidecar.to_string()).unwrap();
    let old_id = "2026-12-30_11-25-29";
    std::fs::write(day.join(format!("{old_id}.mid")), midi).unwrap();
    std::fs::write(day.join("2026-12-30_11-25-31.json"), sidecar.to_string()).unwrap();
    std::fs::write(day.join(".pianissimo-unfinished.mid.tmp"), midi).unwrap();
    std::os::unix::fs::symlink(
        day.join(format!("{id}.mid")),
        day.join("2026-12-30_11-25-32.mid"),
    )
    .unwrap();
    let trash = setup.app.recordings.join(".trash");
    std::fs::create_dir(&trash).unwrap();
    std::fs::write(trash.join("2026-12-30_11-25-33.mid"), midi).unwrap();
    let list = setup
        .client
        .get(setup.http("/recordings"))
        .send()
        .await
        .unwrap()
        .json::<Vec<Recording>>()
        .await
        .unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, id);
    assert_eq!(list[0].duration_ms, Some(3250));
    assert_eq!(list[0].metronome_at_start.as_ref().unwrap().bpm, 80);
    assert_eq!(list[0].metronome_changes, Some(1));
    assert_eq!(list[1].duration_ms, Some(0));
    assert!(!list[1].has_metadata);
    let download = setup
        .client
        .get(setup.http(&format!("/recordings/{id}/midi")))
        .send()
        .await
        .unwrap();
    assert!(download.headers().contains_key("Content-Disposition"));
    assert_eq!(&download.bytes().await.unwrap()[..], midi);
    let download = setup
        .client
        .get(setup.http(&format!("/recordings/{id}/metadata")))
        .send()
        .await
        .unwrap();
    assert_eq!(download.json::<Value>().await.unwrap(), sidecar);
    for path in [
        "/recordings/..%2Fetc%2Fpasswd/midi",
        "/recordings/2026-12-30_11-25-32/midi",
        "/recordings/2026-12-30_11-25-31/metadata",
    ] {
        assert_eq!(
            setup
                .client
                .get(setup.http(path))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }
}

#[tokio::test]
async fn metronome_command_waits_for_an_in_progress_observation() {
    let setup = Fixture::start().await;
    let observation = setup.app.instrument_lock.lock().await;
    let request = setup
        .client
        .post(setup.http("/metronome"))
        .json(&json!({"command":"tempo","bpm":86}));
    let response = tokio::spawn(async move { request.send().await.unwrap() });
    tokio::time::timeout(Duration::from_secs(3), async {
        while setup.app.command_lock.try_lock().is_ok() {
            assert!(!response.is_finished());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(!response.is_finished());
    drop(observation);
    // There is no daemon in this fixture, so the command reaches the socket and fails there.
    assert_eq!(response.await.unwrap().status(), 503);
}

#[tokio::test]
async fn capture_rejects_stale_or_unmarked_exercises_and_unsafe_ids() {
    let setup = Fixture::start().await;
    select_recordable_exercise(&setup.app);
    let exercise = setup.app.model().selection.exercise_recording().unwrap();
    let path = setup.http("/recordings/capture");
    let invalid = setup
        .client
        .post(&path)
        .json(&json!({"action":"discard", "id":"../../arbitrary.mid"}))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), 422);
    let stale = setup
        .client
        .post(&path)
        .json(&json!({"action":"start", "exercise":exercise}))
        .header("Origin", "http://example.org")
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), 403);

    setup
        .client
        .put(setup.http("/lesson"))
        .json(&lesson())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let invalid = setup
        .client
        .post(&path)
        .json(&json!({"action":"start", "exercise":exercise}))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), 409);
}

#[tokio::test]
async fn practice_clocks_follow_recorder_input_without_a_take() {
    let setup = Fixture::start().await;
    setup
        .client
        .put(setup.http("/lesson"))
        .json(&lesson())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    setup.app.model().practice(PracticeAction::Start).unwrap();
    let observe_keys = |last_sequence| {
        setup.app.model().observe_instrument(RecorderObservation {
            recorder: Recorder::default(),
            key_activity: Some(KeyActivity {
                generation: 1,
                last_sequence,
                ages_us: vec![10_000, 0],
            }),
        });
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    observe_keys(2);
    observe_keys(2);
    let first: Value = setup
        .client
        .get(setup.http("/practice"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["active_us"], 10_000);
    assert_eq!(first["exercise_active_us"], 10_000);

    setup
        .client
        .post(setup.http("/lesson/navigation"))
        .json(&json!({"direction": "next"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    observe_keys(4);
    let second: Value = setup
        .client
        .get(setup.http("/practice"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second["active_us"], 20_000);
    assert_eq!(second["exercise_active_us"], 10_000);
    assert_eq!(second["phase"], "active");
}

#[tokio::test]
async fn exercise_tempo_follows_selection_and_reconnect_without_overwriting_manual_tempo() {
    use crate::instrument;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::UnixListener,
    };

    let setup = Fixture::start().await;
    let listener = UnixListener::bind(&setup.app.daemon).unwrap();
    let piano = std::sync::Arc::new(std::sync::Mutex::new(Recorder {
        piano: Piano::Ready {
            metronome: Metronome {
                bpm: 108,
                tempo_unit: "quarter".into(),
                beat: "4/4".into(),
                volume: 5,
                running: true,
                accented: false,
            },
        },
        recording: true,
        ..Recorder::default()
    }));
    let commands = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let fake = {
        let piano = piano.clone();
        let commands = commands.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut line = String::new();
                BufReader::new(&mut socket)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                let reply = if line.trim() == "observe" {
                    serde_json::to_value(&*piano.lock().unwrap()).unwrap()
                } else {
                    let bpm: u16 = line.trim().strip_prefix("tempo ").unwrap().parse().unwrap();
                    let mut piano = piano.lock().unwrap();
                    let Piano::Ready { metronome } = &mut piano.piano else {
                        unreachable!()
                    };
                    metronome.bpm = bpm;
                    commands.lock().unwrap().push(bpm);
                    json!({"ok": true})
                };
                socket
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        })
    };

    let sync_tempo = || async {
        let _guard = setup.app.instrument_lock.lock().await;
        let observed = instrument::observe(&setup.app.daemon).await.unwrap();
        setup.app.model().observe_instrument(observed);
        instrument::apply_exercise_tempo(&setup.app).await;
    };
    let selected = json!({"schema_version": 1, "title": "Tempo test", "exercises": [
        {"title":"Warm-up", "tempo":66, "meter":"3/4"},
        {"title":"Pulse", "tempo":92},
        {"title":"Free tempo"}
    ]});
    setup
        .client
        .put(setup.http("/lesson"))
        .json(&selected)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    sync_tempo().await;
    assert!(
        commands.lock().unwrap().is_empty(),
        "A recording is in progress."
    );

    piano.lock().unwrap().recording = false;
    sync_tempo().await;
    assert_eq!(*commands.lock().unwrap(), [66]);
    let after_default = setup.app.model().snapshot().recorder;
    let metronome = after_default.piano.metronome().unwrap();
    assert_eq!(metronome.beat, "4/4");
    assert!(metronome.running);

    let navigate = |direction| {
        setup
            .client
            .post(setup.http("/lesson/navigation"))
            .json(&json!({"direction": direction}))
            .send()
    };
    navigate("next").await.unwrap().error_for_status().unwrap();
    sync_tempo().await;
    assert_eq!(*commands.lock().unwrap(), [66, 92]);

    navigate("next").await.unwrap().error_for_status().unwrap();
    sync_tempo().await;
    assert_eq!(*commands.lock().unwrap(), [66, 92]);

    navigate("previous")
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    setup
        .client
        .post(setup.http("/metronome"))
        .json(&json!({"command":"tempo", "bpm":73}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    sync_tempo().await;
    assert_eq!(*commands.lock().unwrap(), [66, 92, 73]);

    setup.app.model().observe_recorder(Recorder {
        piano: Piano::Disconnected,
        ..Recorder::default()
    });
    sync_tempo().await;
    assert_eq!(*commands.lock().unwrap(), [66, 92, 73, 92]);
    fake.abort();
}

#[tokio::test]
async fn launched_check_in_scores_saved_midi_and_exports_the_same_evidence() {
    use midly::{
        Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind,
    };
    use pianissimo_domain::competency::{CompetencyProfile, Criteria};
    let setup = Fixture::start().await;
    let result = setup
        .client
        .post(setup.http("/competencies/launch"))
        .json(&json!({
            "skill_id":"scale-major-c-right-1oct", "purpose":"independent"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let selection: LessonSelection = result.json().await.unwrap();
    let lesson = selection.lesson.unwrap();
    let exercise = &lesson.exercises[0];
    let snapshot = exercise
        .check_in
        .as_ref()
        .unwrap()
        .snapshot
        .as_ref()
        .unwrap();
    assert_eq!(lesson.id.as_deref(), Some("competency-check-in"));
    let Criteria::Midi {
        tempo_bpm,
        subdivision,
        moments,
        ..
    } = &snapshot.criteria
    else {
        panic!()
    };
    let ticks = 1_200_000 / (u32::from(*tempo_bpm) * u32::from(*subdivision));
    let mut track = Vec::new();
    let mut previous = 0;
    for moment in moments {
        let on = u32::from(moment.step) * ticks;
        for (at, message) in [
            (
                on,
                MidiMessage::NoteOn {
                    key: moment.pitches[0].into(),
                    vel: 70.into(),
                },
            ),
            (
                on + ticks / 2,
                MidiMessage::NoteOff {
                    key: moment.pitches[0].into(),
                    vel: 0.into(),
                },
            ),
        ] {
            track.push(TrackEvent {
                delta: (at - previous).into(),
                kind: TrackEventKind::Midi {
                    channel: 0.into(),
                    message,
                },
            });
            previous = at;
        }
    }
    track.push(TrackEvent {
        delta: 0.into(),
        kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
    });
    let mut midi = Smf::new(Header::new(
        Format::SingleTrack,
        Timing::Metrical(10_000.into()),
    ));
    midi.tracks.push(track);
    let session = setup
        .app
        .model()
        .practice(PracticeAction::Start)
        .unwrap()
        .session_id
        .unwrap();
    let day = setup
        .app
        .recordings
        .join(&session[..4])
        .join(&session[..10]);
    std::fs::create_dir_all(&day).unwrap();
    let id = format!("{session}__competency-check-in__check-in");
    midi.save(day.join(format!("{id}.mid"))).unwrap();
    let mut metadata = take_metadata(
        &id,
        json!({"session_id":session, "lesson_id":lesson.id,
        "lesson_title":lesson.title,"exercise":exercise, "take_number":1}),
    );
    metadata["elapsed_us"] = json!(10_000_000);
    metadata["recording_started_at"] = json!(jiff::Timestamp::now().to_string());
    std::fs::write(day.join(format!("{id}.json")), metadata.to_string()).unwrap();
    setup
        .app
        .model()
        .practice(PracticeAction::FinishSession)
        .unwrap();
    setup.app.save_sessions().await.unwrap();

    let read_profile = || async {
        setup
            .client
            .get(setup.http("/competencies/profile"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<CompetencyProfile>()
            .await
            .unwrap()
    };
    let profile = read_profile().await;
    let entry = &profile.competencies["scale-major-c-right-1oct"];
    assert_eq!(entry.level.number, 2);
    assert!(entry.maximum_comfortable_bpm.is_none());
    let evidence = &entry.evidence[0];
    let reference = evidence.recording.as_ref().unwrap();
    assert_eq!(reference.take_id, id);
    assert_eq!(reference.session_id, session);
    for (board_level, should_match) in [("abrsm/initial", true), ("rcm/1", false)] {
        let checklist: Value = setup
            .client
            .get(setup.http(&format!("/competencies/syllabuses/{board_level}")))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let matching: Vec<_> = checklist["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["evidence"]["evidence_id"] == evidence.id)
            .collect();
        assert_eq!(matching.len(), usize::from(should_match));
        if let Some(row) = matching.first() {
            assert_eq!(row["evidence"]["pace_reached"], true);
            assert_eq!(row["evidence"]["pedal_used"], false);
        }
    }
    setup
        .client
        .post(setup.http("/competencies/comfort"))
        .json(&json!({
            "evidence_id":evidence.id,"comfortable":true,"comment":"Easy pulse."
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        read_profile().await.competencies["scale-major-c-right-1oct"].maximum_comfortable_bpm,
        Some(*tempo_bpm)
    );

    let path = format!("/sessions/{session}/export");
    let bytes = setup
        .client
        .get(setup.http(&path))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let exported: Value = serde_json::from_reader(zip.by_name("competency.json").unwrap()).unwrap();
    assert_eq!(exported["assessments"][0]["id"], evidence.id);
    assert_eq!(exported["comfort_reports"][0]["comfortable"], true);
    assert!(zip.by_name(&reference.midi_path).is_ok());
    assert!(zip.by_name(&reference.metadata_path).is_ok());
}

#[tokio::test]
async fn instructor_import_is_idempotent_and_keeps_provenance() {
    let setup = Fixture::start().await;
    let path = setup.http("/competencies/instructor");
    let assessment = json!({
        "schema_version":1, "id":"ear-check-in", "skill_id":"musicianship-ear",
        "revision":1, "purpose":"guided", "assessor":"Studio instructor",
        "rationale":"The learner reproduced the rhythm and contour.",
        "context":"Echoing an unfamiliar phrase", "performed_at":jiff::Timestamp::now().as_second(),
        "source":{"type":"observation","reference":"Studio lesson note 12"},
        "rubric_met":[true,true]
    });
    for _ in 0..2 {
        let result = setup
            .client
            .post(&path)
            .json(&assessment)
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), 204);
    }
    let mut revised = assessment.clone();
    revised["rationale"] = json!("A different assessment.");
    assert_eq!(
        setup
            .client
            .post(&path)
            .json(&revised)
            .send()
            .await
            .unwrap()
            .status(),
        422
    );
    let profile: Value = setup
        .client
        .get(setup.http("/competencies/profile"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let ear = &profile["competencies"]["musicianship-ear"];
    assert_eq!(ear["level"]["number"], 1);
    assert_eq!(ear["evidence"].as_array().unwrap().len(), 1);
    assert_eq!(ear["evidence"][0]["source_type"], "instructor");
    assert_eq!(
        ear["evidence"][0]["assessment"]["source"]["reference"],
        "Studio lesson note 12"
    );
}
