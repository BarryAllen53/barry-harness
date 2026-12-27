use crate::{ToolContext, guard::ToolError, number_arg, relative};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;

struct Source {
    path: String,
    declarations: Vec<(String, usize, String)>,
    imports: BTreeSet<usize>,
    users: BTreeSet<usize>,
    entry: bool,
}

fn error(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolInvalidInput, message)
}

fn check(cancel: &tokio_util::sync::CancellationToken) -> Result<(), ToolError> {
    if cancel.is_cancelled() {
        return Err(ToolError::new(
            bh_types::ErrorCode::Cancelled,
            "mapping cancelled",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn scan(
    root: &std::path::Path,
    cancel: &tokio_util::sync::CancellationToken,
    prefix: Option<&std::path::Path>,
) -> Result<(Vec<Source>, usize), ToolError> {
    let definitions=regex::Regex::new(r"^\s*(?:(?:pub(?:\([^)]*\))?|export|default|async|public|private|protected|static|abstract|unsafe|final|override|inline|virtual|extern)\s+)*(?:fn|def|func|function|struct|enum|trait|class|interface|type|const|mod|namespace|void|int|string|bool|float|double)\s+([a-zA-Z_]\w*)").map_err(|e|error(e.to_string()))?;
    let startup=regex::Regex::new(r#"^\s*(?:(?:pub |async |static |public )*(?:fn|void|int|func)\s+(?:main|Main|WinMain)\s*\(|if\s+__name__\s*==\s*['"]__main__['"])"#).map_err(|e|error(e.to_string()))?;
    let mut sources = Vec::new();
    let mut bodies = Vec::new();
    let mut owners: HashMap<String, Option<usize>> = HashMap::new();
    let mut bytes = 0;
    let mut omitted = 0;
    let ignore = crate::ignore_file::Ignore::load(root);
    for item in walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || (prefix
                    .is_none_or(|path| path.starts_with(e.path()) || e.path().starts_with(path))
                    && !ignore.is_ignored(e.path(), e.file_type().is_dir())
                    && !(e.file_type().is_dir()
                        && crate::extras::SKIPPED
                            .contains(&e.file_name().to_string_lossy().as_ref())))
        })
    {
        check(cancel)?;
        let Ok(item) = item else {
            omitted += 1;
            continue;
        };
        let path = item.path();
        if !item.file_type().is_file()
            || !matches!(
                path.extension().and_then(|s| s.to_str()),
                Some(
                    "rs" | "js"
                        | "ts"
                        | "tsx"
                        | "jsx"
                        | "py"
                        | "go"
                        | "cpp"
                        | "cc"
                        | "c"
                        | "h"
                        | "hpp"
                        | "cs"
                        | "java"
                        | "nvgt"
                        | "bgt"
                        | "lua"
                        | "kt"
                        | "swift"
                )
            )
        {
            continue;
        }
        if sources.len() >= 4000 || bytes >= 32 * 1024 * 1024 {
            omitted += 1;
            break;
        }
        if !item.metadata().is_ok_and(|m| m.len() <= 1024 * 1024) {
            omitted += 1;
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            omitted += 1;
            continue;
        };
        bytes += text.len();
        let index = sources.len();
        let mut declarations = Vec::new();
        let mut entry = false;
        for (n, line) in text.lines().enumerate() {
            if line.len() > 4096 {
                continue;
            }
            entry |= startup.is_match(line);
            if let Some(found) = definitions.captures(line) {
                let symbol = found[1].to_owned();
                owners
                    .entry(symbol.clone())
                    .and_modify(|owner| {
                        if *owner != Some(index) {
                            *owner = None;
                        }
                    })
                    .or_insert(Some(index));
                declarations.push((symbol, n + 1, line.trim().chars().take(160).collect()));
                if declarations.len() == 1000 {
                    omitted += 1;
                    break;
                }
            }
        }
        sources.push(Source {
            path: relative(root, path),
            declarations,
            imports: BTreeSet::new(),
            users: BTreeSet::new(),
            entry,
        });
        bodies.push(text);
    }
    for (i, text) in bodies.into_iter().enumerate() {
        check(cancel)?;
        for word in text.split(|c: char| !c.is_alphanumeric() && c != '_') {
            if let Some(&Some(j)) = owners.get(word)
                && i != j
            {
                sources[i].imports.insert(j);
                sources[j].users.insert(i);
                if sources[i].imports.len() >= 512 {
                    omitted += 1;
                    break;
                }
            }
        }
    }
    Ok((sources, omitted))
}

pub fn run(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let view = args["view"].as_str().unwrap_or("overview");
    let limit =
        usize::try_from(number_arg(args, "limit")?.unwrap_or(20).clamp(1, 100)).unwrap_or(20);
    let (files, omitted) = scan(context.root, &context.cancel, None)?;
    let mut indices: Vec<usize> = (0..files.len()).collect();
    let mut ranks = vec![1.0f64; files.len()];
    for _ in 0..8 {
        let mut next = vec![0.15; files.len()];
        for (i, file) in files.iter().enumerate() {
            for &target in &file.imports {
                next[target] +=
                    0.85 * ranks[i] / f64::from(u32::try_from(file.imports.len()).unwrap_or(1));
            }
        }
        ranks = next;
    }
    indices.sort_by(|&a, &b| ranks[b].total_cmp(&ranks[a]));
    match view {
        "overview" => {}
        "entrypoints" => indices.retain(|&i| files[i].entry),
        "related" | "impact" | "dependencies" => {
            let path = relative(
                context.root,
                &crate::guard::resolve(context.root, &crate::string_arg(args, "path")?)?,
            );
            let origin = files
                .iter()
                .position(|f| f.path == path)
                .ok_or_else(|| error("source path was not indexed"))?;
            let mut selected = BTreeSet::new();
            if view == "impact" {
                let mut queue = VecDeque::from([origin]);
                selected.insert(origin);
                while let Some(node) = queue.pop_front() {
                    for &user in &files[node].users {
                        if selected.insert(user) {
                            queue.push_back(user);
                        }
                    }
                }
                selected.remove(&origin);
            } else {
                selected.extend(&files[origin].imports);
                if view == "related" {
                    selected.extend(&files[origin].users);
                }
            }
            indices.retain(|i| selected.contains(i));
        }
        _ => return Err(error("unknown map view")),
    }
    let mut output = format!(
        "Lexical map: {} files, {} matches. Partial scan: {}.\n",
        files.len(),
        indices.len(),
        omitted > 0
    );
    for &i in indices.iter().take(limit) {
        let file = &files[i];
        let links = file
            .imports
            .iter()
            .take(8)
            .map(|&j| files[j].path.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            output,
            "{} ({} dependents) -> {links}",
            file.path,
            file.users.len()
        );
        for (_, line, signature) in file.declarations.iter().take(6) {
            let _ = writeln!(output, "  {line}: {signature}");
        }
        if output.len() > 20_000 {
            output.push_str("[output limited]");
            break;
        }
    }
    Ok(output)
}

type VectorCache = std::collections::BTreeMap<[u8; 32], std::sync::Arc<[f32]>>;

fn normalize(raw: &Value) -> Result<std::sync::Arc<[f32]>, ToolError> {
    let values = raw
        .as_array()
        .filter(|v| (1..=4096).contains(&v.len()))
        .ok_or_else(|| error("invalid embedding dimension"))?;
    let mut vector = Vec::with_capacity(values.len());
    for value in values {
        let number = value
            .to_string()
            .parse::<f32>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| error("invalid embedding value"))?;
        vector.push(number);
    }
    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !norm.is_finite() || norm <= f32::EPSILON {
        return Err(error("invalid embedding magnitude"));
    }
    for x in &mut vector {
        *x /= norm;
    }
    Ok(vector.into())
}

async fn embed(
    client: &reqwest::Client,
    model: &str,
    inputs: &[String],
) -> Result<Vec<std::sync::Arc<[f32]>>, ToolError> {
    let body = serde_json::json!({"model":model,"input":inputs}).to_string();
    let mut response = client
        .post("http://127.0.0.1:11434/api/embed")
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| error(format!("local embedding request failed: {e}")))?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| error(e.to_string()))? {
        if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err(error("embedding response exceeded 4 MiB"));
        }
        bytes.extend_from_slice(&chunk);
    }
    let data: Value = serde_json::from_slice(&bytes).map_err(|e| error(e.to_string()))?;
    data["embeddings"]
        .as_array()
        .filter(|rows| rows.len() == inputs.len())
        .ok_or_else(|| error("unexpected embedding count"))?
        .iter()
        .map(normalize)
        .collect()
}

