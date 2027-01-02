use leptos::{prelude::*, task::spawn_local};
use pianissimo_domain::{CompletionStatus, Lesson, PracticeAction, PracticePhase, SessionRecord};

use crate::accidentals::lesson_text;

use super::{
    capture::{CaptureUi, RecordButton},
    fetch,
    loading::{LessonFile, LoadButton},
    operation,
    practice::{session_export, PracticeClocks},
    time_text, Live,
};

/// Whether to show the end of the lesson instead of an exercise.
pub fn at_end(live: Live) -> RwSignal<bool> {
    let finished = Memo::new(move |_| live.practice.with(|(state, _)| state.session_finished));
    let place = Memo::new(move |_| {
        live.selection.with(|selection| {
            let lesson = selection.lesson.as_ref();
            let lesson = lesson.map(|lesson| (lesson.id.clone(), lesson.title.clone()));
            (lesson, selection.exercise_index)
        })
    });
    let shown = RwSignal::new(finished.get_untracked());
    Effect::new(move |before: Option<(bool, _)>| {
        let current = (finished.get(), place.get());
        if let Some((was_finished, was_at)) = before {
            // Ending the session ends the lesson, wherever that happened. Any change
            // of exercise leads back into it.
            let value = match was_finished == current.0 {
                true if was_at == current.1 => shown.get_untracked(),
                true => false,
                false => current.0,
            };
            // Drawing the page again for nothing would interrupt a score as it loads.
            if value != shown.get_untracked() {
                shown.set(value);
            }
        }
        current
    });
    shown
}

/// Stops the practice clock, so that reading the summary doesn't count.
pub fn open(
    live: Live,
    shown: RwSignal<bool>,
    pending: RwSignal<bool>,
    error: RwSignal<Option<String>>,
) {
    shown.set(true);
    let active = live
        .practice
        .with_untracked(|(state, _)| state.phase == PracticePhase::Active);
    if active && !live.recorder.with_untracked(|recorder| recorder.recording) {
        operation("/practice", PracticeAction::Pause, pending, error);
    }
}

#[component]
pub fn Ending(
    live: Live,
    lesson: Lesson,
    shown: RwSignal<bool>,
    capture: CaptureUi,
    file: LessonFile,
    pending: RwSignal<bool>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let session = Memo::new(move |_| {
        live.practice
            .with(|(state, _)| (state.session_id.clone(), state.session_finished))
    });
    let running = move || live.practice.with(|(state, _)| state.session_running);
    let finished = move || session.get().1;
    let record = RwSignal::new(None::<SessionRecord>);
    Effect::new(move |_| {
        let (Some(id), _) = session.get() else {
            record.set(None);
            return;
        };
        spawn_local(async move {
            // The list only adds detail, so the page works without it.
            if let Ok(sessions) = fetch::<Vec<SessionRecord>>("/sessions").await {
                let own = sessions
                    .into_iter()
                    .find(|session| session.session_id == id);
                let _ = record.try_set(own);
            }
        });
    });
    let progress = move |id: &str| {
        record.with(|record| {
            let exercises = record.iter().flat_map(|record| &record.exercises);
            let own = exercises
                .into_iter()
                .find(|exercise| exercise.exercise_id == id)?;
            (own.completion_status != CompletionStatus::NotStarted)
                .then(|| format!("Played · {}", time_text(own.active_practice_us / 1000)))
        })
    };
    let disabled = move || !live.connected.get() || pending.get();
    let send = move |action| operation("/practice", action, pending, error);
    let exercises = lesson.exercises.into_iter().map(|exercise| {
        let id = StoredValue::new(exercise.id.unwrap_or_default());
        let played = move || id.with_value(|id| progress(id));
        view! {
            <li class:played=move || played().is_some()>
                <span>{lesson_text(&exercise.title).into_owned()}</span>
                <span>{move || played().unwrap_or_else(|| "Not played".into())}</span>
            </li>
        }
    });
    view! {
        <section class="exercise ending">
            <header>
                <div class="lesson-line">
                    <span class="lesson-name">{lesson_text(&lesson.title).into_owned()}</span>
                    <PracticeClocks live session_total=true />
                </div>
                <div class="exercise-heading">
                    <h1>{move || if finished() { "Session complete" } else { "End of the lesson" }}</h1>
                    <div class="exercise-navigation">
                        <button on:click=move |_| shown.set(false)>"← Back to the exercises"</button>
                    </div>
                </div>
            </header>
            <p class="instructions" role="status">{move || {
                if finished() {
                    "Your session and its recordings are saved."
                } else if running() {
                    "That was the last exercise. Go back to anything you like, or finish here. It's fine to leave some out."
                } else {
                    "That was the last exercise. Nothing has been played in this session yet."
                }
            }}</p>
            <ul class="lesson-summary" aria-label="Exercises">{exercises.collect_view()}</ul>
            <div class="practice-transport" role="group" aria-label="End of the lesson">
                <div class="practice-actions">
                    <Show when=running>
                        <button class="primary" disabled=disabled
                            on:click=move |_| send(PracticeAction::FinishSession)>"Finish session"</button>
                    </Show>
                    <Show when=finished>
                        {move || session.get().0.map(|id| view! {
                            <a class="download" href=session_export(&id) download="">"Export session"</a>
                        })}
                        <button class="quiet-button" disabled=disabled
                            on:click=move |_| send(PracticeAction::Start)>"Start new session"</button>
                    </Show>
                    <LoadButton file />
                    // Recording can go on past the last exercise, and has to be stoppable.
                    <Show when=move || live.recorder.with(|recorder| recorder.recording)>
                        <RecordButton capture />
                    </Show>
                </div>
            </div>
        </section>
    }
}
