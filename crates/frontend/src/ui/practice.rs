use std::time::Duration;

use leptos::{html, prelude::*, task::spawn_local};
use pianissimo_domain::{
    Content, Hands, MetronomeCommand, PracticeAction, PracticePhase, MAX_REPETITIONS, METERS,
};
use wasm_bindgen::prelude::*;

use super::{
    capture::{CaptureUi, RecordButton, TakeReview},
    metronome, now, operation,
    theme::Theme,
    time_text, Live,
};

#[wasm_bindgen(module = "/notation.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = renderScore)]
    async fn render_score(element: web_sys::HtmlElement, xml: String) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(js_name = refreshScoreTheme)]
    fn refresh_score_theme(element: web_sys::HtmlElement);
}

#[component]
fn Notation(xml: String, description: String) -> impl IntoView {
    let score = NodeRef::<html::Div>::new();
    let status = RwSignal::new("Loading notation…");
    let theme = expect_context::<Theme>();
    Effect::new(move |_| {
        let _ = theme.is_dark();
        if let Some(container) = score.get() {
            refresh_score_theme(container.into());
        }
    });
    let xml = StoredValue::new(xml);
    score.on_load(move |element| {
        spawn_local(async move {
            let result = render_score(element.into(), xml.get_value()).await;
            let _ = status.try_set(if result.is_ok() {
                ""
            } else {
                "This score could not be displayed."
            });
        });
    });
    view! {
        <figure class="score">
            <div class="notation" node_ref=score role="img"
                aria-label=if description.is_empty() { "Sheet music".to_string() } else { description.clone() }></div>
            <Show when=move || !status.get().is_empty()><p role="status">{status}</p></Show>
        </figure>
    }
}

fn exercise_content(content: Content) -> AnyView {
    match content {
        Content::MusicXml { xml, description } => view! { <Notation xml description /> }.into_any(),
        Content::Text { text } => view! { <p class="exercise-text">{text}</p> }.into_any(),
        Content::Chords { symbols } => view! {
            <ul class="chords" aria-label="Chord progression">
                {symbols.into_iter().map(|symbol| view! { <li>{symbol}</li> }).collect_view()}
            </ul>
        }
        .into_any(),
        Content::Scale {
            key,
            mode,
            octaves,
            hands,
        } => {
            let hand_text = match hands {
                Hands::Left => "Left hand",
                Hands::Right => "Right hand",
                Hands::Both => "Both hands",
            };
            view! { <p class="exercise-text">{format!("{key} {mode} · {octaves} {} · {hand_text}",
            if octaves == 1 { "octave" } else { "octaves" })}</p> }
            .into_any()
        }
    }
}

#[component]
pub fn Practice(live: Live, metronome_pending: RwSignal<bool>) -> impl IntoView {
    let capture = CaptureUi::new(live);
    let pending = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let practice_disabled = move || pending.get() || !live.connected.get();
    let next = move |direction| {
        operation(
            "/lesson/navigation",
            serde_json::json!({ "direction": direction }),
            pending,
            error,
        )
    };
    view! {
        <div class="practice-layout">
            <div class="practice-workspace">
                {move || {
                    let selection = live.selection.get();
                    let Some(lesson) = selection.lesson else {
                        return view! {
                            <section class="exercise">
                                <h1>{move || if live.connected.get() { "No lesson loaded" } else { "Connecting…" }}</h1>
                                <RecordButton capture />
                            </section>
                        }.into_any();
                    };
                    let index = selection.exercise_index;
                    let count = lesson.exercises.len();
                    let Some(exercise) = lesson.exercises.into_iter().nth(index) else {
                        return ().into_any();
                    };
                    let tempo = exercise.tempo;
                    let meter = exercise.meter.clone();
                    let unsupported_meter = meter.as_deref().is_some_and(|meter| !METERS.contains(&meter));
                    let has_target = !unsupported_meter && (tempo.is_some() || meter.is_some());
                    let apply_target = move |_| {
                        let command = match (tempo, meter.clone()) {
                            (Some(bpm), Some(meter)) => MetronomeCommand::Target { bpm, meter },
                            (Some(bpm), None) => MetronomeCommand::Tempo { bpm },
                            (None, Some(meter)) => MetronomeCommand::Meter { meter },
                            (None, None) => return,
                        };
                        metronome::send(live, metronome_pending, command);
                    };
                    view! {
                        <section class="exercise">
                            <header>
                                <div class="lesson-line">
                                    <span class="lesson-name">{lesson.title}</span>
                                    <PracticeClocks live />
                                </div>
                                <div class="exercise-heading">
                                    <h1>{exercise.title}</h1>
                                    <div class="exercise-navigation" role="group" aria-label="Exercise navigation">
                                        <button aria-label="Previous exercise"
                                            disabled=move || practice_disabled() || index == 0
                                            on:click=move |_| next("previous")>"←"</button>
                                        <span class="exercise-position" aria-label=format!("Exercise {} of {count}", index + 1)>
                                            {format!("{} / {count}", index + 1)}
                                        </span>
                                        <button aria-label="Next exercise"
                                            disabled={move || practice_disabled() || index + 1 >= count}
                                            on:click=move |_| next("next")>"→"</button>
                                    </div>
                                </div>
                                {if tempo.is_some() || exercise.meter.is_some() {
                                    view! {
                                        <div class="exercise-target">
                                            {tempo.map(|bpm| view! { <span><strong>{bpm}</strong>" BPM"</span> })}
                                            {exercise.meter.map(|meter| view! { <span><strong>{meter}</strong>" meter"</span> })}
                                            {unsupported_meter.then(|| view! { <span>"Meter unavailable on FP-10"</span> })}
                                            {if has_target {
                                                view! {
                                                    <button class="quiet-button" disabled=move || !live.connected.get() || metronome_pending.get()
                                                        || live.recorder.with(|r| r.piano.metronome().is_none())
                                                        on:click=apply_target>"Set metronome"</button>
                                                }.into_any()
                                            } else {
                                                ().into_any()
                                            }}
                                        </div>
                                    }.into_any()
                                } else {
                                    ().into_any()
                                }}
                            </header>
                            {(!lesson.instructions.is_empty()).then(|| view! { <p class="lesson-instructions">{lesson.instructions}</p> })}
                            {(!exercise.instructions.is_empty()).then(|| view! { <p class="instructions">{exercise.instructions}</p> })}
                            {exercise.content.map(exercise_content)}
                            <SessionControls live pending error capture />
                        </section>
                    }.into_any()
                }}
                <TakeReview capture />
                <div class="practice-feedback" role="status">{move || error.get()}</div>
            </div>
            <metronome::Metronome live pending=metronome_pending compact=true />
        </div>
    }
}

