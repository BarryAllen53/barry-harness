use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
};

use serde_json::{Value, json};

use super::{
    Entry, Outcome, Run, ToolContext, clip, existing, failed, invalid, limit, net, read_text,
    report, tool,
};
use crate::{guard::ToolError, optional_string, string_arg};

pub(super) const TOOLS: &[Entry] = &[
    tool!(Ask "package_info" "lookup", "Read the newest version, licence, description, links and last release of packages from npm, crates.io or PyPI, so versions are not guessed.", "registry* npm|crates|pypi Registry; names* l Package names, at most 10", Run::Web),
    tool!(Ask "package_info" "versions", "List released versions of a package, newest first.", "registry* npm|crates|pypi Registry; name* s Package; limit i Most rows, default 30", Run::Web),
    tool!(Ask "package_info" "vulnerabilities", "Ask the OSV database for known holes in one package version.", "registry* npm|crates|pypi Registry; name* s Package; version* s Exact version", Run::Web),
    tool!(Ask "package_info" "audit", "Check every public package of a lock file against the OSV database. Sends package names and versions, nothing else.", "path s Lock file, default the first one in the project root", Run::Web),
    tool!(Read "package_info" "locked", "List the exact versions in Cargo.lock, package-lock.json, poetry.lock, uv.lock or requirements.txt.", "path s Lock file, default the first one in the project root; contains s Only names with this text; limit i Most rows, default 200", Run::Local(locked)),
    tool!(Read "package_info" "duplicates", "Find packages locked in more than one version, which make builds larger.", "path s Lock file, default the first one in the project root; limit i Most rows, default 100", Run::Local(duplicates)),
    tool!(Read "package_info" "why", "Show which packages pull in a package.", "path s Lock file, default the first one in the project root; name* s Package", Run::Local(why)),
];

struct Package {
    name: String,
    version: String,
    public: bool,
    needs: Vec<String>,
}

fn lock_file(context: &ToolContext<'_>, args: &Value) -> Result<PathBuf, ToolError> {
    if optional_string(args, "path")?.is_some() {
        return existing(context, args, "path");
    }
    [
        "Cargo.lock",
        "package-lock.json",
        "uv.lock",
        "poetry.lock",
        "requirements.txt",
    ]
    .iter()
    .find_map(|name| existing(context, &json!({"path": name}), "path").ok())
    .ok_or_else(|| invalid("no supported lock file in the project root; give its path"))
}

