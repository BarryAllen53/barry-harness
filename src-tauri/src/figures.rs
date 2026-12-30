use bh_types::{ImageBlock, ipc::ErrorEnvelope};
use mermaid_rs_renderer::{LayoutConfig, RenderOptions, Theme, render_strict};
use pulldown_latex::{
    Parser, Storage,
    config::{DisplayMode, RenderConfig},
    push_mathml,
};
use tauri::State;

use crate::{commands::AppState, errors};

const MAX_DIAGRAM: usize = 40_000;
const MAX_FORMULA: usize = 8_000;
const MAX_PICTURE: u64 = 20 * 1024 * 1024;
const DRAW_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

fn refused(message: impl AsRef<str>) -> ErrorEnvelope {
    errors::invalid_request(message.as_ref(), "figure")
}

fn formula(source: &str, block: bool) -> Result<String, String> {
    if source.len() > MAX_FORMULA {
        return Err("The formula is too long.".to_owned());
    }
    let storage = Storage::new();
    if let Some(error) = Parser::new(source, &storage).find_map(Result::err) {
        return Err(error.to_string());
    }
    let note = source
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut text = String::new();
    let config = RenderConfig {
        display_mode: if block {
            DisplayMode::Block
        } else {
            DisplayMode::Inline
        },
        annotation: Some(&note),
        ..RenderConfig::default()
    };
    push_mathml(&mut text, Parser::new(source, &storage), config)
        .map_err(|error| error.to_string())?;
    if only_math(&text) {
        Ok(text)
    } else {
        Err("The formula uses something that cannot be shown.".to_owned())
    }
}

fn only_math(text: &str) -> bool {
    text.split('<').skip(1).all(|piece| {
        let name = piece.trim_start_matches('/');
        let end = name
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .unwrap_or(name.len());
        let (name, rest) = name.split_at(end);
        let attributes = rest.split('>').next().unwrap_or_default();
        (name.starts_with('m') || matches!(name, "semantics" | "annotation" | "none"))
            && !attributes.contains("href")
            && !attributes.contains(" on")
    })
}

fn diagram(source: &str) -> Result<String, String> {
    if source.len() > MAX_DIAGRAM {
        return Err("The diagram is too long.".to_owned());
    }
    let theme = Theme {
        font_family: "Segoe UI, Arial, sans-serif".to_owned(),
        ..Theme::mermaid_default()
    };
    render_strict(
        source,
        RenderOptions {
            theme,
            layout: LayoutConfig::default(),
        },
    )
    .map_err(|error| error.to_string())
}

async fn draw(kind: &str, source: String) -> Result<String, String> {
    let kind = kind.to_owned();
    let work = tokio::task::spawn_blocking(move || {
        std::panic::catch_unwind(|| match kind.as_str() {
            "diagram" => diagram(&source),
            "formula" => formula(&source, false),
            "formula_block" => formula(&source, true),
            _ => Err("This kind of figure is unknown.".to_owned()),
        })
        .unwrap_or_else(|_| Err("This figure is not supported.".to_owned()))
    });
    match tokio::time::timeout(DRAW_LIMIT, work).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("This figure is not supported.".to_owned()),
        Err(_) => Err("Drawing took too long.".to_owned()),
    }
}

#[tauri::command]
pub async fn message_figure(kind: String, source: String) -> Result<String, ErrorEnvelope> {
    draw(&kind, source).await.map_err(refused)
}

fn picture(
    root: Option<&std::path::Path>,
    path: &str,
    anywhere: bool,
) -> Result<ImageBlock, String> {
    let inside = root.map(|root| bh_tools::resolve_project_path(root, path));
    let found = match inside {
        Some(Ok(found)) => found,
        Some(Err(error)) if !anywhere => return Err(error.message),
        None if !anywhere => return Err("Choose a project first.".to_owned()),
        _ => bh_tools::external_path(path).map_err(|error| error.message)?,
    };
    let data = std::fs::metadata(&found).map_err(|error| error.to_string())?;
    if !data.is_file() || data.len() > MAX_PICTURE {
        return Err("The picture is missing or larger than 20 MB.".to_owned());
    }
    let bytes = std::fs::read(&found).map_err(|error| error.to_string())?;
    let (media_type, data) = bh_tools::image_fit::normalize(&bytes)?;
    Ok(ImageBlock { media_type, data })
}

