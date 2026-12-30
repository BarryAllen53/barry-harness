use std::fmt::Write as _;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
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
    tool!(Ask "package_info" "upgrade_guide", "Collect what changed between two versions of a package from its GitHub releases or changelog, and list the project files that use it.", "registry* npm|crates|pypi Registry; name* s Package; from* s Version in use; to s Version to move to, default the newest", Run::Web),
    tool!(Read "package_info" "licenses", "Group every locked package by licence and point out the ones that need care or state none.", "path s Lock file, default the first one in the project root; list b Name the packages of every licence, not only the ones to check", Run::Local(licenses)),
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
        "upgrade_guide" => upgrade_guide(context, args).await,
        other => Err(invalid(format!("unknown action {other}"))),
    }
}
fn licence_of(package: &Package, kind: &str, root: &Path, places: &[PathBuf]) -> Option<String> {
    let read = |path: PathBuf| std::fs::read_to_string(path).ok();
    match kind {
        "crates.io" => places
            .iter()
            .find_map(|place| {
                read(place.join(format!("{}-{}/Cargo.toml", package.name, package.version)))
            })
            .and_then(|text| {
                let table: toml::Table = toml::from_str(&text).ok()?;
                let about = table.get("package")?;
                about
                    .get("license")
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        let file = about.get("license-file")?.as_str()?;
                        Some(format!("own licence file {file}"))
                    })
            }),
        "npm" => {
            let text = read(
                root.join("node_modules")
                    .join(&package.name)
                    .join("package.json"),
            )?;
            let about: Value = serde_json::from_str(&text).ok()?;
            about["license"]
                .as_str()
                .or_else(|| about["license"]["type"].as_str())
                .or_else(|| about["licenses"][0]["type"].as_str())
                .map(str::to_owned)
        }
        _ => {
            let plain = package.name.replace('-', "_").to_lowercase();
            let text = places.iter().find_map(|place| {
                [&plain, &package.name].iter().find_map(|name| {
                    read(place.join(format!("{name}-{}.dist-info/METADATA", package.version)))
                })
            })?;
            let head = text.split("\n\n").next()?;
            let field = |name: &str| {
                head.lines()
                    .find_map(|line| line.strip_prefix(name))
                    .map(str::trim)
                    .filter(|value| !value.is_empty() && *value != "UNKNOWN")
            };
            field("License-Expression:")
                .or_else(|| field("License:"))
                .or_else(|| {
                    head.lines()
                        .find_map(|line| line.strip_prefix("Classifier: License :: "))
                        .and_then(|line| line.rsplit(" :: ").next())
                })
                .map(clip)
        }
    }
}

