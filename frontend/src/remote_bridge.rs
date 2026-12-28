use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

const BOOT_SCRIPT: &str = include_str!("remote_boot.js");

pub async fn prepare() {
    let Some(window) = web_sys::window() else {
        return;
    };
    if js_sys::eval(BOOT_SCRIPT).is_err() {
        return;
    }
    let Ok(boot) = js_sys::Reflect::get(&window, &JsValue::from_str("__bhRemoteBoot")) else {
        return;
    };
    let Ok(boot) = boot.dyn_into::<js_sys::Function>() else {
        return;
    };
    if let Ok(promise) = boot.call0(&JsValue::UNDEFINED)
        && let Ok(promise) = promise.dyn_into::<js_sys::Promise>()
    {
        let _ = JsFuture::from(promise).await;
    }
}
