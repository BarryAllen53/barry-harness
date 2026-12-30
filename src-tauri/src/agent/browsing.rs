use bh_types::{ToolOrigin, ToolSpec};

pub(super) const BUILTIN: [&str; 3] = ["browser_session", "browser_inspect", "browser_interact"];
const SERVERS: [&str; 5] = ["browse", "playwright", "puppeteer", "chrome", "devtools"];
const EXACT: [&str; 13] = [
    "site",
    "sites",
    "web",
    "www",
    "localhost",
    "login",
    "signin",
    "sayfa",
    "sayfayı",
    "sayfaya",
    "url",
    "ui",
    "arayüz",
];
const STEMS: [&str; 13] = [
    "browser", "website", "webpage", "homepage", "frontend", "tarayıc", "tarayic", "siteye",
    "siteyi", "sitede", "sitesi", "siteni", "arayüz",
];

pub(super) fn wanted(text: &str) -> bool {
    let text = text.to_lowercase();
    if ["http://", "https://", "www."]
        .iter()
        .any(|mark| text.contains(mark))
    {
        return true;
    }
    text.split(|c: char| !c.is_alphanumeric())
        .any(|word| EXACT.contains(&word) || STEMS.iter().any(|stem| word.starts_with(stem)))
}

pub(super) fn drives_a_browser(tool: &ToolSpec) -> bool {
    match &tool.origin {
        ToolOrigin::Mcp { server } => {
            let server = server.to_ascii_lowercase();
            SERVERS.iter().any(|name| server.contains(name))
        }
        ToolOrigin::Builtin => BUILTIN.contains(&tool.name.as_str()),
    }
}

pub(super) fn tools(catalog: &[ToolSpec]) -> Vec<String> {
    let mut found: Vec<&ToolSpec> = catalog
        .iter()
        .filter(|tool| drives_a_browser(tool))
        .collect();
    found.sort_by_key(|tool| {
        (
            matches!(tool.origin, ToolOrigin::Builtin),
            tool.input_schema.get().len() + tool.description.len(),
        )
    });
    found.into_iter().map(|tool| tool.name.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::wanted;

    #[test]
    fn requests_about_websites_ask_for_a_browser() {
        for text in [
            "Open https://example.com and sign up",
            "check the website on mobile",
            "Şu siteye girip fiyatlara bak",
            "Tarayıcıda dene",
            "TARAYICIYI aç",
            "log in at www.example.com",
            "does localhost show the new page",
        ] {
            assert!(wanted(text), "{text}");
        }
        for text in [
            "fix the parser",
            "rename this function",
            "testleri çalıştır",
            "write a composite index",
        ] {
            assert!(!wanted(text), "{text}");
        }
    }
}
