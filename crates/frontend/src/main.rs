#[cfg(any(target_arch = "wasm32", test))]
mod accidentals;

#[cfg(any(target_arch = "wasm32", test))]
mod rhythm;

#[cfg(target_arch = "wasm32")]
mod ui;

#[cfg(target_arch = "wasm32")]
fn main() {
    leptos::mount::mount_to_body(ui::App);
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {}
