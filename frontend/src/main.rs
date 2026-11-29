mod app;
mod components;
mod ipc;
mod logic;
#[cfg(feature = "preview")]
mod preview;

fn main() {
    leptos::mount::mount_to_body(app::App);
}
