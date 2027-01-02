use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket},
        ConnectInfo, DefaultBodyLimit, Path as Param, Request, State, WebSocketUpgrade,
    },
    http::{header, uri::Authority, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use pianissimo_domain::{
    reference::{self, Command as ReferenceCommand, DaemonCommand},
    ApiError, CaptureCommand, Content, EventFrame, Lesson, LessonSelection, MetronomeCommand,
    PracticeAction, API, LESSON_LIMIT,
};
use serde::Deserialize;
use tokio::{
    sync::broadcast,
    time::{interval, timeout},
};
use tower_http::services::fs::ServeFileSystemResponseBody;
use tower_http::{
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeaderLayer,
};

use crate::{instrument, recordings, state::App};

type Result<T> = std::result::Result<T, Failure>;

pub struct Failure(StatusCode, String);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(ApiError { message: self.1 })).into_response()
    }
}

fn invalid(message: impl Into<String>) -> Failure {
    Failure(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

fn not_found() -> Failure {
    Failure(StatusCode::NOT_FOUND, "Recording not found.".into())
}

fn conflict(message: &str) -> Failure {
    Failure(StatusCode::CONFLICT, message.into())
}

fn internal(error: impl std::fmt::Display) -> Failure {
    eprintln!("pianissimo-web: {error}");
    Failure(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The web service could not access its local files.".into(),
    )
}

type CheckedJson<T> = std::result::Result<Json<T>, axum::extract::rejection::JsonRejection>;

fn parse<T>(body: CheckedJson<T>) -> Result<T> {
    body.map(|Json(value)| value)
        .map_err(|error| Failure(error.status(), error.body_text()))
}

#[derive(Clone)]
pub struct Access {
    pub bind: Ipv4Addr,
    pub prefix: u8,
    pub hostname: Option<String>,
}

pub fn router(app: App, assets: &Path, access: Access) -> Router {
    let api = Router::new()
        .route("/state", get(snapshot))
        .route("/competencies", get(competency_catalog))
        .route("/competencies/profile", get(competency_profile))
        .route("/competencies/launch", post(launch_check_in))
        .route("/competencies/instructor", post(import_instructor))
        .route("/competencies/comfort", post(report_comfort))
        .route("/competencies/{skill_id}", get(competency_detail))
        .route(
            "/competencies/syllabuses/{board}/{level}",
            get(syllabus_checklist),
        )
        .route("/events", get(events))
        .route("/metronome", post(metronome))
        .route("/reference", get(reference_score).post(reference_transport))
        .route(
            "/lesson",
            get(lesson_status).put(load_lesson).delete(clear_lesson),
        )
        .route("/lesson/navigation", post(navigate))
        .route("/practice", get(practice_status).post(practice))
        .route("/recordings", get(list_recordings))
        .route("/recordings/capture", post(capture))
        .route("/recordings/{id}/{kind}", get(download_recording))
        .route("/sessions", get(list_sessions))
        .route("/sessions/{id}/export", get(export_session))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(DefaultBodyLimit::max(LESSON_LIMIT))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .with_state(app);
    Router::new()
        .nest(API, api)
        .fallback_service(ServeDir::new(assets))
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"),
        ))
        .layer(SetResponseHeaderLayer::overriding(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")))
        .layer(middleware::from_fn_with_state(access, authorize))
}

async fn authorize(State(access): State<Access>, request: Request, next: Next) -> Response {
    if let Some(peer) = request.extensions().get::<ConnectInfo<SocketAddr>>() {
        let allowed_peer = match peer.ip() {
            IpAddr::V4(ip) => {
                let mask = u32::MAX << (32 - access.prefix);
                ip.is_loopback() || (u32::from(ip) & mask == u32::from(access.bind) & mask)
            }
            _ => false,
        };
        if !allowed_peer {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let headers = request.headers();
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .and_then(|host| host.parse::<Authority>().ok());
    let valid_host = host.as_ref().is_some_and(|authority| {
        let host = authority.host();
        matches!(host, "localhost" | "127.0.0.1")
            || host.parse::<Ipv4Addr>().is_ok_and(|ip| ip == access.bind)
            || access
                .hostname
                .as_ref()
                .is_some_and(|name| host.eq_ignore_ascii_case(name))
    });
    let api_request = request.uri().path().starts_with(API);
    if !valid_host || (api_request && !same_origin(headers, host.as_ref().unwrap())) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

fn same_origin(headers: &HeaderMap, host: &Authority) -> bool {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|site| site == "cross-site" || site == "same-site")
    {
        return false;
    }
    headers.get(header::ORIGIN).is_none_or(|origin| {
        origin
            .to_str()
            .ok()
            .and_then(|origin| origin.strip_prefix("http://"))
            .and_then(|origin| origin.parse::<Authority>().ok())
            .is_some_and(|origin| {
                origin.host().eq_ignore_ascii_case(host.host())
                    && origin.port_u16().unwrap_or(80) == host.port_u16().unwrap_or(80)
            })
    })
}

async fn snapshot(State(app): State<App>) -> Json<pianissimo_domain::Snapshot> {
    Json(app.model().snapshot())
}

async fn events(State(app): State<App>, upgrade: WebSocketUpgrade) -> impl IntoResponse {
    upgrade
        .max_message_size(1024)
        .max_frame_size(1024)
        .on_upgrade(move |socket| websocket(app, socket))
}

async fn send_event(socket: &mut WebSocket, frame: &EventFrame) -> bool {
    let Ok(text) = serde_json::to_string(frame) else {
        return false;
    };
    timeout(
        Duration::from_secs(5),
        socket.send(Message::Text(text.into())),
    )
    .await
    .is_ok_and(|result| result.is_ok())
}

async fn websocket(app: App, mut socket: WebSocket) {
    let (first, mut receiver) = app.model().subscribe();
    if !send_event(&mut socket, &first).await {
        return;
    }
    let mut heartbeat = interval(Duration::from_secs(10));
    heartbeat.tick().await;
    let mut last_pong = Instant::now();
    let mut revision = first.revision;
    loop {
        tokio::select! {
            update = receiver.recv() => {
                let frame = match update {
                    Ok(frame) => frame,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let (snapshot, new_receiver) = app.model().subscribe();
                        receiver = new_receiver;
                        snapshot
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                revision = frame.revision;
                if !send_event(&mut socket, &frame).await { break; }
            }
            message = socket.recv() => {
                match message {
                    Some(Ok(Message::Pong(_))) => last_pong = Instant::now(),
                    Some(Ok(Message::Ping(_))) => {}
                    _ => break,
                }
            }
            _ = heartbeat.tick() => {
                if last_pong.elapsed() >= Duration::from_secs(35) { break; }
                if !send_event(&mut socket, &EventFrame { revision, event: pianissimo_domain::Event::Heartbeat }).await {
                    break;
                }
                if !timeout(Duration::from_secs(5), socket.send(Message::Ping(Default::default())))
                    .await.is_ok_and(|result| result.is_ok()) { break; }
            }
        }
    }
}

async fn metronome(
    State(app): State<App>,
    body: CheckedJson<MetronomeCommand>,
) -> Result<StatusCode> {
    let command = parse(body)?;
    command.validate().map_err(invalid)?;
    let _command = app.command_lock.try_lock().map_err(|_| {
        Failure(
            StatusCode::CONFLICT,
            "A metronome command is already in progress.".into(),
        )
    })?;
    let _instrument = app.instrument_lock.lock().await;
    if matches!(
        command,
        MetronomeCommand::Tempo { .. }
            | MetronomeCommand::AdjustTempo { .. }
            | MetronomeCommand::Meter { .. }
            | MetronomeCommand::Target { .. }
    ) {
        app.model().override_exercise_tempo();
    }
    if let Err(message) = instrument::apply(&app.daemon, command).await {
        let observed = instrument::observe(&app.daemon).await.unwrap_or_default();
        app.model().observe_instrument(observed);
        app.failed("metronome", &message);
        return Err(Failure(StatusCode::SERVICE_UNAVAILABLE, message));
    }
    if let Ok(observed) = instrument::observe(&app.daemon).await {
        app.model().observe_instrument(observed);
    }
    Ok(StatusCode::NO_CONTENT)
}

fn selected_score(app: &App) -> Result<(String, String)> {
    let model = app.model();
    let exercise = model
        .selection
        .current_exercise()
        .ok_or_else(|| invalid("No exercise is selected."))?;
    let Some(Content::MusicXml { xml, .. }) = &exercise.content else {
        return Err(invalid("This exercise has no MusicXML score."));
    };
    let id = exercise
        .id
        .clone()
        .ok_or_else(|| invalid("The score has no exercise identifier."))?;
    Ok((id, xml.clone()))
}

async fn reference_score(State(app): State<App>) -> Result<Json<reference::ScoreInfo>> {
    let (exercise_id, xml) = selected_score(&app)?;
    tokio::task::spawn_blocking(move || {
        let score = reference::interpret(&xml, None).map_err(invalid)?;
        Ok(Json(reference::ScoreInfo {
            exercise_id,
            printed: score.printed,
            numeric_tempo: score.numeric_tempo,
            interpreted: score.interpreted,
            has_left: score
                .notes
                .iter()
                .any(|note| note.hand == reference::Hand::Left),
            has_right: score
                .notes
                .iter()
                .any(|note| note.hand == reference::Hand::Right),
        }))
    })
    .await
    .map_err(internal)?
}

async fn reference_transport(
    State(app): State<App>,
    body: CheckedJson<ReferenceCommand>,
) -> Result<StatusCode> {
    let command = parse(body)?;
    let _instrument = app.instrument_lock.lock().await;
    let command = match command {
        ReferenceCommand::Play {
            exercise_id,
            options,
        } => {
            options.validate().map_err(invalid)?;
            let (selected, xml) = selected_score(&app)?;
            if selected != exercise_id {
                return Err(conflict("The selected exercise has changed."));
            }
            DaemonCommand::Play {
                exercise_id,
                xml,
                options,
            }
        }
        ReferenceCommand::Pause => DaemonCommand::Pause,
        ReferenceCommand::Resume => DaemonCommand::Resume,
        ReferenceCommand::Stop => DaemonCommand::Stop,
        ReferenceCommand::Seek { measure } => DaemonCommand::Seek { measure },
        ReferenceCommand::Configure {
            exercise_id,
            speed_percent,
            volume_percent,
            hands,
            looping,
            count_in,
        } => DaemonCommand::Configure {
            exercise_id,
            speed_percent,
            volume_percent,
            hands,
            looping,
            count_in,
        },
    };
    let result = instrument::reference(&app.daemon, &command).await;
    if let Ok(observed) = instrument::observe(&app.daemon).await {
        app.model().observe_instrument(observed);
    }
    result.map_err(invalid)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn lesson_status(State(app): State<App>) -> Json<LessonSelection> {
    Json(app.model().selection.clone())
}

async fn load_lesson(
    State(app): State<App>,
    body: CheckedJson<Lesson>,
) -> Result<Json<LessonSelection>> {
    let mut lesson = parse(body)?;
    lesson.validate().map_err(invalid)?;
    crate::competencies::curriculum()
        .prepare_lesson(&mut lesson)
        .map_err(invalid)?;
    lesson.validate().map_err(invalid)?;
    lesson.assign_ids();
    set_selection(
        app,
        LessonSelection {
            lesson: Some(lesson),
            exercise_index: 0,
        },
    )
    .await
}

async fn clear_lesson(State(app): State<App>) -> Result<Json<LessonSelection>> {
    set_selection(app, LessonSelection::default()).await
}

async fn set_selection(app: App, selection: LessonSelection) -> Result<Json<LessonSelection>> {
    instrument::collect_playing(&app).await;
    let _instrument = app.instrument_lock.lock().await;
    instrument::stop_reference(&app).await.map_err(invalid)?;
    let model_app = app.clone();
    tokio::task::spawn_blocking(move || {
        let app = model_app;
        app.model()
            .select(selection.clone(), true)
            .map_err(internal)?;
        Ok(Json(selection))
    })
    .await
    .map_err(internal)?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Navigation {
    direction: Direction,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Next,
    Previous,
}

async fn navigate(
    State(app): State<App>,
    body: CheckedJson<Navigation>,
) -> Result<Json<LessonSelection>> {
    let Navigation { direction } = parse(body)?;
    instrument::collect_playing(&app).await;
    let _instrument = app.instrument_lock.lock().await;
    let mut selection = app.model().selection.clone();
    let lesson = selection
        .lesson
        .as_ref()
        .ok_or_else(|| invalid("No lesson is loaded."))?;
    selection.exercise_index = match direction {
        Direction::Next => selection
            .exercise_index
            .checked_add(1)
            .filter(|i| *i < lesson.exercises.len()),
        Direction::Previous => selection.exercise_index.checked_sub(1),
    }
    .ok_or_else(|| invalid("There is no exercise in that direction."))?;
    instrument::stop_reference(&app).await.map_err(invalid)?;
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        app.model()
            .select(selection.clone(), false)
            .map_err(internal)?;
        Ok(Json(selection))
    })
    .await
    .map_err(internal)?
}

async fn practice_status(State(app): State<App>) -> Json<pianissimo_domain::PracticeState> {
    Json(app.model().practice.snapshot(Instant::now()))
}

async fn practice(
    State(app): State<App>,
    body: CheckedJson<PracticeAction>,
) -> Result<Json<pianissimo_domain::PracticeState>> {
    let action = parse(body)?;
    if matches!(
        action,
        PracticeAction::Pause | PracticeAction::Complete | PracticeAction::FinishSession
    ) {
        instrument::collect_playing(&app).await;
    }
    let _instrument = app.instrument_lock.lock().await;
    if matches!(action, PracticeAction::FinishSession) {
        instrument::stop_reference(&app).await.map_err(invalid)?;
    }
    let mut model = app.model();
    let state = model.practice(action).map_err(|message| {
        model.publish(pianissimo_domain::Event::OperationFailed {
            operation: "practice".into(),
            message: message.clone(),
        });
        invalid(message)
    })?;
    Ok(Json(state))
}

async fn capture(State(app): State<App>, body: CheckedJson<CaptureCommand>) -> Result<StatusCode> {
    let command = parse(body)?;
    command.validate().map_err(invalid)?;
    // A comment only waits its turn, so it never blocks the button pressed after it.
    let _command = if matches!(command, CaptureCommand::Comment { .. }) {
        None
    } else {
        let guard = app.command_lock.try_lock();
        Some(guard.map_err(|_| conflict("A piano command is already in progress."))?)
    };
    let _instrument = app.instrument_lock.lock().await;
    let mut before = None;
    if let CaptureCommand::Start { exercise } = &command {
        if app.model().selection.exercise_recording().as_ref() != Some(exercise) {
            return Err(conflict(
                "This exercise is no longer selected for recording.",
            ));
        }
        instrument::apply_exercise_tempo(&app).await;
        before = Some(app.model().begin_take());
    }
    let result = match instrument::sync_context(&app).await {
        Err(message) if before.is_some() => Err(message),
        _ => instrument::capture(&app.daemon, &command).await,
    };
    let observed = instrument::observe(&app.daemon).await.ok();
    if let (Err(_), Some(before)) = (&result, before) {
        // A lost reply can still mean that the take started.
        if !observed
            .as_ref()
            .is_some_and(|observation| observation.recorder.recording)
        {
            app.model().cancel_take(before);
        }
    }
    if let Some(observed) = observed {
        app.model().observe_instrument(observed);
    }
    if let Err(message) = result {
        app.failed("capture", &message);
        return Err(Failure(StatusCode::SERVICE_UNAVAILABLE, message));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn list_sessions(
    State(app): State<App>,
) -> Result<Json<Vec<pianissimo_domain::SessionRecord>>> {
    let live = app.model().practice.session_id().map(str::to_string);
    let sessions = tokio::task::spawn_blocking(move || app.sessions.recent(live.as_deref()))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    Ok(Json(sessions))
}

async fn export_session(State(app): State<App>, Param(id): Param<String>) -> Result<Response> {
    // Wait for a comment or a stop that is already on its way to the recorder.
    let _instrument = app.instrument_lock.lock().await;
    let live = {
        let model = app.model();
        let live = model.practice.session_id().map(str::to_string);
        if live.as_ref() == Some(&id) && model.recorder.recording {
            return Err(conflict("Stop the recording before exporting its session."));
        }
        live
    };
    app.model().refresh_session();
    app.save_sessions().await.map_err(internal)?;
    let archive = tokio::task::spawn_blocking(move || app.sessions.export(&id, live.as_deref()))
        .await
        .map_err(internal)?
        .map_err(internal)?
        .ok_or_else(|| Failure(StatusCode::NOT_FOUND, "Session not found.".into()))?;
    let disposition = format!("attachment; filename=\"{}\"", archive.filename);
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        archive.zip,
    )
        .into_response())
}

async fn list_recordings(
    State(app): State<App>,
) -> Result<Json<Vec<pianissimo_domain::Recording>>> {
    let takes = tokio::task::spawn_blocking(move || recordings::list(&app.recordings))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    Ok(Json(takes))
}

async fn download_recording(
    State(app): State<App>,
    Param((id, kind)): Param<(String, String)>,
    request: Request<Body>,
) -> Result<axum::http::Response<ServeFileSystemResponseBody>> {
    let (extension, mime) = match kind.as_str() {
        "midi" => ("mid", "audio/midi"),
        "metadata" => ("json", "application/json"),
        _ => return Err(not_found()),
    };
    let filename = format!("{id}.{extension}");
    let path = tokio::task::spawn_blocking(move || {
        recordings::download_path(&app.recordings, &id, extension == "json")
    })
    .await
    .map_err(internal)?
    .ok_or_else(not_found)?;
    let mut response = ServeFile::new(path)
        .try_call(request)
        .await
        .map_err(internal)?;
    if response.status().is_success() {
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
                .map_err(internal)?,
        );
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    }
    Ok(response)
}

async fn competency_catalog(
    State(app): State<App>,
) -> Result<Json<crate::competencies::Catalog<'static>>> {
    tokio::task::spawn_blocking(move || crate::competencies::Catalog::new(&app.sessions))
        .await
        .map_err(internal)?
        .map(Json)
        .map_err(internal)
}

async fn competency_detail(
    State(app): State<App>,
    Param(id): Param<String>,
) -> Result<Json<crate::competencies::Detail<'static>>> {
    tokio::task::spawn_blocking(move || crate::competencies::Detail::new(&app.sessions, &id))
        .await
        .map_err(internal)?
        .map_err(internal)?
        .map(Json)
        .ok_or_else(not_found)
}

async fn competency_profile(State(app): State<App>) -> Result<Response> {
    let profile =
        tokio::task::spawn_blocking(move || crate::competencies::profile(&app.sessions, None))
            .await
            .map_err(internal)?
            .map_err(internal)?;
    Ok((
        [(
            header::CONTENT_DISPOSITION,
            r#"attachment; filename="pianissimo-competencies.json""#,
        )],
        Json(crate::competencies::compact(profile)),
    )
        .into_response())
}

async fn launch_check_in(
    State(app): State<App>,
    body: CheckedJson<crate::competencies::Launch>,
) -> Result<Json<LessonSelection>> {
    let launch = parse(body)?;
    let skill = crate::competencies::skills()
        .iter()
        .find(|skill| skill.id == launch.skill_id)
        .ok_or_else(not_found)?;
    let challenge = crate::competencies::curriculum()
        .challenge(skill, launch.purpose, launch.tempo_bpm)
        .map_err(invalid)?;
    let lesson = challenge.lesson(skill, launch.tempo_bpm);
    lesson.validate().map_err(invalid)?;
    let _command = app.command_lock.lock().await;
    let _instrument = app.instrument_lock.lock().await;
    instrument::stop_reference(&app).await.map_err(invalid)?;
    let selection = LessonSelection {
        lesson: Some(lesson),
        exercise_index: 0,
    };
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let mut model = app.model();
        if model.recorder.recording || model.practice.snapshot(Instant::now()).session_running {
            return Err(conflict(
                "Finish the current session before launching a check-in.",
            ));
        }
        model.select(selection.clone(), true).map_err(internal)?;
        Ok(Json(selection))
    })
    .await
    .map_err(internal)?
}

