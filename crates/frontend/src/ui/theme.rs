use leptos::prelude::*;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = pianissimoTheme, js_name = get)]
    fn browser_theme() -> String;

    #[wasm_bindgen(js_namespace = pianissimoTheme, js_name = set)]
    fn set_browser_theme(theme: &str);
}

#[derive(Clone, Copy)]
pub struct Theme(RwSignal<bool>);

impl Theme {
    pub fn new() -> Self {
        Self(RwSignal::new(browser_theme() == "dark"))
    }

    pub fn is_dark(self) -> bool {
        self.0.get()
    }

    fn toggle(self) {
        let dark = !self.0.get_untracked();
        set_browser_theme(if dark { "dark" } else { "light" });
        self.0.set(dark);
    }
}

#[component]
pub fn ThemeToggle(theme: Theme) -> impl IntoView {
    view! {
        <button class="theme-toggle" type="button"
            aria-label=move || if theme.is_dark() { "Switch to light theme" } else { "Switch to dark theme" }
            on:click=move |_| theme.toggle()>
            {move || if theme.is_dark() { "Light" } else { "Dark" }}
        </button>
    }
}
