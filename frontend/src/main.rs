macro_rules! report_warn {
    ($($arg:tt)*) => {{
        let message = format!($($arg)*);
        leptos::logging::warn!("{message}");
        $crate::ipc::forward_log("warn", &message);
    }};
}

macro_rules! report_error {
    ($($arg:tt)*) => {{
        let message = format!($($arg)*);
        leptos::logging::error!("{message}");
        $crate::ipc::forward_log("error", &message);
    }};
}

mod app;
mod components;
mod ipc;
mod logic;
#[cfg(feature = "preview")]
mod preview;
mod remote_bridge;
mod router;

fn watch_window_errors() {
    use wasm_bindgen::{JsCast, closure::Closure};
    let Some(window) = web_sys::window() else {
        return;
    };
    let on_error = Closure::<dyn FnMut(web_sys::ErrorEvent)>::new(|event: web_sys::ErrorEvent| {
        ipc::forward_log(
            "error",
            &format!(
                "a script error in the window: {} ({}:{})",
                event.message(),
                event.filename(),
                event.lineno()
            ),
        );
    });
    let _ = window.add_event_listener_with_callback("error", on_error.as_ref().unchecked_ref());
    on_error.forget();
    let on_rejection = Closure::<dyn FnMut(web_sys::PromiseRejectionEvent)>::new(
        |event: web_sys::PromiseRejectionEvent| {
            ipc::forward_log(
                "error",
                &format!(
                    "a request in the window failed without being handled: {:?}",
                    event.reason()
                ),
            );
        },
    );
    let _ = window.add_event_listener_with_callback(
        "unhandledrejection",
        on_rejection.as_ref().unchecked_ref(),
    );
    on_rejection.forget();
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&format!("BH-PANIC {info}").into());
        ipc::forward_log(
            "error",
            &format!("a part of the window crashed (a panic in the interface): {info}"),
        );
    }));
    watch_window_errors();
    wasm_bindgen_futures::spawn_local(async {
        remote_bridge::prepare().await;
        leptos::mount::mount_to_body(app::App);
    });
}
