use std::time::Duration;

use leptos::{html, prelude::*, task::spawn_local};
use pianissimo_domain::{
    Content, Hands, MetronomeCommand, PracticeAction, PracticePhase, API, MAX_REPETITIONS, METERS,
};
use wasm_bindgen::prelude::*;

use crate::{
    accidentals::{chord_symbol, lesson_text},
    rhythm,
};

use super::{
    capture::{CaptureUi, RecordButton, TakeReview},
    comment::CommentField,
    ending::{self, Ending},
    loading::{ChosenLesson, LessonFile, LessonInput, LoadButton},
    metronome, micros_since, now, operation,
    reference::ReferenceTransport,
    theme::Theme,
    time_text, Live,
};

#[wasm_bindgen(module = "/notation.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = renderScore)]
    async fn render_score(
        element: web_sys::HtmlElement,
        xml: String,
        selectable: bool,
    ) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(js_name = updateReferenceMeasures)]
    fn update_reference_measures(
        element: web_sys::HtmlElement,
        highlighted: Option<u32>,
        first: Option<u32>,
        last: Option<u32>,
    );

    #[wasm_bindgen(js_name = refreshScoreTheme)]
    fn refresh_score_theme(element: web_sys::HtmlElement);
}

#[component]
pub(super) fn Notation(
    xml: String,
    description: String,
    #[prop(optional)] highlighted: Option<Signal<Option<usize>>>,
    #[prop(optional)] selectable: Option<Signal<Option<(usize, usize)>>>,
    #[prop(optional)] on_measure: Option<Callback<usize>>,
) -> impl IntoView {
    let score = NodeRef::<html::Div>::new();
    let status = RwSignal::new("Loading notation…");
    let theme = expect_context::<Theme>();
    Effect::new(move |_| {
        let _ = theme.is_dark();
        if let Some(container) = score.get() {
            refresh_score_theme(container.into());
        }
    });
    Effect::new(move |_| {
        if status.get().is_empty() {
            if let Some(container) = score.get() {
                let measure = highlighted.and_then(|highlighted| highlighted.get());
                let range = selectable.and_then(|selectable| selectable.get());
                update_reference_measures(
                    container.into(),
                    measure.map(|index| index as u32),
                    range.map(|(first, _)| first as u32),
                    range.map(|(_, last)| last as u32),
                );
            }
        }
    });
    score.on_load(move |element| {
        // The task can start after the exercise is gone, so it owns what it needs.
        spawn_local(async move {
            let result = render_score(element.into(), xml, on_measure.is_some()).await;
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
                on:click=move |event| {
                    if let Some(on_measure) = on_measure {
                        if let Some(index) = event.target()
                            .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                            .and_then(|target| target.get_attribute("data-measure-index"))
                            .and_then(|index| index.parse().ok())
                        {
                            on_measure.run(index);
                        }
                    }
                }
                aria-label=if description.is_empty() { "Sheet music".to_string() } else { description.clone() }></div>
            <Show when=move || !status.get().is_empty()><p role="status">{status}</p></Show>
        </figure>
    }
}

fn exercise_content(content: Content, live: Live, exercise_id: String) -> AnyView {
    match content {
        Content::MusicXml { xml, description } => view! {
            <ReferenceTransport live exercise_id xml description=lesson_text(&description).into_owned() />
        }.into_any(),
        Content::Text { text } => view! { <p class="exercise-text">{lesson_text(&text).into_owned()}</p> }.into_any(),
        Content::Chords { symbols } => view! {
            <ul class="chords" aria-label="Chord progression">
                {symbols.into_iter().map(|symbol| view! { <li>{chord_symbol(&symbol)}</li> }).collect_view()}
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
            let key = lesson_text(&key);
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
    let at_end = ending::at_end(live);
    let file = LessonFile::new(live, pending, error);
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
        <div class="practice-workspace">
            <metronome::Metronome live pending=metronome_pending compact=true />
            <LessonInput file />
            {move || {
                if let Some(lesson) = file.chosen() {
                    return view! { <ChosenLesson file lesson at_end /> }.into_any();
                }
                let selection = live.selection.get();
                let Some(lesson) = selection.lesson else {
                    return view! {
                        <section class="exercise">
                            <h1>{move || if live.connected.get() { "No lesson loaded" } else { "Connecting…" }}</h1>
                            <div class="practice-actions">
                                <LoadButton file class="primary" />
                                <RecordButton capture />
                            </div>
                        </section>
                    }.into_any();
                };
                if at_end.get() {
                    return view! { <Ending live lesson shown=at_end capture file pending error /> }.into_any();
                }
                let index = selection.exercise_index;
                let count = lesson.exercises.len();
                let Some(exercise) = lesson.exercises.into_iter().nth(index) else {
                    return ().into_any();
                };
                let tempo = exercise.tempo;
                let practice_ceiling = exercise.practice_ceiling_seconds;
                let check_in = exercise.check_in.is_some();
                let meter = exercise.meter.clone();
                let unsupported_meter = meter.as_deref().is_some_and(|meter| !METERS.contains(&meter));
                let has_target = !unsupported_meter && (tempo.is_some() || meter.is_some());
                let mut instructions = lesson_text(&exercise.instructions).into_owned();
                let mut content = exercise.content;
                let exercise_id = exercise.id.unwrap_or_default();
                let mut generated_notation = None;
                if let Some(Content::Text { text }) = &content {
                    if let Some(xml) = rhythm::legacy_score(text, meter.as_deref()) {
                        instructions = instructions.replace("Follow the attack grid", "Read the rhythm on the staff");
                        generated_notation = Some(xml);
                        content = None;
                    }
                }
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
                                <span class="lesson-name">{lesson_text(&lesson.title).into_owned()}</span>
                                <PracticeClocks live />
                            </div>
                            <div class="exercise-heading">
                                <h1>{lesson_text(&exercise.title).into_owned()}</h1>
                                <div class="exercise-navigation" role="group" aria-label="Exercise navigation">
                                    <button aria-label="Previous exercise"
                                        disabled=move || practice_disabled() || index == 0
                                        on:click=move |_| next("previous")>"←"</button>
                                    <span class="exercise-position" aria-label=format!("Exercise {} of {count}", index + 1)>
                                        {format!("{} / {count}", index + 1)}
                                    </span>
                                    {if index + 1 < count {
                                        view! {
                                            <button aria-label="Next exercise" disabled=practice_disabled
                                                on:click=move |_| next("next")>"→"</button>
                                        }.into_any()
                                    } else {
                                        view! {
                                            <button disabled=practice_disabled on:click=move |_| ending::open(live, at_end, pending, error)>"Finish"</button>
                                        }.into_any()
                                    }}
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
                        {(!instructions.is_empty()).then(|| view! { <p class="instructions">{instructions}</p> })}
                        {practice_ceiling.map(|seconds| view! {
                            <p class="practice-ceiling">{format!("Practice ceiling · {}:{:02}", seconds / 60, seconds % 60)}</p>
                        })}
                        {generated_notation.map(|xml| view! {
                            <Notation xml description="Repeated-note rhythm in 4/4. Use any one key. The score shows B.".to_owned() />
                        })}
                        {content.map(|content| exercise_content(content, live, exercise_id.clone()))}
                        <SessionControls live pending error capture check_in />
                        <SessionNotes live exercise_id />
                        {(index == 0 && !lesson.instructions.trim().is_empty()).then(|| view! {
                            <details class="lesson-notes">
                                <summary>"Lesson notes"</summary>
                                <p class="lesson-instructions">{lesson_text(&lesson.instructions).into_owned()}</p>
                            </details>
                        })}
                    </section>
                }.into_any()
            }}
            <TakeReview capture />
            <div class="practice-feedback" role="status">{move || error.get()}</div>
        </div>
    }
}

#[component]
pub fn PracticeClocks(live: Live, #[prop(default = false)] session_total: bool) -> impl IntoView {
    let tick = RwSignal::new(now());
    if let Ok(timer) = set_interval_with_handle(move || tick.set(now()), Duration::from_millis(200))
    {
        on_cleanup(move || timer.clear());
    }
    let state_at_tick = move || {
        let display_now = tick.get().max(now());
        live.practice.with(|(practice, at)| {
            let elapsed = if live.connected.get() {
                micros_since(*at, display_now)
            } else {
                0
            };
            practice.clone().after(elapsed)
        })
    };
    view! {
        <dl class="practice-clocks" aria-label="Practice timers">
            <div><dt>"Session"</dt><dd>{move || time_text(state_at_tick().session_us / 1000)}</dd></div>
            <div class:active=move || live.connected.get()
                && (state_at_tick().recent_playing_us > 0)>
                <dt>{if session_total { "Playing" } else { "Exercise playing" }}</dt>
                <dd>{move || {
                    let state = state_at_tick();
                    let playing_us = if session_total { state.active_us } else { state.exercise_active_us };
                    time_text(playing_us / 1000)
                }}</dd>
            </div>
        </dl>
    }
}

/// Comment and export for the current session, both optional.
#[component]
fn SessionNotes(live: Live, exercise_id: String) -> impl IntoView {
    let session = Memo::new(move |_| {
        live.practice
            .with(|(practice, _)| practice.session_id.clone())
    });
    let saved = Memo::new(move |_| live.practice.with(|(practice, _)| practice.comment.clone()));
    let recording = move || live.recorder.with(|recorder| recorder.recording);
    view! {
        {move || session.get().map(|session| {
            let exercise_id = exercise_id.clone();
            view! {
                <div class="session-notes">
                    <CommentField label="Comment on this exercise (optional)" saved
                        path="/practice"
                        request=move |comment| PracticeAction::Comment {
                            exercise_id: exercise_id.clone(),
                            comment,
                        } />
                    <Show when=move || !recording()>
                        <a class="download" href=session_export(&session) download="">"Export session"</a>
                    </Show>
                </div>
            }
        })}
    }
}

pub fn session_export(session_id: &str) -> String {
    format!("{API}/sessions/{session_id}/export")
}

#[component]
fn SessionControls(
    live: Live,
    pending: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    capture: CaptureUi,
    check_in: bool,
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
                <Show when=move || !check_in && !finished() && matches!(phase(), PracticePhase::Active | PracticePhase::Paused)>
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
            <Show when=move || !check_in>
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
            </Show>
        </div>
    }
}
