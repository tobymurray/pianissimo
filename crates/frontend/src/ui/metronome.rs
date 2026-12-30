use leptos::{html, prelude::*};
use pianissimo_domain::{MetronomeCommand as Command, Piano, METERS, TEMPO_MAX, TEMPO_MIN};

use super::{operation, Live};

pub fn send(live: Live, pending: RwSignal<bool>, command: Command) {
    if live.connected.get_untracked() {
        operation("/metronome", command, pending, live.metronome_error);
    }
}

#[component]
pub fn Metronome(live: Live, pending: RwSignal<bool>, compact: bool) -> impl IntoView {
    let tempo = NodeRef::<html::Input>::new();
    let meter = NodeRef::<html::Select>::new();
    let volume = NodeRef::<html::Select>::new();
    let settings_open = RwSignal::new(false);
    let state = Memo::new(move |_| {
        live.recorder
            .with(|recorder| recorder.piano.metronome().cloned())
    });
    let disabled = move || !live.connected.get() || state.get().is_none() || pending.get();
    let current_bpm = move || state.with(|value| value.as_ref().map(|s| s.bpm));
    let running = move || state.with(|value| value.as_ref().map(|s| s.running));
    let adjust = |delta: i16, label: &'static str| {
        view! {
            <button disabled=disabled aria-label=label on:click=move |_| {
                send(live, pending, Command::AdjustTempo { delta });
            }>{if delta < 0 { format!("−{}", -delta) } else { format!("+{delta}") }}</button>
        }
    };
    let settings = || {
        view! {
                <div class="meter-settings">
                    <form class="tempo-entry" on:submit=move |event| {
                        event.prevent_default();
                        if let Some(input) = tempo.get() {
                            if let Ok(bpm) = input.value().parse() {
                                send(live, pending, Command::Tempo { bpm });
                                input.set_value("");
                            }
                        }
                    }>
                        <label for="enter-tempo">"Set tempo"</label>
                        <div class="inline">
                            <input id="enter-tempo" type="number" inputmode="numeric"
                                min=TEMPO_MIN max=TEMPO_MAX required node_ref=tempo disabled=disabled
                                placeholder=move || current_bpm().map_or("BPM".into(), |bpm| bpm.to_string()) />
                            <button type="submit" disabled=disabled>"Set"</button>
                        </div>
                    </form>
                    <div class="select-pair">
                        <div><label for="meter">"Time signature"</label>
                            <select id="meter" node_ref=meter disabled=disabled
                                prop:value=move || state.with(|s| s.as_ref().map_or(String::new(), |v| v.beat.clone()))
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    if let Some(select) = meter.get() {
                                        let confirmed = state.with_untracked(|s| s.as_ref().map(|v| v.beat.clone())).unwrap_or_default();
                                        select.set_value(&confirmed);
                                    }
                                    send(live, pending, Command::Meter { meter: value });
                                }>
                                <option disabled value="">"—"</option>
                                {METERS.into_iter().map(|value| view! { <option value=value>{value}</option> }).collect_view()}
                            </select>
                        </div>
                        <div><label for="volume">"Volume"</label>
                            <select id="volume" node_ref=volume disabled=disabled
                                prop:value=move || state.with(|s| s.as_ref().map_or(String::new(), |v| v.volume.to_string()))
                                on:change=move |event| {
                                    let value = event_target_value(&event);
                                    if let Some(select) = volume.get() {
                                        let confirmed = state.with_untracked(|s| s.as_ref().map(|v| v.volume.to_string())).unwrap_or_default();
                                        select.set_value(&confirmed);
                                    }
                                    if let Ok(volume) = value.parse() {
                                        send(live, pending, Command::Volume { volume });
                                    }
                                }>
                                <option disabled value="">"—"</option>
                                {(1..=10).map(|value| view! { <option value=value>{value}</option> }).collect_view()}
                            </select>
                        </div>
                    </div>
                    <div class="presets" aria-label="Tempo presets">
                        {[60, 80, 100, 120].into_iter().map(|bpm| view! {
                            <button disabled=disabled class:selected=move || current_bpm() == Some(bpm)
                                aria-label=format!("{bpm} BPM preset")
                                on:click=move |_| send(live, pending, Command::Tempo { bpm })>{bpm}</button>
                        }).collect_view()}
                    </div>
                </div>
        }
    };
    view! {
        <section class:compact=compact class="metronome panel" aria-label="FP-10 metronome"
            aria-busy=move || pending.get().to_string()>
            <div class="tempo-controls">
                <div class="tempo-readout">
                    <span class="bpm">{move || current_bpm().map_or("—".into(), |bpm| bpm.to_string())}</span>
                    <span class="tempo-unit">
                        "BPM"
                        {move || state.with(|value| value.as_ref().map(|s| {
                            let unit = match s.tempo_unit.as_str() {
                                "half" => "half note",
                                "eighth" => "eighth note",
                                "dotted-quarter" => "dotted quarter",
                                _ => "quarter note",
                            };
                            if compact && unit == "quarter note" {
                                format!(" · {}", s.beat)
                            } else {
                                format!(" · {unit}")
                            }
                        }))}
                    </span>
                </div>
                <div class="tempo-steps">
                    {adjust(-5, "Decrease tempo by five")}
                    {adjust(-1, "Decrease tempo by one")}
                    {adjust(1, "Increase tempo by one")}
                    {adjust(5, "Increase tempo by five")}
                </div>
                <button class="primary play-button" class:playing=move || running() == Some(true)
                    aria-label=move || if running() == Some(true) { "Stop metronome" } else { "Start metronome" }
                    disabled=disabled
                    on:click=move |_| {
                        if let Some(running) = running() {
                            send(live, pending, Command::Running { running: !running });
                        }
                    }>
                    {move || match (running() == Some(true), compact) {
                        (true, true) => "Stop",
                        (false, true) => "Start",
                        (true, false) => "Stop metronome",
                        (false, false) => "Start metronome",
                    }}
                </button>
                {compact.then(|| view! {
                    <button class="quiet-button metronome-settings-toggle" type="button"
                        aria-label="Metronome settings" aria-controls="practice-metronome-settings"
                        aria-expanded=move || settings_open.get().to_string()
                        on:click=move |_| settings_open.update(|open| *open = !*open)>
                        "Settings"
                    </button>
                })}
            </div>
            {if compact {
                view! {
                    <div id="practice-metronome-settings" hidden=move || !settings_open.get()>
                        {settings()}
                    </div>
                }.into_any()
            } else {
                settings().into_any()
            }}
            <div class="command-feedback" role="status">
                {move || {
                    if pending.get() {
                        return Some("Waiting for the piano…".into());
                    }
                    if !live.connected.get() {
                        return Some("Connecting to Pianissimo…".into());
                    }
                    if let Some(message) = live.metronome_error.get() {
                        return Some(message);
                    }
                    live.recorder.with(|recorder| match &recorder.piano {
                        Piano::Unsupported { reason } | Piano::Unavailable { reason } => Some(reason.clone()),
                        Piano::Disconnected => Some("Turn on the FP-10 or check its USB connection.".into()),
                        Piano::Offline => Some("Waiting for the recorder service.".into()),
                        Piano::Connecting => Some("Reading the piano’s settings…".into()),
                        Piano::Ready { .. } => None,
                    })
                }}
            </div>
        </section>
    }
}
