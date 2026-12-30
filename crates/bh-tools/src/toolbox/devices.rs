use std::path::PathBuf;

use serde_json::Value;

use super::{
    Entry, Outcome, Run, ToolContext, ToolError, change, count, failed, invalid,
    launch::{QUICK, last_lines, plain_name, seconds, text, words},
    limit, report, strings, tool,
};
use crate::{optional_string, string_arg};

pub(super) const TOOLS: &[Entry] = &[
    tool!(Ask "docker" "list", "List containers, images, volumes or Compose services with their state.", "what containers|images|volumes|services Default containers", Run::Live),
    tool!(Ask "docker" "logs", "Read the last lines a container wrote.", "name* s Container; lines i Lines, default 200", Run::Live),
    tool!(Ask "docker" "inspect", "Show the state, exit code, health, ports, mounts and restart count of a container.", "name* s Container", Run::Live),
    tool!(Ask "docker" "control", "Start, stop or restart a container, or bring Compose services up or down.", "what* start|stop|restart|up|down|build What to do; name s Container or service; up, down and build work without it", Run::Live),
    tool!(Ask "docker" "run_in", "Run a program inside a running container.", "name* s Container; program* s Program; arguments l Arguments; seconds i Time limit, default 120", Run::Live),
    tool!(Read "remote_host" "hosts", "List the host names saved in the SSH configuration of this user.", "", Run::Local(hosts)),
    tool!(Ask "remote_host" "run", "Run a command on another computer over SSH with a saved key. Never asks for a password.", "host* s Host name, user@host or a saved name; command* s Command for the remote shell; port i Port; seconds i Time limit, default 120", Run::Live),
    tool!(Ask "remote_host" "send", "Copy a project file or folder to another computer over SSH.", "host* s Host; path* s Project file or folder; remote* s Place on the other computer; port i Port", Run::Live),
    tool!(Ask "remote_host" "receive", "Copy a file from another computer into a new project file over SSH.", "host* s Host; remote* s File on the other computer; to* s New project file; port i Port", Run::Live),
    tool!(Ask "android" "devices", "List connected Android phones and emulators.", "", Run::Live),
    tool!(Ask "android" "install", "Install an APK from the project on a phone or emulator.", "path* s APK file; device s Device, needed when several are connected", Run::Live),
    tool!(Ask "android" "launch", "Open an installed app, or stop it.", "package* s Application id; stop b Stop the app instead; device s Device", Run::Live),
    tool!(Ask "android" "log", "Read recent log lines of the phone, for one app or by level.", "package s Only this application; level verbose|debug|info|warning|error Least level, default info; lines i Lines, default 200; device s Device", Run::Live),
    tool!(Ask "android" "screen_text", "Read the texts, descriptions and places of what is on the phone screen.", "device s Device", Run::Live),
    tool!(Ask "android" "screenshot", "Save a picture of the phone screen into a new project file.", "to* s New PNG file; device s Device", Run::Live),
    tool!(Ask "android" "input", "Tap, swipe, type or press a key on the phone.", "what* tap|swipe|text|key What to do; at f Tap place x, y or swipe x1, y1, x2, y2 in pixels; text s Text to type; key back|home|enter|recent|power|volume_up|volume_down Key; device s Device", Run::Live),
];

pub(super) async fn run(name: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    if name.starts_with("docker") {
        docker(name, context, args).await
    } else if name.starts_with("remote_host") {
        remote(name, context, args).await
    } else {
        android(name, context, args).await
    }
}

async fn docker(name: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    if !crate::which("docker") {
        return Err(failed("Docker is not installed or not in PATH"));
    }
    let container = || plain_name(&string_arg(args, "name")?, "container name");
    match name {
        "docker_list" => {
            let command: &[&str] = match args["what"].as_str().unwrap_or("containers") {
                "images" => &["image", "ls"],
                "volumes" => &["volume", "ls"],
                "services" => &["compose", "ps", "--all"],
                _ => &["ps", "--all", "--size"],
            };
            text(context, "docker", &words(command), QUICK).await
        }
        "docker_logs" => {
            let lines = count(args, "lines", 200)?.clamp(1, 2_000);
            let mut command = words(&["logs", "--timestamps", "--tail"]);
            command.extend([lines.to_string(), container()?]);
            Ok(last_lines(
                &text(context, "docker", &command, QUICK).await?,
                lines,
            ))
        }
        "docker_inspect" => {
            let command = [words(&["container", "inspect"]), vec![container()?]].concat();
            let found: Value =
                serde_json::from_str(&text(context, "docker", &command, QUICK).await?)
                    .map_err(|error| failed(format!("docker sent unreadable details: {error}")))?;
            Ok(container_facts(&found[0]))
        }
        "docker_control" => {
            let what = string_arg(args, "what")?;
            let service = optional_string(args, "name")?
                .map(|name| plain_name(&name, "container name"))
                .transpose()?;
            let mut command = match what.as_str() {
                "up" => words(&["compose", "up", "--detach"]),
                "down" | "build" => words(&["compose", &what]),
                "start" | "stop" | "restart" if service.is_some() => vec![what],
                "start" | "stop" | "restart" => return Err(invalid("name the container")),
                other => return Err(invalid(format!("{other} is not known"))),
            };
            command.extend(service);
            text(context, "docker", &command, 900).await
        }
        _ => {
            let mut command = vec!["exec".to_owned(), container()?];
            command.push(plain_name(&string_arg(args, "program")?, "program")?);
            command.extend(strings(args, "arguments"));
            text(context, "docker", &command, seconds(args, 120, 1_800)?).await
        }
    }
}

