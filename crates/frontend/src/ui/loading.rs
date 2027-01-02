use leptos::{html, prelude::*, task::spawn_local};
use pianissimo_domain::{Content, Exercise, Lesson, LESSON_LIMIT};
use wasm_bindgen_futures::JsFuture;

use crate::accidentals::lesson_text;

use super::{put, Live};

/// A lesson chosen from a file, shown before it replaces the current one.
///
/// Choosing a file can suspend the page and drop its connection. Reconnecting draws
/// the exercise again, so this and the file input stay outside it.
#[derive(Clone, Copy)]
pub struct LessonFile {
    live: Live,
    input: NodeRef<html::Input>,
    chosen: RwSignal<Option<Lesson>>,
    pending: RwSignal<bool>,
    error: RwSignal<Option<String>>,
}

impl LessonFile {
    pub fn new(live: Live, pending: RwSignal<bool>, error: RwSignal<Option<String>>) -> Self {
        Self {
            live,
            input: NodeRef::new(),
            chosen: RwSignal::new(None),
            pending,
            error,
        }
    }

    pub fn chosen(self) -> Option<Lesson> {
        self.chosen.get()
    }

    fn available(self) -> bool {
        self.live.connected.get()
            && !self.pending.get()
            && !self.live.recorder.with(|recorder| recorder.recording)
    }

    fn open(self) {
        self.error.set(None);
        if let Some(input) = self.input.get_untracked() {
            input.click();
        }
    }

    fn read(self) {
        let Some(input) = self.input.get_untracked() else {
            return;
        };
        let file = input.files().and_then(|files| files.get(0));
        // Choosing the same file again after correcting it has to count as a change.
        input.set_value("");
        let Some(file) = file else { return };
        spawn_local(async move {
            match read(&file).await {
                Ok(lesson) => {
                    let _ = self.chosen.try_set(Some(lesson));
                }
                Err(message) => {
                    let _ = self.error.try_set(Some(message));
                }
            }
        });
    }

    fn close(self) {
        self.error.set(None);
        self.chosen.set(None);
    }

    fn load(self, at_end: RwSignal<bool>) {
        let Some(lesson) = self.chosen.get_untracked() else {
            return;
        };
        if self.pending.get_untracked() {
            return;
        }
        self.pending.set(true);
        self.error.set(None);
        spawn_local(async move {
            match put("/lesson", &lesson).await {
                Ok(()) => {
                    let _ = at_end.try_set(false);
                    let _ = self.chosen.try_set(None);
                }
                Err(message) => {
                    let _ = self.error.try_set(Some(message));
                }
            }
            let _ = self.pending.try_set(false);
        });
    }
}

async fn read(file: &web_sys::File) -> Result<Lesson, String> {
    let name = file.name();
    if file.size() > LESSON_LIMIT as f64 {
        return Err(format!("{name} is too large for a lesson."));
    }
    let text = JsFuture::from(file.text()).await;
    let text = text.ok().and_then(|text| text.as_string());
    let text = text.ok_or_else(|| format!("{name} could not be read."))?;
    let lesson = match name.rsplit_once('.') {
        Some((title, extension))
            if extension.eq_ignore_ascii_case("musicxml")
                || extension.eq_ignore_ascii_case("xml") =>
        {
            let title = title.trim().to_owned();
            Lesson {
                schema_version: 1,
                id: None,
                title: title.clone(),
                instructions: String::new(),
                exercises: vec![Exercise {
                    id: None,
                    title,
                    instructions: String::new(),
                    recording: true,
                    content: Some(Content::MusicXml {
                        xml: text,
                        description: String::new(),
                    }),
                    tempo: None,
                    meter: None,
                    repetitions: 1,
                    assessment: None,
                    skill_ids: vec![],
                    challenges: vec![],
                    check_in: None,
                    practice_ceiling_seconds: None,
                }],
            }
        }
        _ => serde_json::from_str(&text).map_err(|error| {
            let problem = if error.is_data() {
                "isn't a Pianissimo lesson"
            } else {
                "isn't valid JSON"
            };
            format!("{name} {problem}: {error}.")
        })?,
    };
    lesson
        .validate()
        .map_err(|error| format!("{name} can't be used. {error}"))?;
    Ok(lesson)
}

#[component]
pub fn LessonInput(file: LessonFile) -> impl IntoView {
    view! {
        <input type="file" hidden accept=".json,.xml,.musicxml,application/json,application/xml" aria-label="Lesson file"
            node_ref=file.input on:change=move |_| file.read() />
    }
}

#[component]
pub fn LoadButton(
    file: LessonFile,
    #[prop(default = "quiet-button")] class: &'static str,
) -> impl IntoView {
    view! {
        <button class=class disabled=move || !file.available()
            on:click=move |_| file.open()>"Load lesson"</button>
    }
}

#[component]
pub fn ChosenLesson(file: LessonFile, lesson: Lesson, at_end: RwSignal<bool>) -> impl IntoView {
    let running = move || {
        let live = file.live;
        live.practice.with(|(state, _)| state.session_running)
    };
    let recorded = lesson
        .exercises
        .iter()
        .filter(|exercise| exercise.recording);
    let unscored = recorded.filter(|exercise| exercise.assessment.is_none());
    let unscored = unscored.count();
    let exercises = lesson.exercises.into_iter().map(|exercise| {
        let tempo = exercise.tempo.map(|bpm| format!("{bpm} BPM"));
        let recorded = exercise.recording.then(|| "Recorded".to_string());
        let details: Vec<_> = tempo.into_iter().chain(recorded).collect();
        view! {
            <li class="played">
                <span>{lesson_text(&exercise.title).into_owned()}</span>
                <span>{details.join(" · ")}</span>
            </li>
        }
    });
    view! {
        <section class="exercise ending">
            <header>
                <div class="lesson-line"><span class="lesson-name">"New lesson"</span></div>
                <h1>{lesson_text(&lesson.title).into_owned()}</h1>
            </header>
            {(!lesson.instructions.is_empty()).then(|| view! { <p class="lesson-instructions">{lesson_text(&lesson.instructions).into_owned()}</p> })}
            <Show when=running>
                <p class="instructions">"Your current session is still open. Using this lesson ends it, and keeps its recordings."</p>
            </Show>
            <div class="practice-transport" role="group" aria-label="New lesson">
                <div class="practice-actions">
                    <button class="primary" disabled=move || !file.available()
                        on:click=move |_| file.load(at_end)>"Use this lesson"</button>
                    <button class="quiet-button" on:click=move |_| file.close()>"Cancel"</button>
                </div>
            </div>
            <ul class="lesson-summary" aria-label="Exercises in the new lesson">{exercises.collect_view()}</ul>
            {(unscored > 0).then(|| view! {
                <p class="lesson-instructions">{format!(
                    "{unscored} recorded {} no assessment targets, so the analysis can't compare what you play with the lesson.",
                    if unscored == 1 { "exercise has" } else { "exercises have" }
                )}</p>
            })}
        </section>
    }
}
