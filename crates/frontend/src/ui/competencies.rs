use std::collections::BTreeMap;

use leptos::{prelude::*, task::spawn_local};
use pianissimo_domain::{
    competency::{
        inversion_label, scale_span_label, Category, Challenge, ComfortReport, Criteria,
        Curriculum, Evidence, InstructorAssessment, Origin, Outcome, Purpose, ResultSummary, Skill,
        KEYS,
    },
    Hands, API,
};
use serde::Deserialize;

use super::{fetch, post, Live, Page};

#[derive(Deserialize)]
struct Catalog {
    curriculum: Curriculum,
    skills: Vec<Skill>,
    progress: BTreeMap<String, Overview>,
}

#[derive(Deserialize)]
struct Overview {
    historical_level: u8,
    needs_reassessment: bool,
}

#[derive(Deserialize)]
struct Detail {
    skill: Skill,
    prerequisites: Vec<Skill>,
    challenges: Vec<Challenge>,
    progress: Option<ResultSummary>,
}

const LEVELS: [&str; 5] = [
    "Not introduced",
    "Can perform with guidance",
    "Independent but inconsistent",
    "Reliable at a practical tempo",
    "Spontaneous musical application",
];

fn level(number: u8) -> &'static str {
    LEVELS
        .get(usize::from(number))
        .copied()
        .unwrap_or(LEVELS[0])
}

fn hand_label(hand: Hands) -> &'static str {
    match hand {
        Hands::Left => "Left",
        Hands::Right => "Right",
        Hands::Both => "Both",
    }
}

fn show_date(seconds: i64) -> String {
    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(seconds as f64 * 1_000.0))
        .to_iso_string()
        .as_string()
        .and_then(|date| date.get(..10).map(str::to_owned))
        .unwrap_or_default()
}

fn outcome(result: Outcome) -> &'static str {
    match result {
        Outcome::Passed => "Passed",
        Outcome::BelowCriteria => "Below criteria",
        Outcome::Insufficient => "Insufficient evidence",
    }
}

fn failure_label(metric: &str) -> &str {
    match metric {
        "attack_count" => "Complete sequence",
        "pitches_or_voicing" => "Pitches or voicing",
        "tempo" => "Target tempo",
        "timing" => "Timing between attacks",
        "effective_target_mismatch" => "Check-in conditions changed",
        "unreadable_midi" => "Unreadable MIDI",
        "no_attacks" => "No attacks",
        _ => metric,
    }
}