fn container_facts(found: &Value) -> String {
    let state = &found["State"];
    let mut rows = vec![
        format!(
            "image: {}",
            found["Config"]["Image"].as_str().unwrap_or("?")
        ),
        format!(
            "state: {}, exit code {}, restarts {}",
            state["Status"].as_str().unwrap_or("?"),
            state["ExitCode"],
            found["RestartCount"]
        ),
    ];
    if let Some(health) = state["Health"]["Status"].as_str() {
        rows.push(format!("health: {health}"));
    }
    if let Some(error) = state["Error"].as_str().filter(|error| !error.is_empty()) {
        rows.push(format!("error: {error}"));
    }
    for (port, places) in found["NetworkSettings"]["Ports"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let places: Vec<String> = places
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|place| {
                Some(format!(
                    "{}:{}",
                    place["HostIp"].as_str()?,
                    place["HostPort"].as_str()?
                ))
            })
            .collect();
        rows.push(format!(
            "port {port}: {}",
            if places.is_empty() {
                "not published".to_owned()
            } else {
                places.join(", ")
            }
        ));
    }
    for mount in found["Mounts"].as_array().into_iter().flatten() {
        rows.push(format!(
            "mount {} from {}",
            mount["Destination"].as_str().unwrap_or("?"),
            mount["Source"].as_str().unwrap_or("?")
        ));
    }
    let names: Vec<&str> = found["Config"]["Env"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_str()?.split('=').next())
        .collect();
    rows.push(format!("variables, without values: {}", names.join(", ")));
    rows.join("\n")
}

fn saved_hosts(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (key, names) = line.split_once([' ', '\t', '='])?;
            key.eq_ignore_ascii_case("host").then_some(names)
        })
        .flat_map(str::split_whitespace)
        .filter(|name| !name.contains(['*', '?', '!']))
        .map(str::to_owned)
        .collect()
}

fn hosts(_: &ToolContext<'_>, _: &Value) -> Outcome {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .ok_or_else(|| failed("the user folder is not known"))?;
    let text = std::fs::read_to_string(PathBuf::from(home).join(".ssh/config")).unwrap_or_default();
    Ok(report("saved hosts", &saved_hosts(&text), 200))
}

fn port(args: &Value, flag: &str) -> Result<Vec<String>, ToolError> {
    match args["port"].as_u64() {
        None => Ok(Vec::new()),
        Some(port) if (1..=65_535).contains(&port) => Ok(vec![flag.to_owned(), port.to_string()]),
        Some(port) => Err(invalid(format!("{port} is not a port"))),
    }
}

fn allowed_host(args: &Value) -> Result<String, ToolError> {
    let host = plain_name(&string_arg(args, "host")?, "host")?;
    let bare = host.rsplit('@').next().unwrap_or(&host);
    if host.contains([':', '/', '\\']) {
        return Err(invalid("give the host alone and the port in port"));
    }
    if let crate::egress::Verdict::Denied(reason) = crate::egress::check(bare) {
        return Err(ToolError::new(bh_types::ErrorCode::PolicyDenied, reason));
    }
    Ok(host)
}

