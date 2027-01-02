use leptos::{prelude::*, task::spawn_local};
use pianissimo_domain::{
    reference::{Command, Options, Phase, ScoreInfo},
    Hands, Piano,
};

use super::{fetch, operation, practice::Notation, time_text, Live};

#[component]
pub fn ReferenceTransport(
    live: Live,
    exercise_id: String,
    xml: String,
    description: String,
) -> impl IntoView {
    let info = RwSignal::new(None::<ScoreInfo>);
    let error = RwSignal::new(None::<String>);
    let pending = RwSignal::new(false);
    let id = StoredValue::new(exercise_id);
    let options = RwSignal::new(Options {
        first: 0,
        last: 0,
        fallback_bpm: None,
        speed_percent: 100,
        volume_percent: 65,
        hands: Hands::Both,
        looping: false,
        count_in: false,
    });
    let measure_choices = move || {
        info.with(|score| {
            score
                .as_ref()
                .map_or_else(Vec::new, |score| score.printed.clone())
        })
    };
    let current = Memo::new(move |_| {
        live.recorder.with(|recorder| {
            if recorder
                .reference
                .exercise_id
                .as_ref()
                .is_some_and(|exercise| id.with_value(|id| id == exercise))
                || recorder.reference.error.is_some()
            {
                recorder.reference.clone()
            } else {
                Default::default()
            }
        })
    });
    let current_options = Memo::new(move |_| current.with(|state| state.options.clone()));
    Effect::new(move |_| {
        if let Some(remote) = current_options.get() {
            options.set(remote);
        }
    });
    spawn_local(async move {
        match fetch::<ScoreInfo>("/reference").await {
            Ok(score) if id.try_with_value(|id| *id == score.exercise_id) == Some(true) => {
                if current_options.try_get_untracked().flatten().is_none() {
                    let _ = options
                        .try_update(|options| options.last = score.printed.len().saturating_sub(1));
                }
                let _ = info.try_set(Some(score));
            }
            Ok(_) => {}
            Err(message) => {
                let _ = error.try_set(Some(message));
            }
        }
    });

    let measure = Memo::new(move |_| current.with(|state| state.measure));
    let phase = Memo::new(move |_| current.with(|state| state.phase));
    let running = move || matches!(phase.get(), Phase::CountIn | Phase::Playing);
    let loaded = move || phase.get() != Phase::Stopped;
    let send = move |command| operation("/reference", command, pending, error);
    let disabled = move || {
        pending.get()
            || !live.connected.get()
            || live.recorder.with(|recorder| {
                matches!(
                    recorder.piano,
                    Piano::Offline | Piano::Disconnected | Piano::Connecting
                )
            })
    };
    let selectable = Memo::new(move |_| {
        if !loaded() {
            info.with(|score| Some((0, score.as_ref()?.printed.len().checked_sub(1)?)))
        } else if disabled() {
            None
        } else {
            current_options.with(|o| o.as_ref().map(|o| (o.first, o.last)))
        }
    });
    let highlighted = Signal::derive(move || {
        if loaded() {
            measure.get()
        } else {
            info.with(|score| score.as_ref().map(|_| options.with(|o| o.first)))
        }
    });
    let select_measure = move |index| {
        if !selectable
            .get_untracked()
            .is_some_and(|(first, last)| (first..=last).contains(&index))
        {
            return;
        }
        if loaded() {
            send(Command::Seek { measure: index });
        } else {
            options.update(|options| {
                options.first = index;
                options.last = options.last.max(index);
            });
        }
    };
    let play = move |_| match phase.get_untracked() {
        Phase::Playing | Phase::CountIn => send(Command::Pause),
        Phase::Paused => send(Command::Resume),
        Phase::Stopped => send(Command::Play {
            exercise_id: id.get_value(),
            options: options.get_untracked(),
        }),
    };
    let update = move |_| {
        let options = options.get_untracked();
        send(Command::Configure {
            exercise_id: id.get_value(),
            speed_percent: options.speed_percent,
            volume_percent: options.volume_percent,
            hands: options.hands,
            looping: options.looping,
            count_in: options.count_in,
        });
    };
    let needs_bpm = move || {
        info.with(|score| {
            score
                .as_ref()
                .is_some_and(|score| score.numeric_tempo.is_none())
        })
    };
    view! {
        <section class="reference-player" aria-label="Reference playback">
            <div class="reference-bar">
                <button class="primary" on:click=play
                    disabled=move || disabled() || info.with(Option::is_none)
                        || (!loaded() && (options.with(|o| o.first > o.last) || (needs_bpm() && options.with(|o| o.fallback_bpm.is_none()))))>
                    {move || match phase.get() {
                        Phase::Playing | Phase::CountIn => "Pause reference",
                        Phase::Paused => "Resume reference",
                        Phase::Stopped => "Play reference",
                    }}
                </button>
                <button on:click=move |_| send(Command::Stop) disabled=move || disabled() || !loaded()>"Stop"</button>
                <span class="reference-measure">
                    {move || match phase.get() {
                        Phase::CountIn => "Count-in".to_owned(),
                        Phase::Stopped => "Reference playback".to_owned(),
                        _ => current.with(|state| {
                            let label = info.with(|score| score.as_ref().and_then(|score| score.printed.get(state.measure?)).map(|m| m.number.clone()));
                            label.map_or("Reference playback".into(), |label| format!("Measure {label}"))
                        }),
                    }}
                </span>
                {move || loaded().then(|| view! {
                    <progress aria-label="Passage progress"
                        max=move || current.with(|state| state.duration_us)
                        value=move || current.with(|state| state.position_us)></progress>
                    <span class="reference-time">
                        {move || current.with(|state| {
                            let speed = state.options.as_ref().map_or(100, |options| u64::from(options.speed_percent));
                            format!("{} / {}", time_text(state.position_us / 10 / speed), time_text(state.duration_us / 10 / speed))
                        })}
                    </span>
                })}
            </div>
            <Show when=move || info.with(Option::is_some)>
                <div class="reference-settings">
                    <label>"Pianissimo plays"
                        <select prop:value=move || options.with(|o| match o.hands { Hands::Both => "both", Hands::Left => "left", Hands::Right => "right" })
                            on:change=move |event| options.update(|o| o.hands = match event_target_value(&event).as_str() {
                                "left" => Hands::Left, "right" => Hands::Right, _ => Hands::Both
                            })>
                            <option value="both">"Both hands"</option>
                            <option value="left" disabled=move || !info.with(|score| score.as_ref().is_some_and(|score| score.has_left))>"Left hand"</option>
                            <option value="right" disabled=move || !info.with(|score| score.as_ref().is_some_and(|score| score.has_right))>"Right hand"</option>
                        </select>
                    </label>
                    <label>"Tempo"
                        <select prop:value=move || options.with(|o| o.speed_percent.to_string())
                            on:change=move |event| if let Ok(speed) = event_target_value(&event).parse() { options.update(|o| o.speed_percent = speed); }>
                            {[25, 40, 50, 60, 70, 75, 80, 90, 100, 110, 125, 150, 200].into_iter().map(|speed|
                                view! { <option value=speed>{format!("{speed}%")}</option> }).collect_view()}
                        </select>
                    </label>
                    <Show when=needs_bpm fallback=move || view! {
                        <span>{move || info.with(|score| score.as_ref().and_then(|score| score.numeric_tempo).map(|bpm| format!("{bpm:.0} BPM at 100%")))}</span>
                    }>
                        <label>"Starting BPM"
                            <input type="number" min="10" max="500" inputmode="numeric" placeholder="Enter BPM"
                                disabled=loaded prop:value=move || options.with(|o| o.fallback_bpm.map_or_else(String::new, |bpm| bpm.to_string()))
                                on:input=move |event| options.update(|o| o.fallback_bpm = event_target_value(&event).parse().ok()) />
                        </label>
                    </Show>
                    <label>"Volume"
                        <input type="range" min="0" max="100" step="5" prop:value=move || options.with(|o| o.volume_percent)
                            on:input=move |event| if let Ok(volume) = event_target_value(&event).parse() { options.update(|o| o.volume_percent = volume); } />
                    </label>
                    <label>"From measure"
                        <select disabled=loaded prop:value=move || options.with(|o| o.first.to_string())
                            on:change=move |event| if let Ok(index) = event_target_value(&event).parse() { options.update(|o| o.first = index); }>
                            {move || measure_choices().into_iter().map(|measure| view! {
                                <option value=measure.index selected=move || options.with(|o| o.first == measure.index)>{measure.number}</option>
                            }).collect_view()}
                        </select>
                    </label>
                    <label>"Through measure"
                        <select disabled=loaded prop:value=move || options.with(|o| o.last.to_string())
                            on:change=move |event| if let Ok(index) = event_target_value(&event).parse() { options.update(|o| o.last = index); }>
                            {move || measure_choices().into_iter().map(|measure| view! {
                                <option value=measure.index selected=move || options.with(|o| o.last == measure.index)>{measure.number}</option>
                            }).collect_view()}
                        </select>
                    </label>
                    <Show when=loaded>
                        <label>"Jump to measure"
                            <select disabled=disabled prop:value=move || measure.with(|index| index.map_or_else(String::new, |index| index.to_string()))
                                on:change=move |event| if let Ok(index) = event_target_value(&event).parse() { select_measure(index); }>
                                {move || measure_choices().into_iter().filter(|measure| {
                                    current_options.with(|o| o.as_ref().is_some_and(|o| (o.first..=o.last).contains(&measure.index)))
                                }).map(|measure| view! { <option value=measure.index>{measure.number}</option> }).collect_view()}
                            </select>
                        </label>
                    </Show>
                    <label class="reference-toggle"><input type="checkbox" prop:checked=move || options.with(|o| o.looping)
                        on:change=move |event| options.update(|o| o.looping = event_target_checked(&event)) />"Loop"</label>
                    <label class="reference-toggle"><input type="checkbox" prop:checked=move || options.with(|o| o.count_in)
                        on:change=move |event| options.update(|o| o.count_in = event_target_checked(&event)) />"Count-in"</label>
                    <Show when=move || loaded() && current_options.with(|applied| applied.as_ref().is_some_and(|applied| options.with(|chosen| chosen != applied)))>
                        <button disabled=disabled on:click=update>"Apply playback settings"</button>
                    </Show>
                </div>
                <p class="reference-role">{move || {
                    let hands = if running() { current_options.with(|o| o.as_ref().map(|o| o.hands)) } else { None };
                    match hands.unwrap_or_else(|| options.with(|o| o.hands)) {
                        Hands::Both => "Pianissimo plays both hands. Listen to the reference.",
                        Hands::Left => "Pianissimo plays the left hand. Practice the right hand or listen.",
                        Hands::Right => "Pianissimo plays the right hand. Practice the left hand or listen.",
                    }
                }}</p>
                {move || info.with(|score| score.as_ref().filter(|score| !score.interpreted.is_empty()).map(|score| {
                    view! { <details><summary>"Playback interpretation"</summary>
                        <ul>{score.interpreted.iter().map(|item| view! { <li>{item.clone()}</li> }).collect_view()}</ul>
                    </details> }
                }))}
            </Show>
            <p class="practice-feedback" role="status">{move || error.get().or_else(|| current.with(|s| s.error.clone()))}</p>
        </section>
        <Notation xml description highlighted selectable=Signal::from(selectable) on_measure=Callback::new(select_measure) />
    }
}
