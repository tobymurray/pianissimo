use leptos::prelude::*;
use pianissimo_domain::{CaptureCommand, ExerciseCapture, Piano};

use crate::accidentals::lesson_text;

use super::{comment::CommentField, operation, Live};

#[derive(Clone, Copy)]
pub struct CaptureUi {
    live: Live,
    pending: RwSignal<bool>,
    error: RwSignal<Option<String>>,
}

impl CaptureUi {
    pub fn new(live: Live) -> Self {
        Self {
            live,
            pending: RwSignal::new(false),
            error: RwSignal::new(None),
        }
    }

    fn send(self, action: CaptureCommand) {
        operation("/recordings/capture", action, self.pending, self.error);
    }

    fn available(self) -> bool {
        self.live.connected.get() && !self.pending.get()
    }
}

#[component]
pub fn RecordButton(capture: CaptureUi) -> impl IntoView {
    let live = capture.live;
    let selected = Memo::new(move |_| live.selection.with(|s| s.exercise_recording()));
    let current = Memo::new(move |_| {
        live.recorder.with(|r| match &r.exercise_capture {
            Some(ExerciseCapture::Recording { exercise }) => Some(exercise.clone()),
            _ => None,
        })
    });
    let available = move || {
        capture.available()
            && live
                .recorder
                .with(|r| !r.recording && !matches!(r.piano, Piano::Disconnected | Piano::Offline))
    };
    view! {
        {move || {
            if let Some(exercise) = current.get() {
                let other_exercise = selected.with(|selected| selected.as_ref() != Some(&exercise));
                return view! {
                    <button class="stop-capture" disabled=move || !capture.available()
                        on:click=move |_| capture.send(CaptureCommand::Stop { exercise: exercise.clone() })>
                        "Stop recording"
                    </button>
                    {other_exercise.then(|| view! { <span class="capture-context">{move || current.get().map(|link| lesson_text(&link.exercise_title).into_owned())}</span> })}
                }.into_any();
            }
            if selected.get().is_some() {
                view! {
                    <button class="record-capture" disabled=move || !available()
                        on:click=move |_| {
                            if let Some(exercise) = selected.get_untracked() {
                                capture.send(CaptureCommand::Start { exercise });
                            }
                        }>
                        <span class="recording-dot" aria-hidden="true"></span>
                        "Record"
                    </button>
                }.into_any()
            } else {
                ().into_any()
            }
        }}
    }
}

#[component]
pub fn TakeReview(capture: CaptureUi) -> impl IntoView {
    let outcome = Memo::new(move |_| {
        capture
            .live
            .recorder
            .with(|state| state.exercise_capture.clone())
    });
    view! {
        {move || match outcome.get() {
            Some(ExerciseCapture::Saved { exercise, id, take_number, .. }) => {
                let keep_id = id.clone();
                let comment_id = id.clone();
                view! {
                    <div class="take-review" aria-label="Review exercise take" role="group">
                        <div class="take-description" role="status">
                            <strong>{format!("Take {take_number} saved")}</strong>
                            <span>{lesson_text(&exercise.exercise_title).into_owned()}</span>
                        </div>
                        <CommentField label="Comment on this take (optional)" saved=None
                            path="/recordings/capture"
                            request=move |comment| CaptureCommand::Comment { id: comment_id.clone(), comment } />
                        <div class="take-decisions">
                            <button disabled=move || !capture.available()
                                on:click=move |_| capture.send(CaptureCommand::Keep { id: keep_id.clone() })>
                                "Keep take"
                            </button>
                            <button class="discard-capture" disabled=move || !capture.available()
                                on:click=move |_| capture.send(CaptureCommand::Discard { id: id.clone() })>
                                "Discard take"
                            </button>
                        </div>
                    </div>
                }.into_any()
            }
            Some(ExerciseCapture::Empty { .. }) if capture.error.with(|error| error.is_none()) => {
                view! { <p class="capture-notice" role="status">"No notes recorded."</p> }.into_any()
            }
            Some(ExerciseCapture::Failed { message, .. }) if capture.error.with(|error| error.is_none()) => {
                view! { <p class="practice-feedback" role="status">{message}</p> }.into_any()
            }
            _ => ().into_any(),
        }}
        <div class="practice-feedback" role="status">{move || capture.error.get()}</div>
    }
}
