mod app;
mod components;
mod ipc;
mod logic;
#[cfg(feature = "preview")]
mod preview;
mod router;

fn main() {
    leptos::mount::mount_to_body(app::App);
}
