use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use futures_util::StreamExt;
use pianissimo_domain::{
    Event, EventFrame, LessonSelection, Metronome, Piano, Recorder, Recording, Snapshot, API,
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
        exercise_capture: None,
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

#[tokio::test]
async fn recordings_list_and_download_ignore_trash_symlinks_and_incomplete_files() {
    let setup = Fixture::start().await;
    let day = setup.app.recordings.join("2026/2026-12-30");
    std::fs::create_dir_all(&day).unwrap();
    let id = "2026-12-30_11-25-30";
    let midi = b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x00\x60MTrk\x00\x00\x00\x04\x00\xff\x2f\x00";
    std::fs::write(day.join(format!("{id}.mid")), midi).unwrap();
    let sidecar = json!({
        "version": 1, "recording_started_at": "2026-12-30T16:25:30Z", "elapsed_us": 3_250_000,
        "metronome_at_start": {"bpm": 80, "tempo_unit":"quarter", "beat":"4/4", "volume":5,"running":true,"accented":true},
        "metronome_changes": [{}],
    });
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
        setup.app.model().observe_recorder(observed);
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