fn packages(path: &std::path::Path) -> Result<(&'static str, Vec<Package>), ToolError> {
    let text = read_text(path)?;
    let file = path.file_name().unwrap_or_default().to_string_lossy();
    if file.ends_with(".json") {
        let value: Value =
            serde_json::from_str(&text).map_err(|error| invalid(error.to_string()))?;
        let entries = value["packages"]
            .as_object()
            .ok_or_else(|| invalid("only package-lock.json version 2 and 3 are supported"))?;
        return Ok((
            "npm",
            entries
                .iter()
                .filter_map(|(place, entry)| {
                    let (_, name) = place.rsplit_once("node_modules/")?;
                    let needs = ["dependencies", "optionalDependencies"]
                        .iter()
                        .filter_map(|key| entry[*key].as_object())
                        .flat_map(serde_json::Map::keys)
                        .cloned()
                        .collect();
                    Some(Package {
                        name: name.to_owned(),
                        version: entry["version"].as_str()?.to_owned(),
                        public: entry["resolved"]
                            .as_str()
                            .is_some_and(|from| from.starts_with("https://registry.npmjs.org/")),
                        needs,
                    })
                })
                .collect(),
        ));
    }
    if file.ends_with(".txt") {
        return Ok((
            "PyPI",
            text.lines()
                .filter_map(|line| {
                    let line = line.split(['#', ';', '\\']).next()?.trim();
                    let (name, version) = line.split_once("==")?;
                    Some(Package {
                        name: name.split('[').next()?.trim().to_owned(),
                        version: version.split_whitespace().next()?.to_owned(),
                        public: true,
                        needs: Vec::new(),
                    })
                })
                .collect(),
        ));
    }
    let table: toml::Table = toml::from_str(&text).map_err(|error| invalid(error.to_string()))?;
    let cargo = file == "Cargo.lock";
    let entries = table
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| invalid("the file lists no packages"))?;
    Ok((
        if cargo { "crates.io" } else { "PyPI" },
        entries
            .iter()
            .filter_map(|entry| {
                let needs = match entry.get("dependencies") {
                    Some(toml::Value::Array(items)) => items
                        .iter()
                        .filter_map(|item| item.as_str().or_else(|| item.get("name")?.as_str()))
                        .map(|item| item.split(' ').next().unwrap_or(item).to_owned())
                        .collect(),
                    Some(toml::Value::Table(items)) => items.keys().cloned().collect(),
                    _ => Vec::new(),
                };
                let source = entry.get("source");
                let public = if cargo {
                    source.and_then(toml::Value::as_str).is_some_and(|from| {
                        from.contains("github.com/rust-lang/crates.io-index")
                            || from.contains("index.crates.io")
                    })
                } else {
                    source.is_none_or(|from| {
                        from.get("registry")
                            .and_then(toml::Value::as_str)
                            .is_some_and(|from| from.starts_with("https://pypi.org/"))
                    })
                };
                Some(Package {
                    name: entry.get("name")?.as_str()?.to_owned(),
                    version: entry.get("version")?.as_str()?.to_owned(),
                    public,
                    needs,
                })
            })
            .collect(),
    ))
}

fn locked(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let (_, found) = packages(&lock_file(context, args)?)?;
    let needle = optional_string(args, "contains")?.unwrap_or_default();
    let rows: BTreeSet<String> = found
        .into_iter()
        .filter(|package| package.name.contains(&needle))
        .map(|package| format!("{} {}", package.name, package.version))
        .collect();
    Ok(report(
        "locked packages",
        &rows.into_iter().collect::<Vec<_>>(),
        limit(args, 200)?,
    ))
}

fn duplicates(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let (_, found) = packages(&lock_file(context, args)?)?;
    let mut versions: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for package in found {
        versions
            .entry(package.name)
            .or_default()
            .insert(package.version);
    }
    let rows: Vec<String> = versions
        .into_iter()
        .filter(|(_, found)| found.len() > 1)
        .map(|(name, found)| {
            format!(
                "{name}: {}",
                found.into_iter().collect::<Vec<_>>().join(", ")
            )
        })
        .collect();
    Ok(report(
        "packages in several versions",
        &rows,
        limit(args, 100)?,
    ))
}

fn why(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let (_, found) = packages(&lock_file(context, args)?)?;
    let wanted = string_arg(args, "name")?;
    let versions: Vec<&str> = found
        .iter()
        .filter(|package| package.name == wanted)
        .map(|package| package.version.as_str())
        .collect();
    if versions.is_empty() {
        return Err(invalid(format!("{wanted} is not in the lock file")));
    }
    let mut parents: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for package in &found {
        for need in &package.needs {
            parents.entry(need).or_default().insert(&package.name);
        }
    }
    let mut chains: BTreeMap<&str, String> = BTreeMap::from([(wanted.as_str(), wanted.clone())]);
    let mut open = VecDeque::from([wanted.as_str()]);
    let mut rows = Vec::new();
    while let Some(name) = open.pop_front() {
        let chain = chains[name].clone();
        let users = parents.get(name).filter(|users| !users.is_empty());
        if users.is_none() && name != wanted {
            rows.push(chain.clone());
        }
        for user in users.into_iter().flatten() {
            if !chains.contains_key(user) {
                chains.insert(user, format!("{user} -> {chain}"));
                open.push_back(user);
            }
        }
    }
    let direct: Vec<&str> = parents
        .get(wanted.as_str())
        .into_iter()
        .flatten()
        .copied()
        .collect();
    let text = if direct.is_empty() {
        "No other package needs it; the project asks for it directly.".to_owned()
    } else {
        format!("Needed by {}", direct.join(", "))
    };
    rows.sort_by_key(String::len);
    Ok(format!(
        "{wanted} {}\n{text}\n{}",
        versions.join(", "),
        report("paths from the top", &rows, 20)
    ))
}