pub async fn load_picture(
    state: &AppState,
    session: &str,
    path: String,
    anywhere: bool,
) -> Result<ImageBlock, ErrorEnvelope> {
    let root = crate::commands::project_context(state, session).root();
    tokio::task::spawn_blocking(move || picture(root.as_deref(), &path, anywhere))
        .await
        .map_err(|_| refused("The picture cannot be read."))?
        .map_err(refused)
}

#[tauri::command]
pub async fn message_picture(
    state: State<'_, AppState>,
    session: String,
    path: String,
) -> Result<ImageBlock, ErrorEnvelope> {
    load_picture(state.inner(), &session, path, true).await
}

#[cfg(test)]
mod tests {
    use super::{diagram, draw, formula, only_math, picture};

    #[test]
    fn formulas_become_math_and_keep_text_inert() {
        let text = formula(r"\frac{a}{b} + \sqrt{x^2} \leq \sum_{i=1}^n i", true).unwrap();
        assert!(
            text.contains("<mfrac>") && text.contains("<msqrt>"),
            "{text}"
        );
        let hostile = formula(r"\text{<img src=x onerror=alert(1)>}", false).unwrap();
        assert!(!hostile.contains("<img"), "{hostile}");
        assert!(formula(r"\frac{a", false).is_err());
        assert!(formula(r"\notacommand{a}", false).is_err());
        assert!(only_math("<math><mi>x</mi></math>"));
        assert!(!only_math("<math><script>x</script></math>"));
        assert!(!only_math("<math onclick='x'></math>"));
    }

    #[test]
    fn common_diagrams_are_drawn() {
        for source in [
            "flowchart LR\n  A[Start] --> B{Ready?}\n  B -->|yes| C[Go]\n  B -->|no| A",
            "sequenceDiagram\n  Alice->>Bob: Hello\n  Bob-->>Alice: Hi",
            "classDiagram\n  Animal <|-- Duck\n  Animal : +int age",
            "stateDiagram-v2\n  [*] --> Idle\n  Idle --> [*]",
            "erDiagram\n  CUSTOMER ||--o{ ORDER : places",
            "gantt\n  title Plan\n  dateFormat YYYY-MM-DD\n  section A\n  Task :a1, 2026-01-01, 30d",
            "pie title Pets\n  \"Dogs\" : 386\n  \"Cats\" : 85",
            "mindmap\n  root((Barry))\n    Tools\n    Chat",
        ] {
            let svg = diagram(source).unwrap();
            assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"), "{svg}");
        }
        assert!(diagram("this is not a diagram").is_err());
    }

    #[tokio::test]
    async fn odd_input_is_refused_without_stopping_the_app() {
        for source in ["", "flowchart", "graph TD\n A-->", "\\", "{", "\u{0}", "$$"] {
            for kind in ["diagram", "formula", "formula_block"] {
                draw(kind, source.to_owned()).await.ok();
            }
        }
        assert!(draw("other", "x".to_owned()).await.is_err());
    }

    #[test]
    fn a_picture_outside_the_project_needs_the_desktop() {
        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let bytes = include_bytes!("../icons/32x32.png");
        std::fs::write(project.path().join("in.png"), bytes).unwrap();
        let outside = other.path().join("out.png");
        std::fs::write(&outside, bytes).unwrap();
        std::fs::write(project.path().join("fake.png"), "text").unwrap();
        let root = Some(project.path());
        assert_eq!(
            picture(root, "in.png", false).unwrap().media_type,
            "image/png"
        );
        let outside = outside.to_string_lossy();
        assert!(picture(root, &outside, false).is_err());
        assert!(picture(root, &outside, true).is_ok());
        assert!(picture(None, "in.png", false).is_err());
        assert!(picture(root, "fake.png", true).is_err());
        assert!(picture(root, r"\\server\share\a.png", true).is_err());
    }
}
