use leptos::{ev, prelude::*};
use wasm_bindgen::JsValue;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    Root,
    Conversation(String),
    Projects,
    Skills,
    Plugins,
    Mcps,
    Settings,
}

impl Route {
    pub fn shows_chat(&self) -> bool {
        matches!(self, Self::Root | Self::Conversation(_))
    }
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
        "/skills" => Route::Skills,
        "/plugins" => Route::Plugins,
        "/mcps" => Route::Mcps,
        "/settings" => Route::Settings,
        _ => Route::Root,
    }
}

pub fn path_of(route: &Route) -> String {
    match route {
        Route::Root => "/".to_owned(),
        Route::Conversation(id) => format!("/conversation/{id}"),
        Route::Projects => "/projects".to_owned(),
        Route::Skills => "/skills".to_owned(),
        Route::Plugins => "/plugins".to_owned(),
        Route::Mcps => "/mcps".to_owned(),
        Route::Settings => "/settings".to_owned(),
    }
}

pub fn current_path() -> String {
    web_sys::window()
        .and_then(|window| window.location().pathname().ok())
        .unwrap_or_default()
}

pub fn chat_route(open: Option<String>) -> Route {
    open.map_or(Route::Root, Route::Conversation)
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

pub fn redirect(route: RwSignal<Route>, next: Route) {
    let path = path_of(&next);
    if let Some(window) = web_sys::window()
        && let Ok(history) = window.history()
        && current_path() != path
    {
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&path));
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
    use super::{Route, chat_route, parse, path_of};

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
        assert_eq!(parse("/skills"), Route::Skills);
        assert_eq!(parse("/plugins"), Route::Plugins);
        assert_eq!(parse("/mcps"), Route::Mcps);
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
            Route::Skills,
            Route::Plugins,
            Route::Mcps,
            Route::Settings,
        ] {
            assert_eq!(parse(&path_of(&route)), route);
        }
    }

    #[test]
    fn only_the_root_and_a_conversation_show_the_chat() {
        assert!(Route::Root.shows_chat());
        assert!(Route::Conversation("s-1".to_owned()).shows_chat());
        for route in [
            Route::Projects,
            Route::Skills,
            Route::Plugins,
            Route::Mcps,
            Route::Settings,
        ] {
            assert!(!route.shows_chat());
        }
    }

    #[test]
    fn leaving_a_screen_returns_to_the_open_session() {
        assert_eq!(
            chat_route(Some("s-2".to_owned())),
            Route::Conversation("s-2".to_owned())
        );
        assert_eq!(chat_route(None), Route::Root);
    }
}
