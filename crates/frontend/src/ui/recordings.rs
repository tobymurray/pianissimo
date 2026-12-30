use leptos::{prelude::*, task::spawn_local};
use pianissimo_domain::{CaptureCommand, Recording, SessionRecord, SessionStatus, API};

use crate::accidentals::lesson_text;

use super::{comment::CommentField, fetch, practice::session_export, time_text, Live};

#[component]
pub fn Recordings(live: Live) -> impl IntoView {
    let library = RwSignal::new(None::<(Vec<SessionRecord>, Vec<Recording>)>);
    let error = RwSignal::new(None::<String>);
    let refresh = RwSignal::new(0_u64);
    let revision = Memo::new(move |_| live.recorder.with(|s| s.recordings_revision));
    let loaded = RwSignal::new(0_u64);
    Effect::new(move |_| {
        let connected = live.connected.get();
        let _ = (revision.get(), refresh.get());
        if !connected {
            return;
        }
        let token = loaded.get_untracked() + 1;
        loaded.set(token);
        spawn_local(async move {
            let result = async {
                Ok::<_, String>((
                    fetch::<Vec<SessionRecord>>("/sessions").await?,
                    fetch::<Vec<Recording>>("/recordings").await?,
                ))
            }
            .await;
            if loaded.try_get_untracked() != Some(token) {
                return;
            }
            match result {
                Ok(found) => {
                    library.set(Some(found));
                    error.set(None);
                }
                Err(message) => error.set(Some(message)),
            }
        });
    });
    view! {
        <div class="view-heading">
            <h1>"Recordings"</h1>
            <button disabled=move || !live.connected.get() on:click=move |_| refresh.update(|n| *n += 1)>"Refresh"</button>
        </div>
        <div role="status">{move || error.get()}</div>
        {move || library.get().filter(|(sessions, _)| !sessions.is_empty()).map(|(sessions, _)| view! {
            <section class="panel recordings sessions" aria-label="Practice sessions">
                <h2>"Practice sessions"</h2>
                <ul>{sessions.into_iter().map(session_row).collect_view()}</ul>
            </section>
        })}
        <section class="panel recordings" aria-label="Recent recordings">
            {move || match library.get() {
                None => view! { <p>{move || if live.connected.get() { "Loading recordings…" } else { "Connecting…" }}</p> }.into_any(),
                Some((_, list)) if list.is_empty() => view! { <p>"No recordings yet."</p> }.into_any(),
                Some((_, list)) => view! {
                    <ul>{list.into_iter().map(row).collect_view()}</ul>
                }.into_any(),
            }}
        </section>
    }
}

fn local_time(timestamp: &str) -> String {
    let date = js_sys::Date::new(&timestamp.into());
    if !date.get_time().is_finite() {
        return timestamp.into();
    }
    let day: String = date
        .to_locale_date_string("en-CA", &wasm_bindgen::JsValue::UNDEFINED)
        .into();
    let time: String = date.to_locale_time_string("en-CA").into();
    format!("{day} · {time}")
}

fn session_row(session: SessionRecord) -> impl IntoView {
    let state = match session.status {
        SessionStatus::InProgress => " · in progress",
        SessionStatus::Finished => "",
        SessionStatus::Interrupted => " · interrupted",
    };
    view! {
        <li class="recording">
            <div>
                <strong class="recording-exercise">{lesson_text(&session.lesson_title).into_owned()}</strong>
                <time datetime=session.started_at.clone()>{local_time(&session.started_at)}</time>
                <p class="recording-meta">
                    {format!("{} active of {}{state}", time_text(session.active_practice_us / 1000), time_text(session.elapsed_us / 1000))}
                </p>
            </div>
            <div class="downloads">
                <a href=session_export(&session.session_id) download="">"Export session"</a>
            </div>
        </li>
    }
}

fn row(recording: Recording) -> impl IntoView {
    let display = local_time(&recording.recorded_at);
    let midi = format!("{API}/recordings/{}/midi", recording.id);
    let metadata = format!("{API}/recordings/{}/metadata", recording.id);
    let details = recording.metronome_at_start.map(|s| {
        format!(
            "{} BPM · {} · {} · metronome {}",
            s.bpm,
            s.beat,
            s.tempo_unit.replace('-', " "),
            if s.running { "on" } else { "off" }
        )
    });
    view! {
        <li class="recording">
            <div>
                {recording.exercise.map(|exercise| view! {
                    <strong class="recording-exercise">
                        {lesson_text(&exercise.exercise_title).into_owned()}
                        {recording.take_number.map(|number| format!(" · Take {number}"))}
                    </strong>
                    <span class="recording-lesson">{lesson_text(&exercise.lesson_title).into_owned()}</span>
                })}
                <time datetime=recording.recorded_at>{display}</time>
                <p class="recording-meta">
                    {recording.duration_ms.map_or("Duration unavailable".into(), time_text)}
                    {details.map(|details| format!(" · {details}"))}
                    {recording.metronome_changes.filter(|n| *n > 0).map(|n| format!(" · {n} state {}", if n == 1 { "change" } else { "changes" }))}
                </p>
                {recording.session_id.map(|_| {
                    let id = recording.id;
                    view! {
                        <CommentField label="Comment on this take (optional)" saved=recording.comment
                            path="/recordings/capture"
                            request=move |comment| CaptureCommand::Comment { id: id.clone(), comment } />
                    }
                })}
            </div>
            <div class="downloads">
                <a href=midi download="">"MIDI"</a>
                {recording.has_metadata.then(|| view! { <a href=metadata download="">"Metadata"</a> })}
            </div>
        </li>
    }
}
