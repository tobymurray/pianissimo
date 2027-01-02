mod capture;
mod comment;
mod competencies;
mod ending;
mod loading;
mod metronome;
mod practice;
mod recordings;
mod reference;
mod syllabus;
mod theme;

use futures_util::{
    future::{select, Either},
    StreamExt,
};
use gloo_net::{
    http::{Request, Response},
    websocket::{futures::WebSocket, Message},
};
use gloo_timers::future::TimeoutFuture;
use leptos::{prelude::*, task::spawn_local};
use pianissimo_domain::{
    ApiError, Event, EventFrame, LessonSelection, PracticeState, Recorder, API,
};

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Practice,
    Metronome,
    Recordings,
    Competencies,
}

#[derive(Clone, Copy)]
struct Live {
    connected: RwSignal<bool>,
    recorder: RwSignal<Recorder>,
    selection: RwSignal<LessonSelection>,
    practice: RwSignal<(PracticeState, f64)>,
    metronome_error: RwSignal<Option<String>>,
}

fn now() -> f64 {
    window().performance().map_or(0.0, |clock| clock.now())
}

/// The browser clock counts in milliseconds.
fn micros_since(start: f64, end: f64) -> u64 {
    ((end - start).max(0.0) * 1000.0) as u64
}

fn connect(live: Live) {
    spawn_local(async move {
        let location = window().location();
        let protocol = if location.protocol().as_deref() == Ok("https:") {
            "wss"
        } else {
            "ws"
        };
        let Ok(host) = location.host() else { return };
        let url = format!("{protocol}://{host}{API}/events");
        loop {
            if let Ok(mut socket) = WebSocket::open(&url) {
                while let Either::Left((Some(Ok(Message::Text(raw))), _)) =
                    select(socket.next(), TimeoutFuture::new(25_000)).await
                {
                    let Ok(frame) = serde_json::from_str::<EventFrame>(&raw) else {
                        break;
                    };
                    match frame.event {
                        Event::Snapshot(state) => {
                            let state = *state;
                            live.recorder.set(state.recorder);
                            live.selection.set(state.selection);
                            live.practice.set((state.practice, now()));
                            live.connected.set(true);
                        }
                        _ if !live.connected.get_untracked() => break,
                        Event::Heartbeat => {}
                        Event::Piano(piano) => live.recorder.update(|s| s.piano = piano),
                        Event::Metronome(metronome) => live.recorder.update(|s| {
                            s.piano = pianissimo_domain::Piano::Ready { metronome };
                        }),
                        Event::Reference(reference) => live.recorder.update(|s| s.reference = reference),
                        Event::Recording(update) => live.recorder.update(|s| {
                            s.recording = update.active;
                            s.recordings_revision = update.revision;
                            s.exercise_capture = update.exercise_capture;
                        }),
                        Event::LessonChanged {
                            selection,
                            practice,
                        } => {
                            live.metronome_error.set(None);
                            live.selection.set(selection);
                            live.practice.set((practice, now()));
                        }
                        Event::Practice(practice) => live.practice.set((practice, now())),
                        Event::OperationFailed { operation, message }
                            if operation == "metronome" =>
                        {
                            live.metronome_error.set(Some(message));
                        }
                        Event::OperationFailed { .. } => {}
                    }
                }
            }
            if live.connected.get_untracked() {
                live.practice.update(|(practice, at)| {
                    let elapsed = micros_since(*at, now());
                    *practice = std::mem::take(practice).after(elapsed);
                });
                live.connected.set(false);
            }
            TimeoutFuture::new(1300).await;
        }
    });
}

async fn post(path: &str, value: &impl serde::Serialize) -> Result<(), String> {
    let request = Request::post(&format!("{API}{path}"))
        .json(value)
        .map_err(|e| e.to_string())?;
    send(request).await.map(drop)
}

async fn put(path: &str, value: &impl serde::Serialize) -> Result<(), String> {
    let request = Request::put(&format!("{API}{path}"))
        .json(value)
        .map_err(|e| e.to_string())?;
    send(request).await.map(drop)
}

