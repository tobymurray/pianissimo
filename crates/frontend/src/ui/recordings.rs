use gloo_net::http::Request;
use leptos::{prelude::*, task::spawn_local};
use pianissimo_domain::{Recording, API};

use super::{time_text, Live};

#[component]
pub fn Recordings(live: Live) -> impl IntoView {
    let takes = RwSignal::new(None::<Vec<Recording>>);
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
                let response = Request::get(&format!("{API}/recordings"))
                    .send()
                    .await
                    .map_err(|_| "Could not reach Pianissimo.")?;
                if !response.ok() {
                    return Err("Could not read recent recordings.");
                }
                response
                    .json::<Vec<Recording>>()
                    .await
                    .map_err(|_| "Could not read recording details.")
            }
            .await;
            if loaded.try_get_untracked() != Some(token) {
                return;
            }
            match result {
                Ok(list) => {
                    takes.set(Some(list));
                    error.set(None);
                }
                Err(message) => error.set(Some(message.into())),
            }
        });
    });
    view! {
        <div class="view-heading">
            <h1>"Recordings"</h1>
            <button disabled=move || !live.connected.get() on:click=move |_| refresh.update(|n| *n += 1)>"Refresh"</button>
        </div>
        <section class="panel recordings" aria-label="Recent recordings">
            <div role="status">{move || error.get()}</div>
            {move || match takes.get() {
                None => view! { <p>{move || if live.connected.get() { "Loading recordings…" } else { "Connecting…" }}</p> }.into_any(),
                Some(list) if list.is_empty() => view! { <p>"No recordings yet."</p> }.into_any(),
                Some(list) => view! {
                    <ul>{list.into_iter().map(row).collect_view()}</ul>
                }.into_any(),
            }}
        </section>
    }
}

fn row(recording: Recording) -> impl IntoView {
    let date = js_sys::Date::new(&recording.recorded_at.clone().into());
    let display = if date.get_time().is_finite() {
        let date_label: String = date
            .to_locale_date_string("en-CA", &wasm_bindgen::JsValue::UNDEFINED)
            .into();
        let time_label: String = date.to_locale_time_string("en-CA").into();
        format!("{date_label} · {time_label}")
    } else {
        recording.recorded_at.clone()
    };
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
                    <strong class="recording-exercise">{exercise.exercise_title}</strong>
                    <span class="recording-lesson">{exercise.lesson_title}</span>
                })}
                <time datetime=recording.recorded_at>{display}</time>
                <p class="recording-meta">
                    {recording.duration_ms.map_or("Duration unavailable".into(), time_text)}
                    {details.map(|details| format!(" · {details}"))}
                    {recording.metronome_changes.filter(|n| *n > 0).map(|n| format!(" · {n} state {}", if n == 1 { "change" } else { "changes" }))}
                </p>
            </div>
            <div class="downloads">
                <a href=midi download="">"MIDI"</a>
                {recording.has_metadata.then(|| view! { <a href=metadata download="">"Metadata"</a> })}
            </div>
        </li>
    }
}