#[allow(clippy::too_many_lines)]
pub async fn semantic(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    static CACHE: std::sync::LazyLock<std::sync::Mutex<VectorCache>> =
        std::sync::LazyLock::new(Default::default);
    let model=std::env::var("BARRY_EMBED_MODEL").ok().filter(|m|!m.trim().is_empty()).ok_or_else(||error("Set BARRY_EMBED_MODEL to an installed local embedding model or use codebase_search."))?;
    let query = crate::string_arg(args, "query")?;
    if query.trim().is_empty() || query.len() > 2000 {
        return Err(error("provide a query of up to 2000 bytes"));
    }
    let limit =
        usize::try_from(number_arg(args, "limit")?.unwrap_or(10).clamp(1, 30)).unwrap_or(10);
    let prefix = crate::optional_string(args, "path")?
        .map(|s| crate::guard::resolve(context.root, &s))
        .transpose()?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(25))
        .build()
        .map_err(|e| error(e.to_string()))?;
    let vector = embed(&client, &model, std::slice::from_ref(&query))
        .await?
        .remove(0);
    let root = context.root.to_owned();
    let cancel = context.cancel.clone();
    let (files, partial) =
        tokio::task::spawn_blocking(move || scan(&root, &cancel, prefix.as_deref()))
            .await
            .map_err(|e| error(e.to_string()))??;
    let mut inputs = Vec::new();
    for file in files {
        for (_, line, signature) in file.declarations {
            inputs.push(format!("{}:{line}: {signature}", file.path));
            if inputs.len() > 4096 {
                return Err(error("more than 4096 declarations; narrow the path"));
            }
        }
    }
    let mut ranked = Vec::new();
    let terms: Vec<_> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .take(16)
        .collect();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
    for chunk in inputs.chunks(32) {
        check(&context.cancel)?;
        let keys: Vec<_> = chunk
            .iter()
            .map(|s| crate::content_digest(&format!("{model}\0{s}")))
            .collect();
        let mut vectors: Vec<_> = {
            let cache = CACHE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            keys.iter().map(|key| cache.get(key).cloned()).collect()
        };
        let missing: Vec<_> = chunk
            .iter()
            .zip(&vectors)
            .filter(|(_, v)| v.is_none())
            .map(|(s, _)| s.clone())
            .collect();
        if !missing.is_empty() {
            let fresh = tokio::select! {
                ()=context.cancel.cancelled()=>return Err(ToolError::new(bh_types::ErrorCode::Cancelled,"semantic search cancelled")),
                result=tokio::time::timeout_at(deadline,embed(&client,&model,&missing))=>result.map_err(|_|error("embedding deadline exceeded; narrow the path"))??
            };
            let mut cache = CACHE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for ((slot, key), row) in vectors
                .iter_mut()
                .zip(keys)
                .filter(|(slot, _)| slot.is_none())
                .zip(fresh)
            {
                if cache.len() >= 4096 {
                    cache.pop_first();
                }
                cache.insert(key, row.clone());
                *slot = Some(row);
            }
        }
        for (text, row) in chunk.iter().zip(vectors) {
            let row = row.filter(|v| v.len() == vector.len()).ok_or_else(|| {
                error("embedding dimensions changed; restart after switching models")
            })?;
            let lower = text.to_lowercase();
            let lexical = terms
                .iter()
                .filter(|term| lower.contains(term.as_str()))
                .fold(0.0, |bonus, _| bonus + 0.02);
            let score = row
                .iter()
                .zip(vector.iter())
                .map(|(a, b)| a * b)
                .sum::<f32>()
                + lexical;
            ranked.push((score, text));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut output = format!(
        "{} source declarations ranked. Partial scan: {}.\n",
        ranked.len(),
        partial > 0
    );
    for (score, text) in ranked.into_iter().take(limit) {
        let _ = writeln!(output, "{score:.4} {text}");
    }
    Ok(output)
}

pub(crate) fn analyze(
    name: &str,
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<String, ToolError> {
    use serde_json::json;
    let (sources, omitted) = scan(context.root, &context.cancel, None)?;
    let mut results = Vec::new();
    let mut budget = args["budget"].as_u64().unwrap_or(2400).clamp(256, 8000) * 4;
    let mut truncated = false;
    let mut add = |row: Value| {
        let cost = row.to_string().len() as u64 + 1;
        if cost > budget || results.len() >= 200 {
            truncated = true;
            false
        } else {
            budget -= cost;
            results.push(row);
            true
        }
    };
    let scope = match name {
        "dependency_graph" | "affected_tests" | "change_impact" => {
            walk_dependents(name, args, context, &sources, &mut add)?
        }
        "context_pack" | "find_similar_code" => rank_context(args, context, &sources, &mut add)?,
        "dead_code_scan" | "duplicate_code_scan" => {
            scan_repetition(name, context, &sources, &mut add)?
        }
        _ => return Err(error("Unknown analysis tool.")),
    };
    Ok(
        json!({"scope":scope,"omitted":omitted,"truncated":truncated,"results":results})
            .to_string(),
    )
}

fn is_test(source: &Source) -> bool {
    let path = source.path.to_lowercase();
    path.split(['/', '\\', '.', '_', '-'])
        .any(|s| matches!(s, "test" | "tests" | "spec" | "specs"))
        || source
            .declarations
            .iter()
            .any(|d| d.0.starts_with("test_") || d.0.starts_with("Test"))
}

fn walk_dependents(
    name: &str,
    args: &Value,
    context: &ToolContext<'_>,
    sources: &[Source],
    add: &mut impl FnMut(Value) -> bool,
) -> Result<&'static str, ToolError> {
    use serde_json::json;

    let requested = args["path"]
        .as_str()
        .map(|p| crate::guard::resolve(context.root, p).map(|path| relative(context.root, &path)))
        .transpose()?;
    let start = requested
        .as_ref()
        .map(|path| {
            sources
                .iter()
                .position(|s| &s.path == path)
                .ok_or_else(|| error("Source file not found in the project map."))
        })
        .transpose()?;
    if start.is_none() && name != "dependency_graph" {
        return Err(error("A source path is required."));
    }
    let mut queue = VecDeque::new();
    if let Some(i) = start {
        queue.push_back((i, 0));
    } else {
        queue.extend((0..sources.len()).map(|i| (i, 0)));
    }
    let mut seen = BTreeSet::new();
    while let Some((i, distance)) = queue.pop_front() {
        check(&context.cancel)?;
        if !seen.insert(i) {
            continue;
        }
        let source = &sources[i];
        if name != "dependency_graph" {
            queue.extend(source.users.iter().map(|j| (*j, distance + 1)));
        }
        let test = is_test(source);
        if name == "affected_tests" && !test {
            continue;
        }
        let paths = |set: &BTreeSet<usize>| {
            set.iter()
                .take(25)
                .map(|i| &sources[*i].path)
                .collect::<Vec<_>>()
        };
        if !add(
            json!({"path":source.path,"distance":distance,"test_candidate":test,"imports":paths(&source.imports),"dependents":paths(&source.users),"dependent_count":source.users.len()}),
        ) {
            break;
        }
    }
    Ok("Lexical dependency estimates. Dynamic references and test discovery may be incomplete.")
}

fn rank_context(
    args: &Value,
    context: &ToolContext<'_>,
    sources: &[Source],
    add: &mut impl FnMut(Value) -> bool,
) -> Result<&'static str, ToolError> {
    use serde_json::json;

    let query = crate::string_arg(args, "query")?.to_lowercase();
    let words = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.len() > 1)
        .take(32)
        .collect::<BTreeSet<_>>();
    if words.is_empty() {
        return Err(error("Provide a symbol or task description."));
    }
    let mut scores = Vec::new();
    for source in sources {
        check(&context.cancel)?;
        let signatures = source
            .declarations
            .iter()
            .map(|d| d.2.as_str())
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let path = source.path.to_lowercase();
        scores.push(
            words
                .iter()
                .map(|word| {
                    usize::from(path.contains(word)) * 3
                        + usize::from(signatures.contains(word)) * 2
                })
                .sum::<usize>(),
        );
    }
    let mut ranked = sources
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let neighbor = s
                .users
                .iter()
                .chain(&s.imports)
                .map(|j| scores[*j])
                .max()
                .unwrap_or(0);
            (
                std::cmp::Reverse(scores[i] * 5 + neighbor),
                std::cmp::Reverse(s.users.len()),
                i,
            )
        })
        .collect::<Vec<_>>();
    ranked.sort_unstable();
    for (std::cmp::Reverse(score), _, i) in ranked {
        if score == 0 {
            break;
        }
        let source = &sources[i];
        let mut signatures = source.declarations.iter().collect::<Vec<_>>();
        signatures.sort_by_cached_key(|d| {
            let text = d.2.to_lowercase();
            std::cmp::Reverse(words.iter().filter(|w| text.contains(**w)).count())
        });
        let signatures = signatures
            .into_iter()
            .take(6)
            .map(|d| json!([d.1, d.2]))
            .collect::<Vec<_>>();
        if !add(
            json!({"path":source.path,"rank":score,"test_candidate":is_test(source),"signatures":signatures}),
        ) {
            break;
        }
    }
    Ok("Task and neighbor ranked declarations. Budget uses four bytes per token.")
}

