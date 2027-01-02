use leptos::{prelude::*, task::spawn_local};
use pianissimo_domain::{
    competency::syllabus::{boards, form_label, Checklist, Requirement},
    Hands,
};

use super::fetch;

#[component]
pub fn SyllabusView(board_id: &'static str, open_skill: Callback<String>) -> impl IntoView {
    let board = boards()
        .into_iter()
        .find(|board| board.id == board_id)
        .expect("dashboard board");
    let level = RwSignal::new(board.levels[0].id.clone());
    let checklist = RwSignal::new(None::<Checklist>);
    let error = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let id = level.get();
        checklist.set(None);
        error.set(None);
        spawn_local(async move {
            let response = fetch(&format!("/competencies/syllabuses/{board_id}/{id}")).await;
            if level.try_get_untracked().as_ref() != Some(&id) {
                return;
            }
            match response {
                Ok(view) => {
                    let _ = checklist.try_set(Some(view));
                }
                Err(message) => {
                    let _ = error.try_set(Some(message));
                }
            }
        });
    });
    view! {
        <section class="syllabus-view" aria-label=format!("{} scale requirements", board.label)>
            <div class="syllabus-heading">
                <div>
                    <h2>{board.label.clone()}</h2><p>{board.edition}</p>
                </div>
                <label>"Syllabus level"
                    <select prop:value=move || level.get()
                        on:change=move |event| level.set(event_target_value(&event))>
                        {board.levels.into_iter().map(|level| view! { <option value=level.id>{level.label}</option> }).collect_view()}
                    </select>
                </label>
            </div>
            <div role="status" class="practice-feedback">{move || error.get()}</div>
            {move || checklist.with(|list| match list {
                Some(list) => {
                    let demonstrated = list.rows.iter().filter(|row| row.evidence.as_ref().is_some_and(|item| item.pace_reached)).count();
                    let rows = list.rows.iter().map(|row| requirement(row, open_skill, board_id == "abrsm")).collect_view();
                    view! {
                        <div class="syllabus-summary">
                            <strong>{format!("{demonstrated} of {} scale tasks with matched notes at the published pace", list.rows.len())}</strong>
                            <p>"Memory, articulation and exam readiness require separate review."</p>
                            <a href=list.source.clone() target="_blank" rel="noopener noreferrer">"Official scale requirements"</a>
                            {list.errata.as_ref().map(|url| view! { <a href=url.clone() target="_blank" rel="noopener noreferrer">"Errata"</a> })}
                        </div>
                        <div class="syllabus-table">
                            <table aria-label=format!("{} {} scale checklist", list.board, list.level)>
                                <thead><tr><th scope="col">"Scale task"</th><th scope="col">{list.pace.label()}</th><th scope="col">"Your evidence"</th></tr></thead>
                                <tbody>{rows}</tbody>
                            </table>
                        </div>
                    }.into_any()
                }
                None if error.with(Option::is_none) => view! { <p role="status">"Loading scale requirements…"</p> }.into_any(),
                None => ().into_any(),
            })}
        </section>
    }
}

fn requirement(
    row: &Requirement,
    open_skill: Callback<String>,
    require_no_pedal: bool,
) -> impl IntoView {
    let form = row
        .forms
        .iter()
        .map(|form| form_label(form))
        .collect::<Vec<_>>()
        .join(" or ");
    let hands = match row.hands {
        Hands::Left => "Left hand",
        Hands::Right => "Right hand",
        Hands::Both => "Both hands",
    };
    let range = match row.span {
        0 => "To the fifth".into(),
        1 => "1 octave".into(),
        octaves => format!("{octaves} octaves"),
    };
    let pace = match row.alternative_bpm {
        Some(alternate) => format!("{} BPM blocked / {alternate} BPM broken", row.bpm),
        None => format!("{} BPM", row.bpm),
    };
    let subdivision = format!(
        "{} {} per {}",
        row.notes_per_beat,
        if row.notes_per_beat == 1 {
            "attack"
        } else {
            "attacks"
        },
        row.beat.label()
    );
    let skills: Vec<_> = row
        .skill_ids
        .iter()
        .cloned()
        .zip(row.forms.iter().map(|form| form_label(form).to_owned()))
        .collect();
    let evidence = match &row.evidence {
        Some(item) => {
            let status = if item.pace_reached { "Notes matched · pace reached" } else { "Notes matched · below pace" };
            let pedal = require_no_pedal.then(|| match item.pedal_used {
                Some(false) => "Pedal unused in capture",
                Some(true) => "Pedal detected · ABRSM requires pedal-free playing",
                None => "Pedal use unverified",
            });
            view! {
                <strong>{status}</strong>
                <span>{format!("{:.1} BPM at syllabus subdivision · {}", item.equivalent_bpm, item.purpose.label())}</span>
                {(!item.timing_passed_on_take).then(|| view! { <span>"Timing outside this take’s check-in limits"</span> })}
                {pedal.map(|text| view! { <span>{text}</span> })}
                <a href=item.recording.session_export_path.clone()>"Session evidence"</a>
            }.into_any()
        }
        None if skills.is_empty() => view! { <span>"Instructor review · this pattern has no automatic evidence match"</span> }.into_any(),
        None => view! { <span>"Awaiting a matching take"</span> }.into_any(),
    };
    view! {
        <tr>
            <th scope="row">
                <strong>{format!("{} {form}", row.key)}</strong>
                <span>{format!("{hands} · {range} · {}", row.pattern.label())}</span>
                <span>{row.articulation.label()}</span>
            </th>
            <td><strong>{pace}</strong><span>{subdivision}</span></td>
            <td>
                <div class="syllabus-evidence">{evidence}</div>
                {skills.into_iter().map(|(id, title)| view! {
                    <button class="quiet-button" on:click=move |_| open_skill.run(id.clone())>{format!("Open {title} skill")}</button>
                }).collect_view()}
            </td>
        </tr>
    }
}
