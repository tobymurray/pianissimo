use leptos::{prelude::*, task::spawn_local};

use super::post;

/// Saves when the student leaves the field, so it needs no button of its own.
#[component]
pub fn CommentField<Build, Body>(
    label: &'static str,
    #[prop(into)] saved: Signal<Option<String>>,
    path: &'static str,
    request: Build,
) -> impl IntoView
where
    Build: Fn(String) -> Body + 'static,
    Body: serde::Serialize + 'static,
{
    // Unrelated updates must not overwrite text the student is still typing.
    let text = Memo::new(move |_| saved.get().unwrap_or_default());
    let status = RwSignal::new(None::<Result<(), String>>);
    view! {
        <div class="comment-field">
            <input type="text" aria-label=label placeholder=label maxlength="1000" autocomplete="off"
                prop:value=move || text.get()
                on:input=move |_| status.set(None)
                on:change=move |event| {
                    let body = request(event_target_value(&event));
                    spawn_local(async move {
                        let result = post(path, &body).await;
                        let _ = status.try_set(Some(result));
                    });
                } />
            <span role="status" class:failed=move || matches!(status.get(), Some(Err(_)))>
                {move || status.get().map(|result| result.map_or_else(|error| error, |()| "Saved".into()))}
            </span>
        </div>
    }
}
