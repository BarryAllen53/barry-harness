use leptos::{ev, prelude::*};
use wasm_bindgen::JsValue;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    Root,
    Conversation(String),
    Projects,
    Settings,
}

pub fn parse(path: &str) -> Route {
    let path = path.trim_end_matches('/');
    if path.is_empty() || path == "/" {
        return Route::Root;
    }
    if let Some(id) = path.strip_prefix("/conversation/") {
        return if id.is_empty() || id.contains('/') {
            Route::Root
        } else {
            Route::Conversation(id.to_owned())
        };
    }
    match path {
        "/projects" => Route::Projects,
        "/settings" => Route::Settings,
        _ => Route::Root,
    }
}

pub fn path_of(route: &Route) -> String {
    match route {
        Route::Root => "/".to_owned(),
        Route::Conversation(id) => format!("/conversation/{id}"),
        Route::Projects => "/projects".to_owned(),
        Route::Settings => "/settings".to_owned(),
    }
}

pub fn current_path() -> String {
    web_sys::window()
        .map(|window| window.location().pathname().unwrap_or_default())
        .unwrap_or_default()
}

pub fn navigate(route: RwSignal<Route>, next: Route) {
    let path = path_of(&next);
    if let Some(window) = web_sys::window()
        && let Ok(history) = window.history()
        && current_path() != path
    {
        let _ = history.push_state_with_url(&JsValue::NULL, "", Some(&path));
    }
    route.set(next);
}

pub fn listen(route: RwSignal<Route>) {
    let handle = window_event_listener(ev::popstate, move |_| {
        route.set(parse(&current_path()));
    });
    on_cleanup(move || handle.remove());
}

#[cfg(test)]
mod tests {
    use super::{Route, parse, path_of};

    #[test]
    fn a_conversation_path_carries_its_id() {
        assert_eq!(
            parse("/conversation/s-1700-1"),
            Route::Conversation("s-1700-1".to_owned())
        );
        assert_eq!(parse("/conversation/"), Route::Root);
        assert_eq!(parse("/conversation/a/b"), Route::Root);
    }

    #[test]
    fn the_known_screens_parse() {
        assert_eq!(parse("/projects"), Route::Projects);
        assert_eq!(parse("/projects/"), Route::Projects);
        assert_eq!(parse("/settings"), Route::Settings);
        assert_eq!(parse("/"), Route::Root);
        assert_eq!(parse(""), Route::Root);
        assert_eq!(parse("/nope"), Route::Root);
    }

    #[test]
    fn every_route_round_trips() {
        for route in [
            Route::Root,
            Route::Conversation("s-1".to_owned()),
            Route::Projects,
            Route::Settings,
        ] {
            assert_eq!(parse(&path_of(&route)), route);
        }
    }
}