async fn import_instructor(
    State(app): State<App>,
    body: CheckedJson<pianissimo_domain::competency::InstructorAssessment>,
) -> Result<StatusCode> {
    let assessment = parse(body)?;
    let _guard = app.competency_lock.lock().await;
    tokio::task::spawn_blocking(move || {
        crate::competencies::import_assessment(&app.sessions, assessment)
    })
    .await
    .map_err(internal)?
    .map_err(invalid)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn report_comfort(
    State(app): State<App>,
    body: CheckedJson<pianissimo_domain::competency::ComfortReport>,
) -> Result<StatusCode> {
    let report = parse(body)?;
    let _guard = app.competency_lock.lock().await;
    tokio::task::spawn_blocking(move || crate::competencies::report_comfort(&app.sessions, report))
        .await
        .map_err(internal)?
        .map_err(invalid)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn syllabus_checklist(
    State(app): State<App>,
    Param((board_id, level_id)): Param<(String, String)>,
) -> Result<Json<pianissimo_domain::competency::syllabus::Checklist>> {
    tokio::task::spawn_blocking(move || {
        let boards = pianissimo_domain::competency::syllabus::boards();
        let board = boards
            .iter()
            .find(|board| board.id == board_id)
            .ok_or_else(not_found)?;
        let level = board
            .levels
            .iter()
            .find(|level| level.id == level_id)
            .ok_or_else(not_found)?;
        let profile = crate::competencies::profile(&app.sessions, None).map_err(internal)?;
        Ok(Json(board.checklist(
            level,
            crate::competencies::skills(),
            &profile,
        )))
    })
    .await
    .map_err(internal)?
}