fn valid(name: &str) -> Result<&str, ToolError> {
    let fine = !name.is_empty()
        && name.len() <= 214
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@' | '/'));
    if fine {
        Ok(name)
    } else {
        Err(invalid(format!("{name} is not a package name")))
    }
}

async fn registry(args: &Value, name: &str) -> Result<Value, ToolError> {
    let name = valid(name)?;
    let url = match string_arg(args, "registry")?.as_str() {
        "npm" => format!("https://registry.npmjs.org/{}", name.replace('/', "%2f")),
        "crates" => format!("https://crates.io/api/v1/crates/{name}"),
        "pypi" => format!("https://pypi.org/pypi/{name}/json"),
        other => return Err(invalid(format!("unknown registry {other}"))),
    };
    net::json(&url, None).await
}

fn described(kind: &str, name: &str, value: &Value) -> String {
    let text = |found: &Value| found.as_str().map_or_default(clip);
    match kind {
        "npm" => {
            let version = value["dist-tags"]["latest"].as_str().unwrap_or_default();
            let entry = &value["versions"][version];
            let warning = entry["deprecated"]
                .as_str()
                .map_or_default(|why| format!("\n  DEPRECATED: {}", clip(why)));
            format!(
                "{name} {version}, released {}, licence {}\n  {}\n  {}{warning}",
                text(&value["time"][version]),
                text(&entry["license"]),
                text(&entry["description"]),
                text(&entry["homepage"])
            )
        }
        "crates" => {
            let version = value["crate"]["max_stable_version"]
                .as_str()
                .or(value["crate"]["max_version"].as_str())
                .unwrap_or_default();
            let entry = value["versions"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|entry| entry["num"] == version)
                .cloned()
                .unwrap_or_default();
            format!(
                "{name} {version}, released {}, licence {}, needs Rust {}\n  {}\n  {}",
                text(&entry["created_at"]),
                text(&entry["license"]),
                entry["rust_version"].as_str().unwrap_or("not stated"),
                text(&value["crate"]["description"]),
                text(&value["crate"]["repository"])
            )
        }
        _ => {
            let info = &value["info"];
            let licence = info["license_expression"]
                .as_str()
                .or(info["license"].as_str())
                .map_or_default(clip);
            format!(
                "{name} {}, released {}, licence {licence}, needs Python {}\n  {}\n  {}",
                text(&info["version"]),
                text(&value["urls"][0]["upload_time"]),
                info["requires_python"].as_str().unwrap_or("not stated"),
                text(&info["summary"]),
                text(&info["package_url"])
            )
        }
    }
}

async fn versions(args: &Value) -> Outcome {
    let name = string_arg(args, "name")?;
    let value = registry(args, &name).await?;
    let mut found: Vec<(String, String)> = match string_arg(args, "registry")?.as_str() {
        "npm" => value["time"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(version, _)| !matches!(version.as_str(), "created" | "modified"))
            .map(|(version, date)| {
                (
                    date.as_str().unwrap_or_default().to_owned(),
                    version.clone(),
                )
            })
            .collect(),
        "crates" => value["versions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| {
                let taken = if entry["yanked"] == true {
                    " (withdrawn)"
                } else {
                    ""
                };
                (
                    entry["created_at"].as_str().unwrap_or_default().to_owned(),
                    format!("{}{taken}", entry["num"].as_str().unwrap_or_default()),
                )
            })
            .collect(),
        _ => value["releases"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(version, files)| {
                Some((
                    files[0]["upload_time"].as_str()?.to_owned(),
                    version.clone(),
                ))
            })
            .collect(),
    };
    found.sort();
    found.reverse();
    let rows: Vec<String> = found
        .into_iter()
        .map(|(date, version)| format!("{} {version}", date.get(..10).unwrap_or_default()))
        .collect();
    Ok(report("releases", &rows, limit(args, 30)?))
}

