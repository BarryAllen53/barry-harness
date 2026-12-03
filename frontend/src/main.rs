mod app;
mod components;
mod ipc;
mod logic;
#[cfg(feature = "preview")]
mod preview;
mod router;

fn main() {
    #[cfg(feature = "preview")]
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&format!("BH-PANIC {info}").into());
    }));
    leptos::mount::mount_to_body(app::App);
}
