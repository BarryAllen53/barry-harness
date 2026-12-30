use std::{
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::Duration,
};

use serde_json::Value;

use super::{Entry, Outcome, Run, ToolContext, invalid, numbers, report, strings, tool};

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "system_info" "programs", "Find where programs are installed and which copy runs first.", "names* l Program names such as node or adb", Run::Local(programs)),
    tool!(Read "system_info" "ports", "Tell which local ports have something listening.", "ports* f Port numbers, at most 50", Run::Local(ports)),
    tool!(Read "system_info" "variables", "List the names of environment variables, without their values.", "contains s Only names with this text", Run::Local(variables)),
    tool!(Read "system_info" "machine", "Show the operating system, processor type, core count and folders.", "", Run::Local(machine)),
    tool!(Read "system_info" "search_path", "List the folders programs are searched in and flag missing and repeated ones.", "", Run::Local(search_path)),
];

fn folders() -> Vec<std::path::PathBuf> {
    std::env::var_os("PATH").map_or_default(|path| std::env::split_paths(&path).collect())
}

fn programs(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let endings: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ".ps1", ".com", ""]
    } else {
        &[""]
    };
    let mut rows = Vec::new();
    for name in strings(args, "names").into_iter().take(50) {
        super::check(context)?;
        if name.contains(['/', '\\']) {
            return Err(invalid("give program names, not paths"));
        }
        let mut found: Vec<String> = Vec::new();
        for folder in folders() {
            if let Some(place) = endings
                .iter()
                .map(|ending| folder.join(format!("{name}{ending}")))
                .find(|place| place.is_file())
            {
                let shown = place.display().to_string();
                if !found.contains(&shown) {
                    found.push(shown);
                }
            }
        }
        rows.push(if found.is_empty() {
            format!("{name}: not installed or not in PATH")
        } else {
            format!("{name}: {}", found.join("; then "))
        });
    }
    Ok(report("programs", &rows, 50))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn ports(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    for port in numbers(args, "ports")?.into_iter().take(50) {
        super::check(context)?;
        if !(1.0..=65_535.0).contains(&port) || port.fract() != 0.0 {
            return Err(invalid(format!("{port} is not a port")));
        }
        let port = port as u16;
        let open = [
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port)),
        ]
        .iter()
        .any(|address| TcpStream::connect_timeout(address, Duration::from_millis(300)).is_ok());
        rows.push(format!("{port}: {}", if open { "in use" } else { "free" }));
    }
    Ok(rows.join("\n"))
}

#[allow(clippy::unnecessary_wraps)]
fn variables(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let needle = args["contains"].as_str().unwrap_or_default().to_uppercase();
    let mut rows: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .filter(|name| name.to_uppercase().contains(&needle))
        .collect();
    rows.sort();
    Ok(report("variables", &rows, 500))
}

#[allow(clippy::unnecessary_wraps)]
fn machine(context: &ToolContext<'_>, _: &Value) -> Outcome {
    Ok(format!(
        "{} on {}\n{} cores available\nproject {}\ntemporary files {}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get),
        context.root.display(),
        std::env::temp_dir().display()
    ))
}

#[allow(clippy::unnecessary_wraps)]
fn search_path(_: &ToolContext<'_>, _: &Value) -> Outcome {
    let mut seen = std::collections::HashSet::new();
    let rows: Vec<String> = folders()
        .into_iter()
        .map(|folder| {
            let shown = folder.display().to_string();
            let repeated = !seen.insert(shown.trim_end_matches(['/', '\\']).to_lowercase());
            let note = if repeated {
                " (repeated)"
            } else if folder.is_dir() {
                ""
            } else {
                " (missing)"
            };
            format!("{shown}{note}")
        })
        .collect();
    Ok(report("folders", &rows, 500))
}