#[component]
fn PracticeClocks(live: Live) -> impl IntoView {
    let tick = RwSignal::new(now());
    if let Ok(timer) = set_interval_with_handle(move || tick.set(now()), Duration::from_millis(200))
    {
        on_cleanup(move || timer.clear());
    }
    let actual_ticks = move || {
        let display_now = tick.get().max(now());
        live.practice.with(|(practice, at)| {
            let elapsed = if live.connected.get() {
                (display_now - at).max(0.0) as u64
            } else {
                0
            };
            (
                practice.session_ms + if practice.session_running { elapsed } else { 0 },
                practice.active_ms
                    + if practice.phase == PracticePhase::Active {
                        elapsed
                    } else {
                        0
                    },
            )
        })
    };
    view! {
        <dl class="practice-clocks" aria-label="Practice timers">
            <div><dt>"Session"</dt><dd>{move || time_text(actual_ticks().0)}</dd></div>
            <div class:active=move || live.connected.get()
                && live.practice.with(|(state, _)| state.phase == PracticePhase::Active)>
                <dt aria-label="Active practice">"Active"</dt>
                <dd>{move || time_text(actual_ticks().1)}</dd>
            </div>
        </dl>
    }
}

#[component]
fn SessionControls(
    live: Live,
    pending: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    capture: CaptureUi,
) -> impl IntoView {
    let disabled = move || !live.connected.get() || pending.get();
    let send = move |action| operation("/practice", action, pending, error);
    let phase = move || live.practice.with(|(practice, _)| practice.phase);
    let finished = move || {
        live.practice
            .with(|(practice, _)| practice.session_finished)
    };
    let primary = move || {
        if finished() {
            ("Start new session", PracticeAction::Start)
        } else {
            match phase() {
                PracticePhase::Ready => ("Start practice", PracticeAction::Start),
                PracticePhase::Active => ("Pause", PracticeAction::Pause),
                PracticePhase::Paused => ("Resume", PracticeAction::Resume),
                PracticePhase::BetweenRepetitions => {
                    ("Start next repetition", PracticeAction::Start)
                }
                PracticePhase::Complete => ("Repeat exercise", PracticeAction::Start),
            }
        }
    };
    view! {
        <div class="practice-transport" role="group" aria-label="Practice controls">
            <div class="practice-actions">
                <button class="primary" disabled=disabled on:click=move |_| send(primary().1)>
                    {move || primary().0}
                </button>
                <Show when=move || !finished() && matches!(phase(), PracticePhase::Active | PracticePhase::Paused)>
                    <button disabled=disabled on:click=move |_| send(PracticeAction::Complete)>"Complete repetition"</button>
                </Show>
                <Show when=move || live.practice.with(|(p, _)| p.session_running)>
                    <button class="quiet-button" disabled=disabled on:click=move |_| send(PracticeAction::FinishSession)>"End session"</button>
                </Show>
                <RecordButton capture />
                <Show when=move || phase() == PracticePhase::Complete>
                    <span class="complete" role="status">"Exercise complete"</span>
                </Show>
            </div>
            <div class="practice-repetitions">
                <label for="repetitions">"Repetitions"</label>
                <div class="repetition-step">
                    <span aria-label="Repetitions completed">{move || live.practice.with(|(practice, _)| practice.repetitions_completed)}</span>
                    <span aria-hidden="true">"/"</span>
                    <input type="number" id="repetitions" inputmode="numeric" min="1" max=MAX_REPETITIONS
                        disabled=disabled
                        prop:value=move || live.practice.with(|(practice, _)| practice.repetitions_target.to_string())
                        on:change=move |event| {
                            if let Ok(count) = event_target_value(&event).parse() {
                                send(PracticeAction::Repetitions { count });
                            }
                            let input: web_sys::HtmlInputElement = event_target(&event);
                            let target = live.practice.with_untracked(|(practice, _)| practice.repetitions_target);
                            input.set_value(&target.to_string());
                        } />
                </div>
            </div>
        </div>
    }
}