async fn remote(name: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    const QUIET: [&str; 4] = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15"];
    let host = allowed_host(args)?;
    let mut command = words(&QUIET);
    let (program, time) = if name == "remote_host_run" {
        command.extend(port(args, "-p")?);
        command.extend(["--".to_owned(), host, string_arg(args, "command")?]);
        ("ssh", seconds(args, 120, 1_800)?)
    } else {
        let far = string_arg(args, "remote")?;
        if far.starts_with('-') || far.chars().any(char::is_control) {
            return Err(invalid("the remote place is not usable"));
        }
        command.extend(port(args, "-P")?);
        if name == "remote_host_send" {
            let near = crate::guard::resolve(context.root, &string_arg(args, "path")?)?;
            crate::ignore_file::refuse(context.root, &near)?;
            if near.is_dir() {
                command.push("-r".to_owned());
            }
            command.push("--".to_owned());
            command.push(crate::guard::plain(&near).display().to_string());
            command.push(format!("{host}:{far}"));
        } else {
            let near = change::fresh(context, args, false)?;
            command.push("--".to_owned());
            command.push(format!("{host}:{far}"));
            command.push(crate::guard::plain(&near).display().to_string());
        }
        ("scp", 1_800)
    };
    if !crate::which(program) {
        return Err(failed(format!(
            "{program} is not installed. On Windows, add the OpenSSH Client in Settings > System > Optional features"
        )));
    }
    let found = super::launch::capture(context, program, &command, time).await?;
    let shown = last_lines(found.text.trim(), 1_000);
    match found.code {
        Some(0) if shown.is_empty() => Ok("Done, no output.".to_owned()),
        Some(0) => Ok(shown),
        Some(255) => Err(failed(format!(
            "the SSH connection failed. Barry only uses saved keys and known hosts, so sign in once in a terminal first.\n{shown}"
        ))),
        code => Err(failed(format!(
            "the remote command ended with exit code {}\n{shown}",
            code.unwrap_or(-1)
        ))),
    }
}

fn input_words(args: &Value) -> Result<Vec<String>, ToolError> {
    let what = string_arg(args, "what")?;
    let mut command = words(&["shell", "input"]);
    match what.as_str() {
        "tap" | "swipe" => {
            let wanted = if what == "tap" { 2 } else { 4 };
            let places = super::numbers(args, "at")?;
            if places.len() != wanted
                || places.iter().any(|place| !(0.0..100_000.0).contains(place))
            {
                return Err(invalid(format!("{what} needs {wanted} numbers in at")));
            }
            command.push(what);
            command.extend(places.iter().map(|place| format!("{place:.0}")));
        }
        "text" => {
            let text = string_arg(args, "text")?;
            if text.is_empty() || !text.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
                return Err(invalid(
                    "adb can only type plain English letters, digits and signs",
                ));
            }
            let safe: String = text
                .chars()
                .flat_map(|c| match c {
                    ' ' => vec!['%', 's'],
                    c if c.is_ascii_alphanumeric() => vec![c],
                    c => vec!['\\', c],
                })
                .collect();
            command.extend(["text".to_owned(), safe]);
        }
        "key" => {
            let code = match string_arg(args, "key")?.as_str() {
                "back" => "4",
                "home" => "3",
                "enter" => "66",
                "recent" => "187",
                "power" => "26",
                "volume_up" => "24",
                "volume_down" => "25",
                other => return Err(invalid(format!("{other} is not a known key"))),
            };
            command.extend(words(&["keyevent", code]));
        }
        other => return Err(invalid(format!("{other} is not known"))),
    }
    Ok(command)
}

fn screen_rows(xml: &str) -> Vec<String> {
    super::fixed("<node[^>]*>")
        .find_iter(xml)
        .filter_map(|node| {
            let read = |name: &str| super::net::attribute(node.as_str(), name).unwrap_or_default();
            let (text, about) = (read("text"), read("content-desc"));
            let label = [text, about]
                .into_iter()
                .filter(|part| !part.trim().is_empty())
                .collect::<Vec<_>>()
                .join(" / ");
            let clickable = read("clickable") == "true";
            if label.is_empty() && !clickable {
                return None;
            }
            let kind = read("class");
            Some(format!(
                "{} {} {}{}",
                kind.rsplit('.').next().unwrap_or_default(),
                read("bounds"),
                if label.is_empty() {
                    "(no label)"
                } else {
                    &label
                },
                if clickable { ", can be tapped" } else { "" }
            ))
        })
        .collect()
}