async fn vulnerabilities(args: &Value) -> Outcome {
    let ecosystem = match string_arg(args, "registry")?.as_str() {
        "npm" => "npm",
        "crates" => "crates.io",
        _ => "PyPI",
    };
    let name = string_arg(args, "name")?;
    let body = json!({"package":{"name":valid(&name)?,"ecosystem":ecosystem},"version":string_arg(args, "version")?});
    let value = net::json("https://api.osv.dev/v1/query", Some(body.to_string())).await?;
    let rows: Vec<String> = value["vulns"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|hole| {
            let fixed: BTreeSet<&str> = hole["affected"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|part| part["ranges"].as_array().into_iter().flatten())
                .flat_map(|range| range["events"].as_array().into_iter().flatten())
                .filter_map(|event| event["fixed"].as_str())
                .collect();
            let fix = if fixed.is_empty() {
                "no fixed version".to_owned()
            } else {
                format!(
                    "fixed in {}",
                    fixed.into_iter().collect::<Vec<_>>().join(", ")
                )
            };
            let summary = hole["summary"]
                .as_str()
                .or(hole["details"].as_str())
                .unwrap_or_default();
            format!(
                "{} {}: {}; {fix}",
                hole["id"].as_str().unwrap_or_default(),
                hole["database_specific"]["severity"].as_str().unwrap_or(""),
                clip(summary)
            )
        })
        .collect();
    Ok(report("known vulnerabilities", &rows, 100))
}

async fn audit(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let path = lock_file(context, args)?;
    let (ecosystem, found) = packages(&path)?;
    let private = found.iter().filter(|package| !package.public).count();
    let wanted: Vec<(String, String)> = found
        .into_iter()
        .filter(|package| package.public)
        .map(|package| (package.name, package.version))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut rows = Vec::new();
    for group in wanted.chunks(500) {
        let queries: Vec<Value> = group.iter().map(|(name, version)| json!({"package":{"name":name,"ecosystem":ecosystem},"version":version})).collect();
        let value = net::json(
            "https://api.osv.dev/v1/querybatch",
            Some(json!({"queries": queries}).to_string()),
        )
        .await?;
        let results = value["results"]
            .as_array()
            .ok_or_else(|| failed("OSV sent an unexpected answer"))?;
        for ((name, version), result) in group.iter().zip(results) {
            let ids: Vec<&str> = result["vulns"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|hole| hole["id"].as_str())
                .collect();
            if !ids.is_empty() {
                rows.push(format!("{name} {version}: {}", ids.join(", ")));
            }
        }
    }
    Ok(format!(
        "{} public packages checked, {private} local or private ones left out\n{}\nUse action vulnerabilities for the details of one package.",
        wanted.len(),
        report("packages with known vulnerabilities", &rows, 200)
    ))
}

pub(super) async fn run(action: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    match action {
        "lookup" => {
            let kind = string_arg(args, "registry")?;
            let mut rows = Vec::new();
            for name in net::names(args).into_iter().take(10) {
                rows.push(match registry(args, &name).await {
                    Ok(value) => described(&kind, &name, &value),
                    Err(error) => format!("{name}: {}", error.message),
                });
            }
            Ok(report("packages", &rows, 10))
        }
        "versions" => versions(args).await,
        "vulnerabilities" => vulnerabilities(args).await,
        "audit" => audit(context, args).await,
        other => Err(invalid(format!("unknown action {other}"))),
    }
}