fn scan_repetition(
    name: &str,
    context: &ToolContext<'_>,
    sources: &[Source],
    add: &mut impl FnMut(Value) -> bool,
) -> Result<&'static str, ToolError> {
    use serde_json::json;

    let mut counts = HashMap::<String, usize>::new();
    let mut blocks = HashMap::<[u8; 32], (&str, usize)>::new();
    let mut remaining = 100_000;
    'files: for source in sources {
        check(&context.cancel)?;
        let path = crate::guard::resolve(context.root, &source.path)?;
        crate::ignore_file::refuse(context.root, &path)?;
        if !path.metadata().is_ok_and(|m| m.len() <= 1024 * 1024) {
            continue;
        }
        let Ok(body) = std::fs::read_to_string(path) else {
            continue;
        };
        if name == "dead_code_scan" {
            for word in body
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|word| !word.is_empty() && word.len() <= 256)
            {
                if counts.len() >= 250_000 {
                    return Err(error(
                        "Identifier budget exceeded. Narrow the project scope.",
                    ));
                }
                *counts.entry(word.to_owned()).or_default() += 1;
            }
        } else {
            let lines = body
                .lines()
                .enumerate()
                .filter(|(_, l)| !l.trim().is_empty())
                .collect::<Vec<_>>();
            let mut skip = 0;
            for chunk in lines.windows(6) {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                if remaining == 0 {
                    let _ = add(json!({"scan_limit_reached":true}));
                    break 'files;
                }
                remaining -= 1;
                let text = chunk
                    .iter()
                    .map(|(_, l)| l.trim())
                    .collect::<Vec<_>>()
                    .join("\n");
                if text.len() < 100 {
                    continue;
                }
                let digest = crate::content_digest(&text);
                let line = chunk[0].0 + 1;
                if let Some(&(other, first)) = blocks.get(&digest) {
                    if (other != source.path || line >= first + 6)
                        && !add(json!({"path":source.path,"line":line,"matches":[other,first]}))
                    {
                        break 'files;
                    }
                    skip = 5;
                } else {
                    blocks.insert(digest, (&source.path, line));
                }
            }
        }
    }
    if name == "dead_code_scan" {
        'sources: for source in sources {
            if source.entry || is_test(source) {
                continue;
            }
            for (symbol, line, signature) in &source.declarations {
                if counts.get(symbol) == Some(&1)
                    && !add(json!({"path":source.path,"line":line,"declaration":signature}))
                {
                    break 'sources;
                }
            }
        }
    }
    Ok(
        "Candidates only. Single-use names and matching six-line blocks are not proof of dead or redundant code.",
    )
}
#[cfg(test)]
mod tests {
    #[test]
    fn scoped_scan_visits_only_the_requested_subtree_and_honors_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let nested = root.join("src").join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let source = nested.join("selected.rs");
        std::fs::write(&source, "fn selected() {}").unwrap();
        std::fs::write(root.join("other.rs"), "fn other() {}").unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        for path in [&nested, &source] {
            let (files, omitted) = super::scan(root, &cancel, Some(path)).unwrap();
            assert_eq!(omitted, 0);
            assert_eq!(files.len(), 1);
            assert!(files[0].path.ends_with("selected.rs"));
        }
        cancel.cancel();
        assert!(super::scan(root, &cancel, None).is_err());
    }

    #[test]
    fn embedding_normalization_rejects_invalid_vectors() {
        use serde_json::json;
        let unit = super::normalize(&json!([3, 4])).unwrap();
        assert_eq!(&*unit, &[0.6, 0.8]);
        for invalid in [
            json!([]),
            json!([0, 0]),
            json!([true]),
            json!([null]),
            json!([1e100]),
        ] {
            assert!(super::normalize(&invalid).is_err());
        }
    }
}