#[component]
pub fn Competencies(live: Live, page: RwSignal<Page>) -> impl IntoView {
    let catalog = RwSignal::new(None::<Catalog>);
    let detail = RwSignal::new(None::<Detail>);
    let selected = RwSignal::new(String::new());
    let category = RwSignal::new(Category::Scales);
    let contrary = RwSignal::new(false);
    let syllabus_board = RwSignal::new(None::<&'static str>);
    let family = RwSignal::new(String::from("scale-major"));
    let octaves = RwSignal::new(1u8);
    let hand = RwSignal::new(Hands::Right);
    let tempo = RwSignal::new(72u16);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let refresh = Callback::new(move |()| {
        spawn_local(async move {
            match fetch("/competencies").await {
                Ok(value) => {
                    let _ = catalog.try_set(Some(value));
                }
                Err(message) => {
                    let _ = error.try_set(Some(message));
                }
            }
        });
    });
    let open = Callback::new(move |id: String| {
        selected.set(id.clone());
        detail.set(None);
        error.set(None);
        spawn_local(async move {
            let value = fetch(&format!("/competencies/{id}")).await;
            if selected.try_get_untracked().as_deref() == Some(id.as_str()) {
                match value {
                    Ok(value) => {
                        let _ = detail.try_set(Some(value));
                    }
                    Err(message) => {
                        let _ = error.try_set(Some(message));
                    }
                }
            }
        });
    });
    let launch = Callback::new(move |(skill_id, purpose): (String, Purpose)| {
        busy.set(true);
        error.set(None);
        let tempo_bpm = (purpose == Purpose::TempoProbe).then(|| tempo.get_untracked());
        spawn_local(async move {
            let value =
                serde_json::json!({"skill_id":skill_id, "purpose":purpose, "tempo_bpm":tempo_bpm});
            match post("/competencies/launch", &value).await {
                Ok(()) => {
                    let _ = page.try_set(Page::Practice);
                }
                Err(message) => {
                    let _ = error.try_set(Some(message));
                }
            }
            let _ = busy.try_set(false);
        });
    });
    let report = Callback::new(move |report: ComfortReport| {
        let id = selected.get_untracked();
        spawn_local(async move {
            match post("/competencies/comfort", &report).await {
                Ok(()) => {
                    open.run(id);
                    refresh.run(());
                }
                Err(message) => {
                    let _ = error.try_set(Some(message));
                }
            }
        });
    });
    let tab = move |next| {
        category.set(next);
        hand.set(Hands::Right);
        if let Some(id) = catalog.with(|data| {
            data.as_ref().and_then(|data| {
                data.curriculum
                    .families
                    .iter()
                    .find(|family| family.category == next)
                    .map(|family| family.id.clone())
            })
        }) {
            family.set(id);
        }
        detail.set(None);
        selected.set(String::new());
    };
    refresh.run(());
    let open_from_syllabus = Callback::new(move |id: String| {
        syllabus_board.set(None);
        category.set(Category::Scales);
        catalog.with(|data| {
            if let Some(skill) = data
                .as_ref()
                .and_then(|data| data.skills.iter().find(|skill| skill.id == id))
            {
                family.set(skill.family_id.clone());
                octaves.set(skill.octaves.unwrap_or(1));
                contrary.set(!skill.motion.is_similar());
            }
        });
        open.run(id);
    });

    view! {
        <section class="competency-dashboard">
            <header class="view-heading competency-heading">
                <h1>"Competencies"</h1>
                <a href=format!("{API}/competencies/profile") download>"Export profile"</a>
            </header>
            <div class="competency-tabs" role="group" aria-label="Competency views">
                <button aria-pressed=move || syllabus_board.get().is_none()
                    on:click=move |_| syllabus_board.set(None)>"Skills"</button>
                <button aria-pressed=move || syllabus_board.get() == Some("abrsm")
                    on:click=move |_| syllabus_board.set(Some("abrsm"))>"ABRSM"</button>
                <button aria-pressed=move || syllabus_board.get() == Some("rcm")
                    on:click=move |_| syllabus_board.set(Some("rcm"))>"RCM"</button>
            </div>
            {move || syllabus_board.get().map(|board_id| view! {
                <super::syllabus::SyllabusView board_id open_skill=open_from_syllabus />
            })}
            <Show when=move || syllabus_board.get().is_none()>
            <div class="competency-tabs" role="group" aria-label="Skill categories">
                {Category::ALL.map(|item| view! {
                    <button aria-pressed=move || category.get() == item
                        on:click=move |_| tab(item)>{item.label()}</button>
                })}
            </div>
            <div role="status" class="practice-feedback">{move || error.get()}</div>
            {move || catalog.with(|data| data.as_ref().map(|data| {
                let category = category.get();
                let contrary_view = category == Category::Scales && contrary.get();
                let skills: Vec<_> = data.skills.iter().filter(|skill| {
                    skill.category == category && (!skill.motion.is_similar()) == contrary_view
                }).collect();
                let reliable = skills.iter().filter(|skill| data.progress.get(&skill.id).is_some_and(|progress| progress.historical_level >= 3)).count();
                let due = skills.iter().filter(|skill| data.progress.get(&skill.id).is_some_and(|progress| progress.needs_reassessment)).count();
                let requested_family = family.get();
                let family_id = if skills.iter().any(|skill| skill.family_id == requested_family) {
                    requested_family
                } else {
                    skills.first().map(|skill| skill.family_id.clone()).unwrap_or_default()
                };
                let requested_range = octaves.get();
                let ranges: std::collections::BTreeSet<u8> = skills.iter().filter(|skill| skill.family_id == family_id)
                    .filter_map(|skill| skill.octaves).collect();
                let visible_range = if ranges.contains(&requested_range) { requested_range } else { ranges.first().copied().unwrap_or(1) };
                let selected_hand = hand.get();
                let active_skill = selected.get();
                let progress = &data.progress;
                view! {
                    <div class="competency-coverage">
                        <span>{format!("{reliable} of {} skills demonstrated reliably", skills.len())}</span>
                        <progress max=skills.len() value=reliable aria-label="Reliable skills"></progress>
                        {(due > 0).then(|| view! { <span>{format!("{due} due for reassessment")}</span> })}
                    </div>
                    {if category.keyed() {
                        let families = data.curriculum.families.iter().filter(|item| item.category == category).map(|item| {
                            skills.iter().any(|skill| skill.key.is_some() && skill.family_id == item.id)
                                .then(|| view! { <option value=item.id.clone()>{item.title.clone()}</option> })
                        }).collect_view();
                        let filtered: Vec<_> = skills.into_iter().filter(|skill| {
                            skill.family_id == family_id && skill.octaves.is_none_or(|range| range == visible_range)
                                && (category == Category::Scales || skill.hands == Some(selected_hand))
                        }).collect();
                        let columns: Vec<_> = if contrary_view {
                            let separations: std::collections::BTreeSet<_> = filtered.iter()
                                .filter_map(|skill| skill.motion.separation()).collect();
                            separations.into_iter().map(|distance| {
                                let label = if distance == 0 { "Shared starting key".into() }
                                    else { format!("{distance} semitones apart") };
                                (Some(Hands::Both), None, Some(distance), label)
                            }).collect()
                        } else if category == Category::Scales {
                            [Hands::Left, Hands::Right, Hands::Both].map(|hand| {
                                (Some(hand), None, None, hand_label(hand).to_string())
                            }).into()
                        } else {
                            (0..=filtered.iter().filter_map(|skill| skill.inversion).max().unwrap_or(0))
                                .map(|inversion| (None, Some(inversion), None, inversion_label(inversion).to_string())).collect()
                        };
                        let range_options = ranges.iter().map(|range| view! {
                            <option value=range.to_string()>{scale_span_label(*range)}</option>
                        }).collect_view();
                        let heading = columns.iter().map(|(_, _, _, title)| view!{ <th scope="col">{title.clone()}</th> }).collect_view();
                        let other_skills = data.skills.iter().filter(|skill| skill.category == category && skill.key.is_none())
                            .map(|skill| skill_list_entry(skill, progress)).collect::<Vec<_>>();
                        let rows = KEYS.iter().enumerate().map(|(key, name)| {
                            let cells = columns.iter().map(|(hand, inversion, separation, _)| {
                                let skill = filtered.iter().find(|item| item.key == Some(key as u8)
                                    && hand.is_none_or(|value| item.hands == Some(value))
                                    && item.inversion == *inversion && item.motion.separation() == *separation);
                                view! { <td>{skill.map(|skill| {
                                    let state = progress.get(&skill.id);
                                    let number = state.map_or(0, |item| item.historical_level);
                                    let due = state.is_some_and(|item| item.needs_reassessment);
                                    let id = skill.id.clone();
                                    let status = if number == 0 && state.is_some() { "Introduced · first pass pending" } else { level(number) };
                                    let label = format!("{} · {status}{}", skill.title, if due { " · Reassess" } else { "" });
                                    view! {
                                        <button class="competency-cell" data-level=number title=label.clone()
                                            aria-label=label aria-pressed=id == active_skill
                                            on:click=move |_| open.run(id.clone())>
                                            <span>{number}</span>{due.then(|| view! { <span class="reassessment-dot" aria-hidden="true"></span> })}
                                        </button>
                                    }
                                })}</td> }
                            }).collect_view();
                            view! { <tr><th scope="row">{*name}</th>{cells}</tr> }
                        }).collect_view();
                        view! {
                            <div class="competency-filters">
                                {(category == Category::Scales).then(|| view! {
                                    <label>"Motion"
                                        <select prop:value=if contrary_view { "contrary" } else { "similar" }
                                            on:change=move |event| {
                                                contrary.set(event_target_value(&event) == "contrary");
                                                detail.set(None);
                                                selected.set(String::new());
                                            }>
                                            <option value="similar">"Similar motion"</option>
                                            <option value="contrary">"Contrary motion"</option>
                                        </select>
                                    </label>
                                })}
                                <label>{if category == Category::Scales { "Scale type" } else { "Chord quality" }}
                                    <select prop:value=family_id on:change=move |event| family.set(event_target_value(&event))>{families}</select>
                                </label>
                                {(category != Category::Scales).then(|| view! {
                                    <label>"Hands"
                                        <select prop:value=hand_label(selected_hand) on:change=move |event| hand.set(match event_target_value(&event).as_str() {
                                            "Left" => Hands::Left, "Both" => Hands::Both, _ => Hands::Right,
                                        })>
                                            <option>"Right"</option><option>"Left"</option>
                                            {(category == Category::Arpeggios).then(|| view! { <option>"Both"</option> })}
                                        </select>
                                    </label>
                                })}
                                {(category != Category::Chords).then(|| view!{
                                    <label>"Range"
                                        <select prop:value=visible_range.to_string()
                                            on:change=move |event| octaves.set(event_target_value(&event).parse().unwrap_or(1))>
                                            {range_options}
                                        </select>
                                    </label>
                                })}
                            </div>
                            <div class="competency-matrix">
                                <table aria-label=format!("{} competency matrix", category.label())>
                                    <thead><tr><th scope="col">"Key"</th>{heading}</tr></thead><tbody>{rows}</tbody>
                                </table>
                            </div>
                            <p class="competency-legend">"0 Not introduced · 1 Guided · 2 Independent · 3 Reliable · 4 Application"</p>
                            <SkillList skills=other_skills open />
                        }.into_any()
                    } else {
                        let entries = skills.into_iter().map(|skill| skill_list_entry(skill, progress)).collect();
                        view! { <SkillList skills=entries open /> }.into_any()
                    }}
                }
            }))}
            {move || detail.with(|value| value.as_ref().map(|detail| {
                detail_view(detail, live, launch, report, open, busy, tempo)
            }))}
            <InstructorImport busy refresh open selected error />
            </Show>
        </section>
    }
}

type SkillEntry = (String, String, String);

fn skill_list_entry(skill: &Skill, progress: &BTreeMap<String, Overview>) -> SkillEntry {
    let label = progress.get(&skill.id).map_or_else(
        || level(0).to_string(),
        |state| {
            if state.needs_reassessment {
                format!("{} · Reassess", level(state.historical_level))
            } else if state.historical_level == 0 {
                "Introduced · first pass pending".into()
            } else {
                level(state.historical_level).into()
            }
        },
    );
    (skill.id.clone(), skill.title.clone(), label)
}

#[component]
fn SkillList(skills: Vec<SkillEntry>, open: Callback<String>) -> impl IntoView {
    view! {
        <ul class="competency-list">
            {skills.into_iter().map(|(id, title, status)| view! {
                <li><button on:click=move |_| open.run(id.clone())>
                    <span>{title}</span><span>{status}</span>
                </button></li>
            }).collect_view()}
        </ul>
    }
}

fn detail_view(
    detail: &Detail,
    live: Live,
    launch: Callback<(String, Purpose)>,
    report: Callback<ComfortReport>,
    open: Callback<String>,
    busy: RwSignal<bool>,
    tempo: RwSignal<u16>,
) -> impl IntoView {
    let progress = detail.progress.as_ref();
    let number = progress.map_or(0, |progress| progress.level.number);
    let historical = progress.map_or(0, |progress| progress.historical_level.number);
    let history = progress.map(|progress| {
        let rows = progress
            .evidence
            .iter()
            .rev()
            .map(|item| evidence_view(item, progress, report))
            .collect_view();
        view! {
            <details open>
                <summary>"Assessment history"</summary>
                <ul class="competency-evidence">{rows}</ul>
            </details>
        }
    });
    view! {
        <section class="competency-detail" aria-label="Selected competency">
            <h2>{detail.skill.title.clone()}</h2>
            <p><strong>{if number == 0 && progress.is_some() { "Introduced · first pass pending".into() } else { format!("{number} · {}", level(number)) }}</strong>
                {(historical > number).then(|| format!(" · Previously demonstrated level {historical}"))}
            </p>
            {progress.map(|progress| view! {
                <dl class="competency-facts">
                    <div><dt>"Retention"</dt><dd>{if progress.needs_reassessment { "Reassess" } else if progress.retention_passed { "Demonstrated" } else { "Pending" }}</dd></div>
                    <div><dt>"Repeatability"</dt><dd>{if progress.repeatable { "Across sessions" } else { "Needs separate sessions" }}</dd></div>
                    <div><dt>"Transfer"</dt><dd>{if progress.transfer_passed { "Instructor confirmed" } else { "Pending" }}</dd></div>
                    <div><dt>"Reassessment date"</dt><dd>{progress.retention_due_at.map(show_date).unwrap_or_else(|| "After first independent pass".into())}</dd></div>
                    <div><dt>"Highest comfortable tempo"</dt><dd>{progress.maximum_comfortable_bpm.map(|bpm| format!("{bpm} BPM · self-report and passed take")).unwrap_or_else(|| "Awaiting a comfort report".into())}</dd></div>
                </dl>
                {(!progress.persistent_weaknesses.is_empty()).then(|| format!("Repeated difficulty · {}", progress.persistent_weaknesses.iter().map(|s| failure_label(s)).collect::<Vec<_>>().join(", ")))}
                {(!progress.recent_improvements.is_empty()).then(|| format!("Recent improvement · {}", progress.recent_improvements.iter().map(|s| failure_label(s)).collect::<Vec<_>>().join(", ")))}
            })}
            {(!detail.prerequisites.is_empty()).then(|| view! {
                <div class="competency-prerequisites">
                    <h3>"Suggested prerequisites"</h3>
                    {detail.prerequisites.iter().map(|skill| {
                        let id = skill.id.clone();
                        view! { <button on:click=move |_| open.run(id.clone())>{skill.title.clone()}</button> }
                    }).collect_view()}
                </div>
            })}
            <h3>"Check-ins"</h3>
            <ul class="competency-list competency-challenges">
                {detail.challenges.iter().map(|challenge| {
                    let skill = challenge.skill_id.clone();
                    let purpose = challenge.purpose;
                    let state = progress.map(|progress| if progress.overdue.contains(&purpose) { "Reassess" }
                        else if progress.passed.contains(&purpose) { "Passed" } else { "Available" });
                    let criteria = match &challenge.criteria {
                        Criteria::Midi { tempo_bpm, limits, moments, .. } => {
                            let tempo_target = if purpose == Purpose::TempoProbe { "Selected tempo".into() } else { format!("{tempo_bpm} BPM") };
                            format!("{tempo_target} · {} correct attacks · tempo ±{}% · intervals ±{}%",
                                moments.len(), limits.tempo_tolerance_percent, limits.interval_tolerance_percent)
                        }
                        Criteria::Instructor { rubric } => rubric.join(" "),
                    };
                    view! { <li>
                        <div><strong>{purpose.label()}</strong><span>{state}</span></div>
                        <p>{criteria}</p>
                        {(purpose == Purpose::TempoProbe).then(|| view!{
                            <label>"BPM" <input type="number" min="10" max="500" prop:value=move || tempo.get()
                                on:change=move |event| if let Ok(value) = event_target_value(&event).parse() { tempo.set(value); } /></label>
                        })}
                        <button disabled=move || busy.get() || !live.connected.get()
                            on:click=move |_| launch.run((skill.clone(), purpose))>
                            {if matches!(challenge.criteria, Criteria::Instructor { .. }) { "Open rubric challenge" } else { "Launch check-in" }}
                        </button>
                    </li> }
                }).collect_view()}
            </ul>
            {history}
        </section>
    }
}

fn evidence_view(
    item: &Evidence,
    progress: &ResultSummary,
    report: Callback<ComfortReport>,
) -> impl IntoView {
    let id = item.id.clone();
    let alternative_id = id.clone();
    let comfort = progress
        .comfort_reports
        .iter()
        .find(|entry| entry.evidence_id == item.id)
        .map(|entry| entry.comfortable);
    let is_measured = matches!(item.origin, Origin::Midi { .. });
    let description = match &item.origin {
        Origin::Midi { metrics } => format!(
            "MIDI · {} of {} attacks match · {} · click {}{}",
            metrics.matching_attacks,
            metrics.expected_attacks,
            metrics
                .demonstrated_bpm
                .map(|tempo| format!("{tempo:.1} BPM"))
                .unwrap_or_else(|| "tempo unavailable".into()),
            metrics.metronome,
            metrics
                .max_interval_error_percent
                .map(|error| format!(" · max interval error {error:.1}%"))
                .unwrap_or_default()
        ),
        Origin::Instructor { assessment } => format!(
            "Instructor · {} · {} · {}",
            assessment.assessor, assessment.context, assessment.rationale
        ),
    };
    view! {
        <li>
            <div><strong>{format!("{} · {}", item.challenge.purpose.label(), outcome(item.outcome))}</strong>
                <time>{show_date(item.performed_at)}</time></div>
            <p>{description}</p>
            {match &item.origin {
                Origin::Midi { metrics } if !metrics.failures.is_empty() => Some(
                    metrics.failures.iter().map(|reason| failure_label(reason)).collect::<Vec<_>>().join(" · ")
                ),
                _ => None,
            }}
            {item.recording.as_ref().map(|reference| view! {
                <a href=reference.session_export_path.clone()>"Session evidence"</a>
            })}
            {(is_measured && item.outcome == Outcome::Passed).then(|| view!{
                <div class="competency-comfort" role="group" aria-label="How this tempo felt">
                    <button aria-pressed=comfort == Some(true) on:click=move |_| report.run(ComfortReport {
                        evidence_id: id.clone(), comfortable: true, comment: String::new(),
                    })>"Comfortable"</button>
                    <button aria-pressed=comfort == Some(false) on:click=move |_| report.run(ComfortReport {
                        evidence_id: alternative_id.clone(), comfortable: false, comment: String::new(),
                    })>"At my limit"</button>
                </div>
            })}
        </li>
    }
}

#[component]
fn InstructorImport(
    busy: RwSignal<bool>,
    refresh: Callback<()>,
    open: Callback<String>,
    selected: RwSignal<String>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let input = RwSignal::new(String::new());
    let saved = RwSignal::new(false);
    view! {
        <details class="competency-import">
            <summary>"Import instructor assessment"</summary>
            <label>"Assessment JSON"
                <textarea rows="5" prop:value=move || input.get()
                    on:input=move |event| { input.set(event_target_value(&event)); saved.set(false); }></textarea>
            </label>
            <button disabled=move || busy.get() || input.with(|value| value.trim().is_empty())
                on:click=move |_| {
                    error.set(None);
                    let assessment = match serde_json::from_str::<InstructorAssessment>(&input.get_untracked()) {
                        Ok(assessment) => assessment,
                        Err(problem) => { error.set(Some(problem.to_string())); return; }
                    };
                    busy.set(true);
                    let id = selected.get_untracked();
                    spawn_local(async move {
                        match post("/competencies/instructor", &assessment).await {
                            Ok(()) => {
                                let _ = input.try_set(String::new());
                                let _ = saved.try_set(true);
                                if !id.is_empty() { open.run(id); }
                                refresh.run(());
                            }
                            Err(message) => { let _ = error.try_set(Some(message)); }
                        }
                        let _ = busy.try_set(false);
                    });
                }>"Import"</button>
            <span role="status">{move || saved.get().then_some("Assessment imported")}</span>
        </details>
    }
}