fn package_places(kind: &str, root: &Path) -> Vec<PathBuf> {
    let children = |folder: PathBuf| -> Vec<PathBuf> {
        std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect()
    };
    match kind {
        "crates.io" => {
            let home = std::env::var_os("CARGO_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    let home =
                        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
                    Some(PathBuf::from(home).join(".cargo"))
                });
            home.map_or_default(|home| children(home.join("registry/src")))
        }
        "PyPI" => [".venv", "venv"]
            .iter()
            .flat_map(|name| {
                let base = root.join(name);
                let mut places = vec![base.join("Lib/site-packages")];
                places.extend(
                    children(base.join("lib"))
                        .into_iter()
                        .map(|folder| folder.join("site-packages")),
                );
                places
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn needs_care(licence: &str) -> bool {
    let choices = licence.replace(['(', ')'], " ").to_uppercase();
    choices.replace('/', " OR ").split(" OR ").all(|choice| {
        [
            "GPL",
            "SSPL",
            "BUSL",
            "CC-BY-NC",
            "CC-BY-SA",
            "EUPL",
            "OSL",
            "OWN LICENCE",
            "PROPRIETARY",
            "UNLICENSED",
            "SEE LICENSE",
        ]
        .iter()
        .any(|word| choice.contains(word))
    })
}

fn licenses(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let lock = lock_file(context, args)?;
    let (kind, found) = packages(&lock)?;
    let root = lock.parent().unwrap_or(context.root);
    let places = package_places(kind, root);
    let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut unknown = BTreeSet::new();
    let mut own = 0;
    for package in &found {
        super::check(context)?;
        let shown = format!("{} {}", package.name, package.version);
        if let Some(licence) = licence_of(package, kind, root, &places) {
            groups.entry(licence).or_default().insert(shown);
        } else if package.public {
            unknown.insert(shown);
        } else {
            own += 1;
        }
    }
    let all = crate::flag_arg(args, "list");
    let mut groups: Vec<(String, BTreeSet<String>)> = groups.into_iter().collect();
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    let names = |items: &BTreeSet<String>| {
        items
            .iter()
            .take(200)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    let rows: Vec<String> = groups
        .iter()
        .map(|(licence, items)| {
            if all {
                format!("{} {licence}: {}", items.len(), names(items))
            } else {
                format!("{} {licence}", items.len())
            }
        })
        .collect();
    let care: Vec<String> = groups
        .iter()
        .filter(|(licence, _)| needs_care(licence))
        .map(|(licence, items)| format!("{licence}: {}", names(items)))
        .collect();
    let mut text = format!(
        "{}\n\n{}",
        report("licences", &rows, 200),
        report("licences to check before you ship", &care, 200)
    );
    if !unknown.is_empty() {
        let _ = write!(
            text,
            "\n\n{} packages without a licence I could read, often because they are not installed here: {}",
            unknown.len(),
            names(&unknown)
        );
    }
    if own > 0 {
        let _ = write!(
            text,
            "\n\n{own} packages are your own or come from a private place."
        );
    }
    Ok(text)
}

fn repository(kind: &str, value: &Value) -> Option<(String, String)> {
    let mut places: Vec<&str> = Vec::new();
    match kind {
        "npm" => {
            places.extend(value["repository"]["url"].as_str());
            places.extend(value["repository"].as_str());
            places.extend(value["homepage"].as_str());
        }
        "crates" => places.extend(value["crate"]["repository"].as_str()),
        _ => {
            let links = value["info"]["project_urls"].as_object();
            places.extend(
                links
                    .into_iter()
                    .flat_map(|links| links.values())
                    .filter_map(Value::as_str),
            );
            places.extend(value["info"]["home_page"].as_str());
        }
    }
    let link = super::fixed(r"github\.com[/:]([\w-][\w.-]*)/([\w-][\w.-]*)");
    places.into_iter().find_map(|place| {
        let found = link.captures(place)?;
        let owner = found[1].to_owned();
        let name = found[2].trim_end_matches(".git").to_owned();
        (owner != "sponsors" && owner != "orgs").then_some((owner, name))
    })
}

fn newest(kind: &str, value: &Value) -> Option<String> {
    let found = match kind {
        "npm" => &value["dist-tags"]["latest"],
        "crates" => value["crate"]
            .get("max_stable_version")
            .filter(|version| version.is_string())
            .unwrap_or(&value["crate"]["max_version"]),
        _ => &value["info"]["version"],
    };
    found.as_str().map(str::to_owned)
}

fn tag_version(tag: &str, name: &str) -> Option<semver::Version> {
    let found =
        super::fixed(r"^(?:(.*?)[@/_-])?v?(\d+\.\d+(?:\.\d+)?(?:[-+][\w.+-]+)?)$").captures(tag)?;
    let short = name.rsplit('/').next().unwrap_or(name);
    let ours = found.get(1).is_none_or(|head| {
        let head = head.as_str().trim_end_matches(['@', '/', '-', '_']);
        head.is_empty()
            || head == name
            || head == short
            || head.ends_with(&format!("/{short}"))
            || matches!(head, "release" | "version" | "rel" | "v")
    });
    if ours {
        super::calc::version(&found[2]).ok()
    } else {
        None
    }
}

fn changelog_parts(text: &str) -> Vec<(semver::Version, String)> {
    let heading =
        super::fixed(r"(?m)^(?:#{1,4}\s+|\*\*)?.{0,40}?\bv?(\d+\.\d+\.\d+(?:-[\w.]+)?)\b.{0,60}$");
    let marks: Vec<(usize, semver::Version)> = heading
        .captures_iter(text)
        .filter(|found| {
            let line = &found[0];
            let next = text[found.get(0).map_or(0, |all| all.end())..].trim_start_matches('\r');
            let under = next
                .strip_prefix('\n')
                .is_some_and(|next| next.starts_with("---") || next.starts_with("==="));
            line.starts_with('#') || line.starts_with("**") || under
        })
        .filter_map(|found| Some((found.get(0)?.start(), super::calc::version(&found[1]).ok()?)))
        .collect();
    marks
        .iter()
        .enumerate()
        .map(|(index, (start, version))| {
            let end = marks.get(index + 1).map_or(text.len(), |(next, _)| *next);
            (version.clone(), text[*start..end].trim().to_owned())
        })
        .collect()
}

fn users(context: &ToolContext<'_>, kind: &str, name: &str) -> Result<Vec<String>, ToolError> {
    let word = if kind == "npm" {
        name.to_owned()
    } else {
        name.replace('-', "_")
    };
    let word = regex::escape(&word);
    let pattern = super::regex(&match kind {
        "npm" => format!(r#"["']{word}(?:/[^"']*)?["']"#),
        "crates" => format!(r"\b{word}::|\bextern crate {word}\b"),
        _ => format!(r"(?m)^\s*(?:from|import)\s+{word}\b"),
    })?;
    let endings: &[&str] = match kind {
        "npm" => &[
            "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "vue", "svelte",
        ],
        "crates" => &["rs"],
        _ => &["py", "pyi"],
    };
    let mut rows = Vec::new();
    super::each_text(context, &json!({}), |path, name, text| {
        if endings.contains(&super::extension(path).as_str()) {
            let count = pattern.find_iter(text).count();
            if count > 0 {
                rows.push(format!("{name}, {count} places"));
            }
        }
    })?;
    Ok(rows)
}

async fn upgrade_guide(context: &ToolContext<'_>, args: &Value) -> Outcome {
    const MOST: usize = 24_000;
    let kind = string_arg(args, "registry")?;
    let name = string_arg(args, "name")?;
    let about = registry(args, &name).await?;
    let from = super::calc::version(&string_arg(args, "from")?)?;
    let to = match optional_string(args, "to")? {
        Some(to) => to,
        None => newest(&kind, &about).ok_or_else(|| failed("the newest version is not known"))?,
    };
    let to = super::calc::version(&to)?;
    if to <= from {
        return Err(invalid(format!("{to} is not newer than {from}")));
    }
    let mut text = format!("{name} {from} to {to}");
    if to.major > from.major || (to.major == 0 && to.minor > from.minor) {
        text.push_str(", a step that may break things");
    }
    let mut notes: Vec<(semver::Version, String)> = Vec::new();
    if let Some((owner, project)) = repository(&kind, &about) {
        let place = format!("{owner}/{project}");
        let _ = write!(text, "\nhttps://github.com/{place}");
        let url = format!("https://api.github.com/repos/{place}/releases?per_page=100");
        if let Ok(found) = net::json(&url, None).await {
            for release in found.as_array().into_iter().flatten() {
                let version = release["tag_name"]
                    .as_str()
                    .and_then(|tag| tag_version(tag, &name));
                let body = release["body"].as_str().unwrap_or_default().trim();
                if let Some(version) = version.filter(|_| !body.is_empty()) {
                    notes.push((
                        version,
                        format!(
                            "## {}\n{body}",
                            release["tag_name"].as_str().unwrap_or_default()
                        ),
                    ));
                }
            }
        }
        notes.retain(|(version, _)| *version > from && *version <= to);
        if notes.is_empty() {
            for file in ["CHANGELOG.md", "CHANGES.md", "HISTORY.md", "CHANGELOG.rst"] {
                let url = format!("https://raw.githubusercontent.com/{place}/HEAD/{file}");
                if let Ok(found) = net::raw(&url).await {
                    notes = changelog_parts(&found);
                    notes.retain(|(version, _)| *version > from && *version <= to);
                    break;
                }
            }
        }
    }
    notes.sort_by(|a, b| b.0.cmp(&a.0));
    let word = super::fixed(
        r"(?i)break|removed|deprecat|migrat|no longer|renamed|dropped|must now|minimum|require",
    );
    let marks: Vec<String> = notes
        .iter()
        .flat_map(|(version, body)| {
            body.lines()
                .filter(|line| !line.starts_with('#') && word.is_match(line))
                .map(move |line| format!("{version}: {}", clip(line)))
        })
        .collect();
    let _ = write!(
        text,
        "\n\n{}\n\n{}",
        report("lines that may need work", &marks, 60),
        report(
            "project files that use it",
            &users(context, &kind, &name)?,
            60
        )
    );
    if notes.is_empty() {
        text.push_str("\n\nNo release notes for these versions were found.");
        return Ok(text);
    }
    text.push_str("\n\nRelease notes, newest first:");
    for (_, body) in notes {
        let room = MOST.saturating_sub(text.chars().count());
        if room < 200 {
            text.push_str("\n… older notes were left out; ask for a smaller step");
            break;
        }
        text.push_str("\n\n");
        text.extend(body.chars().take(room));
    }
    Ok(text)
}

#[cfg(test)]
mod upgrade_tests {
    use super::{changelog_parts, needs_care, tag_version};

    #[test]
    fn tags_of_other_packages_in_the_same_repository_are_left_out() {
        for (tag, name, wanted) in [
            ("v1.2.3", "a", Some("1.2.3")),
            ("a@1.2.3", "a", Some("1.2.3")),
            ("@x/a@2.0.0-beta.1", "@x/a", Some("2.0.0-beta.1")),
            ("a-v1.2.3", "a", Some("1.2.3")),
            ("b@1.2.3", "a", None),
            ("nightly", "a", None),
        ] {
            let found = tag_version(tag, name).map(|version| version.to_string());
            assert_eq!(found.as_deref(), wanted, "{tag}");
        }
    }

    #[test]
    fn a_changelog_is_split_by_version() {
        let found = changelog_parts(
            "# Changes\n\n## [2.0.0] - 2025-01-01\n- needs 1.9.0 first\n\n## 1.9.0\n- old\n",
        );
        assert_eq!(found.len(), 2);
        assert!(found[0].1.contains("needs 1.9.0 first"));
        assert_eq!(found[1].0.to_string(), "1.9.0");
    }

    #[test]
    fn a_free_choice_makes_a_strict_licence_harmless() {
        assert!(needs_care("GPL-3.0"));
        assert!(needs_care("(GPL-2.0 OR LGPL-3.0)"));
        assert!(!needs_care("MIT OR GPL-3.0"));
        assert!(!needs_care("Apache-2.0"));
    }
}