async fn fetch<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    let request = Request::get(&format!("{API}{path}"))
        .build()
        .map_err(|e| e.to_string())?;
    let response = send(request).await?;
    response
        .json()
        .await
        .map_err(|_| "Pianissimo sent an unreadable reply.".into())
}

async fn send(request: Request) -> Result<Response, String> {
    let response = request
        .send()
        .await
        .map_err(|_| "Connection to Pianissimo was lost.".to_string())?;
    if response.ok() {
        Ok(response)
    } else {
        let status = response.status();
        Err(response
            .json::<ApiError>()
            .await
            .map(|error| error.message)
            .unwrap_or_else(|_| format!("Pianissimo returned HTTP {status}.")))
    }
}

fn operation(
    path: &'static str,
    value: impl serde::Serialize + 'static,
    pending: RwSignal<bool>,
    error: RwSignal<Option<String>>,
) {
    if pending.get_untracked() {
        return;
    }
    pending.set(true);
    error.set(None);
    spawn_local(async move {
        if let Err(message) = post(path, &value).await {
            let _ = error.try_set(Some(message));
        }
        let _ = pending.try_set(false);
    });
}

fn time_text(ms: u64) -> String {
    let seconds = ms / 1000;
    if seconds < 3600 {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    } else {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    }
}

#[component]
pub fn App() -> impl IntoView {
    let page = RwSignal::new(Page::Practice);
    let theme = theme::Theme::new();
    provide_context(theme);
    let live = Live {
        connected: RwSignal::new(false),
        recorder: RwSignal::new(Recorder::default()),
        selection: RwSignal::new(LessonSelection::default()),
        practice: RwSignal::new((PracticeState::default(), 0.0)),
        metronome_error: RwSignal::new(None),
    };
    let metronome_pending = RwSignal::new(false);
    connect(live);
    let nav = |label: &'static str, value| {
        view! {
            <button class:current=move || page.get() == value
                aria-current=move || (page.get() == value).then_some("page")
                on:click=move |_| page.set(value)>{label}</button>
        }
    };
    view! {
        <a class="skip" href="#main">"Skip to content"</a>
        <header class="masthead">
            <div class="masthead-inner">
                <span class="wordmark">"Pianissimo"</span>
                <nav aria-label="Views">
                    {nav("Practice", Page::Practice)}
                    {nav("Metronome", Page::Metronome)}
                    {nav("Recordings", Page::Recordings)}
                    {nav("Competencies", Page::Competencies)}
                </nav>
                <div class="masthead-tools">
                    <div class="instrument-status" aria-live="polite">
                    {move || {
                        let (label, ready) = if !live.connected.get() {
                            ("Reconnecting", false)
                        } else {
                            live.recorder.with(|s| match s.piano {
                                pianissimo_domain::Piano::Ready { .. } => ("FP-10 connected", true),
                                pianissimo_domain::Piano::Disconnected => ("Piano disconnected", false),
                                pianissimo_domain::Piano::Connecting => ("Piano connecting", false),
                                pianissimo_domain::Piano::Unsupported { .. } => ("Unsupported piano", false),
                                pianissimo_domain::Piano::Unavailable { .. } => ("FP-10 unavailable", false),
                                pianissimo_domain::Piano::Offline => ("Recorder offline", false),
                            })
                        };
                        view! { <span class:ready=ready class="status-dot"></span>{label} }
                    }}
                    <Show when=move || live.connected.get() && live.recorder.with(|s| s.recording)>
                        <span class="recording-dot"></span><span>"Recording"</span>
                    </Show>
                    </div>
                    <button class="refresh" type="button"
                        on:click=move |_| { let _ = window().location().reload(); }>
                        "Refresh"
                    </button>
                    <theme::ThemeToggle theme />
                </div>
            </div>
        </header>
        <main id="main">
            {move || match page.get() {
                Page::Practice => view! { <practice::Practice live metronome_pending/> }.into_any(),
                Page::Metronome => view! {
                    <div class="view-heading"><h1>"Metronome"</h1></div>
                    <metronome::Metronome live pending=metronome_pending compact=false />
                }.into_any(),
                Page::Recordings => view! { <recordings::Recordings live /> }.into_any(),
                Page::Competencies => view! { <competencies::Competencies live page /> }.into_any(),
            }}
        </main>
    }
}
