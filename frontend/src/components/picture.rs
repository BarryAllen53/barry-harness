use std::{cell::RefCell, collections::HashMap};

use bh_types::ImageBlock;
use leptos::{prelude::*, task::spawn_local};

use crate::{
    ipc,
    logic::pictures::{Picture, data_url},
};

const SETTLE: std::time::Duration = std::time::Duration::from_millis(400);
const REMEMBERED: usize = 400;

type Drawn = Result<String, String>;

thread_local! {
    static FIGURES: RefCell<HashMap<(Figure, String), Drawn>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Copy, Debug)]
pub struct PictureSession(pub RwSignal<Option<String>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Figure {
    Diagram,
    Formula,
    FormulaBlock,
}

impl Figure {
    const fn kind(self) -> &'static str {
        match self {
            Self::Diagram => "diagram",
            Self::Formula => "formula",
            Self::FormulaBlock => "formula_block",
        }
    }
}

fn address(image: &ImageBlock) -> Result<String, String> {
    data_url(image).ok_or_else(|| "This picture cannot be shown.".to_owned())
}

pub fn picture_view(picture: &Picture, name: &str) -> AnyView {
    let source = RwSignal::new(match picture {
        Picture::Data(image) => Some(address(image)),
        Picture::File(_) => None,
    });
    if let Picture::File(path) = picture {
        let path = path.clone();
        let session = use_context::<PictureSession>()
            .and_then(|session| session.0.get_untracked())
            .unwrap_or_default();
        spawn_local(async move {
            let loaded = ipc::message_picture(&session, &path)
                .await
                .map_err(|error| error.message)
                .and_then(|image| address(&image));
            source.try_set(Some(loaded));
        });
    }
    let large = RwSignal::new(false);
    let name = name.to_owned();
    view! {
        <div class="picture">
            {move || source.get().map(|source| match source {
                Ok(address) => {
                    let label = name.clone();
                    let alt = name.clone();
                    view! {
                        <button type="button" class="picture-button" class:large=move || large.get()
                            aria-expanded=move || large.get().to_string()
                            aria-label=move || if large.get() { format!("Make {label} smaller") } else { format!("Make {label} larger") }
                            on:click=move |_| large.update(|large| *large = !*large)>
                            <img src=address alt=alt />
                        </button>
                    }.into_any()
                }
                Err(message) => view! { <p class="picture-missing">{format!("{name}: {message}")}</p> }.into_any(),
            })}
        </div>
    }
    .into_any()
}

fn remembered(figure: Figure, source: &str) -> Option<Drawn> {
    FIGURES.with_borrow(|figures| figures.get(&(figure, source.to_owned())).cloned())
}

fn draw(figure: Figure, source: String, drawn: RwSignal<Option<Drawn>>) {
    spawn_local(async move {
        let result = ipc::message_figure(figure.kind(), &source)
            .await
            .map_err(|error| error.message);
        FIGURES.with_borrow_mut(|figures| {
            if figures.len() >= REMEMBERED {
                figures.clear();
            }
            figures.insert((figure, source), result.clone());
        });
        drawn.try_set(Some(result));
    });
}

fn figure(figure: Figure, source: &str) -> RwSignal<Option<Drawn>> {
    let drawn = RwSignal::new(remembered(figure, source));
    if drawn.get_untracked().is_none() {
        let source = source.to_owned();
        if figure == Figure::Diagram {
            set_timeout(
                move || {
                    if drawn.try_get_untracked().is_some() {
                        draw(figure, source, drawn);
                    }
                },
                SETTLE,
            );
        } else {
            draw(figure, source, drawn);
        }
    }
    drawn
}

pub fn formula_view(source: &str, block: bool) -> AnyView {
    let kind = if block {
        Figure::FormulaBlock
    } else {
        Figure::Formula
    };
    let drawn = figure(kind, source);
    let source = source.to_owned();
    let class = if block {
        "formula formula-block"
    } else {
        "formula"
    };
    view! {
        <span class=class>
            {move || match drawn.get() {
                Some(Ok(math)) => view! { <span inner_html=math></span> }.into_any(),
                _ => view! { <code>{source.clone()}</code> }.into_any(),
            }}
        </span>
    }
    .into_any()
}

pub fn diagram_view(source: &str, code: impl Fn() -> AnyView + Send + 'static) -> AnyView {
    let drawn = figure(Figure::Diagram, source);
    let as_code = RwSignal::new(false);
    let has_image = Memo::new(move |_| matches!(drawn.get(), Some(Ok(_))));
    view! {
        <div class="diagram">
            <Show when=move || has_image.get()>
                <div class="markdown-toolbar">
                    <span class="markdown-language">"Diagram"</span>
                    <button type="button" aria-pressed=move || as_code.get().to_string()
                        on:click=move |_| as_code.update(|shown| *shown = !*shown)>"Show source"</button>
                </div>
                <Show when=move || !as_code.get()>
                    {move || drawn.get().and_then(Result::ok).map(|svg| {
                        let encoded = js_sys::encode_uri_component(&svg);
                        view! {
                            <div class="diagram-canvas" tabindex="0">
                                <img alt="Diagram. Use Show source to read it as text."
                                    src=format!("data:image/svg+xml,{encoded}") />
                            </div>
                        }
                    })}
                </Show>
            </Show>
            {move || drawn.get().and_then(Result::err).map(|message| view! {
                <p class="picture-missing">{format!("The diagram could not be drawn: {message}")}</p>
            })}
            {move || (!has_image.get() || as_code.get()).then(&code)}
        </div>
    }
    .into_any()
}