#[allow(clippy::too_many_lines)]
async fn android(name: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    if !crate::which("adb") {
        return Err(failed(
            "adb is not installed or not in PATH. It comes with the Android platform tools",
        ));
    }
    let adb = |command: Vec<String>, time: u64| async move {
        let mut all = Vec::new();
        if let Some(device) = optional_string(args, "device")? {
            all.extend(["-s".to_owned(), plain_name(&device, "device")?]);
        }
        all.extend(command);
        text(context, "adb", &all, time).await
    };
    let package = |key: &str| -> Result<String, ToolError> {
        let id = plain_name(&string_arg(args, key)?, "application id")?;
        if id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_'))
        {
            Ok(id)
        } else {
            Err(invalid(format!("{id} is not an application id")))
        }
    };
    match name {
        "android_devices" => {
            let found = text(context, "adb", &words(&["devices", "-l"]), QUICK).await?;
            let rows: Vec<String> = found
                .lines()
                .map(str::trim)
                .filter(|line| {
                    !(line.is_empty() || line.starts_with('*') || line.starts_with("List of"))
                })
                .map(str::to_owned)
                .collect();
            Ok(report("devices", &rows, 50))
        }
        "android_install" => {
            let file = super::existing(context, args, "path")?;
            let place = crate::guard::plain(&file).display().to_string();
            adb([words(&["install", "-r"]), vec![place]].concat(), 600).await
        }
        "android_launch" => {
            let id = package("package")?;
            if args["stop"] == true {
                adb(
                    [words(&["shell", "am", "force-stop"]), vec![id]].concat(),
                    QUICK,
                )
                .await?;
                return Ok("Stopped.".to_owned());
            }
            let mut command = words(&["shell", "monkey", "-p"]);
            command.push(id);
            command.extend(words(&["-c", "android.intent.category.LAUNCHER", "1"]));
            adb(command, QUICK).await?;
            Ok("Opened.".to_owned())
        }
        "android_log" => {
            let lines = count(args, "lines", 200)?.clamp(1, 2_000);
            let level = match args["level"].as_str().unwrap_or("info") {
                "verbose" => "*:V",
                "debug" => "*:D",
                "warning" => "*:W",
                "error" => "*:E",
                _ => "*:I",
            };
            let mut command = words(&["logcat", "-d", "-v", "time", "-t"]);
            command.extend([lines.to_string(), level.to_owned()]);
            if args["package"].is_string() {
                let id = package("package")?;
                let process = adb([words(&["shell", "pidof"]), vec![id]].concat(), QUICK)
                    .await
                    .map_err(|_| invalid("the application is not running"))?;
                command.push(format!(
                    "--pid={}",
                    process.split_whitespace().next().unwrap_or("0")
                ));
            }
            Ok(last_lines(&adb(command, QUICK).await?, lines))
        }
        "android_screen_text" => {
            let xml = adb(
                words(&[
                    "exec-out",
                    "uiautomator",
                    "dump",
                    "--compressed",
                    "/dev/tty",
                ]),
                QUICK,
            )
            .await?;
            Ok(report(
                "items on the screen",
                &screen_rows(&xml),
                limit(args, 200)?,
            ))
        }
        "android_screenshot" => {
            let file = change::fresh(context, args, false)?;
            let far = "/data/local/tmp/barry-screen.png";
            adb(words(&["shell", "screencap", "-p", far]), QUICK).await?;
            let place = crate::guard::plain(&file).display().to_string();
            let pulled = adb([words(&["pull", far]), vec![place]].concat(), QUICK).await;
            let _ = adb(words(&["shell", "rm", far]), QUICK).await;
            pulled?;
            Ok(format!("Saved {}", crate::relative(context.root, &file)))
        }
        _ => {
            adb(input_words(args)?, QUICK).await?;
            Ok("Done.".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{container_facts, input_words, saved_hosts, screen_rows};

    #[test]
    fn saved_hosts_leave_out_patterns() {
        let text = "Host web db\n  HostName 1.2.3.4\nHost *\nhost=git\n";
        assert_eq!(saved_hosts(text), ["web", "db", "git"]);
    }

    #[test]
    fn container_details_hide_the_values_of_variables() {
        let text = container_facts(&json!({
            "Config":{"Image":"web:1","Env":["TOKEN=secret-value"]},
            "State":{"Status":"exited","ExitCode":137},"RestartCount":4,
            "NetworkSettings":{"Ports":{"80/tcp":[{"HostIp":"0.0.0.0","HostPort":"8080"}],"9/tcp":null}}
        }));
        assert!(text.contains("exit code 137, restarts 4"), "{text}");
        assert!(text.contains("port 80/tcp: 0.0.0.0:8080"), "{text}");
        assert!(
            text.contains("TOKEN") && !text.contains("secret-value"),
            "{text}"
        );
    }

    #[test]
    fn typed_text_cannot_leave_the_phone_command() {
        let words = input_words(&json!({"what":"text","text":"a b;rm $x"})).unwrap();
        assert_eq!(words[3], "a%sb\\;rm%s\\$x");
        assert!(input_words(&json!({"what":"text","text":"şifre"})).is_err());
        assert!(input_words(&json!({"what":"tap","at":[1]})).is_err());
        assert_eq!(
            input_words(&json!({"what":"key","key":"back"})).unwrap()[3],
            "4"
        );
    }

    #[test]
    fn the_phone_screen_is_read_as_rows() {
        let xml = r#"<node text="Giriş" content-desc="" class="android.widget.Button" clickable="true" bounds="[0,0][10,20]"/><node text="" content-desc="" class="android.view.View" clickable="false" bounds="[0,0][1,1]"/>"#;
        assert_eq!(
            screen_rows(xml),
            ["Button [0,0][10,20] Giriş, can be tapped"]
        );
    }
}
