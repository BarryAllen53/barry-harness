use std::{
    fmt::Write as _,
    time::{Duration, Instant},
};

use serde_json::Value;
use uiautomation::types::Point;
use uiautomation::{UIAutomation, UIElement, UITreeWalker};

use crate::guard::ToolError;

const MAX_NODES: usize = 400;
const MAX_DEPTH: usize = 6;

pub fn run(
    scope: &str,
    name: &str,
    args: &Value,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, ToolError> {
    let automation = UIAutomation::new()
        .map_err(|error| failed(format!("UI Automation could not start: {error}")))?;
    match name {
        "computer_windows" => windows(&automation),
        "computer_tab_order" => tab_order(&automation, args, cancel),
        "computer_speech_viewer" => speech_viewer(&automation, args),
        "computer_accessibility" => accessibility(&automation, args, cancel),
        "computer_read" => read(&automation, args),
        "computer_click" => click(scope, &automation, args),
        "computer_type" => type_text(&automation, args),
        "computer_key" => keys(&automation, args),
        "computer_focus" => focus(&automation, args),
        "computer_scroll" => scroll(&automation, args),
        "computer_wait" => wait_for(&automation, args, cancel),
        _ => Err(failed(format!("there is no computer tool named {name}"))),
    }
}

fn windows(automation: &UIAutomation) -> Result<String, ToolError> {
    let root = automation.get_root_element().map_err(uia)?;
    let walker = automation.get_control_view_walker().map_err(uia)?;
    let mut out = String::new();
    let mut child = walker.get_first_child(&root).ok();
    while let Some(window) = child {
        let title = window.get_name().unwrap_or_default();
        if !title.trim().is_empty() {
            let _ = writeln!(
                out,
                "{}\t{}\tpid {}\t{:?}",
                title,
                window.get_classname().unwrap_or_default(),
                window.get_process_id().unwrap_or(0),
                window.get_bounding_rectangle().ok()
            );
        }
        child = walker.get_next_sibling(&window).ok();
    }
    if out.is_empty() {
        Ok("no titled windows were found".to_owned())
    } else {
        Ok(out)
    }
}

fn tab_order(
    automation: &UIAutomation,
    args: &Value,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, ToolError> {
    crate::string_arg(args, "window")?;
    let window = find_window(automation, args)?;
    let key = if crate::flag_arg(args, "reverse") {
        "{shift}{tab}"
    } else {
        "{tab}"
    };
    let steps = crate::number_arg(args, "steps")?.unwrap_or(10).clamp(1, 50);
    let mut seen = Vec::new();
    let mut trace = Vec::new();
    let mut stop = "step limit";
    for index in 0..=steps {
        if cancel.is_cancelled() {
            return Err(ToolError::new(
                bh_types::ErrorCode::Cancelled,
                "keyboard test cancelled",
            ));
        }
        let Ok(focused) = focused_control(automation, &window) else {
            stop = "focus outside window";
            break;
        };
        trace.push(serde_json::json!({"name":focused.get_name().ok(),"id":focused.get_automation_id().ok(),"type":focused.get_localized_control_type().ok()}));
        if seen
            .iter()
            .any(|item| automation.compare_elements(item, &focused).unwrap_or(false))
        {
            stop = "focus cycle";
            break;
        }
        if index == steps {
            break;
        }
        focused.send_keys(key, 10).map_err(uia)?;
        seen.push(focused);
        std::thread::sleep(Duration::from_millis(120));
    }
    Ok(serde_json::json!({"trace":trace,"stop":stop}).to_string())
}

fn speech_viewer(automation: &UIAutomation, args: &Value) -> Result<String, ToolError> {
    let title = crate::string_arg(args, "window")?;
    let window = find_window(automation, args)?;
    if window.get_name().map_err(uia)? != title
        || !title.to_ascii_lowercase().contains("nvda")
        || window.is_offscreen().unwrap_or(true)
    {
        return Err(failed(
            "Open the NVDA Speech Viewer and supply its exact visible window title.",
        ));
    }
    let walker = automation.get_control_view_walker().map_err(uia)?;
    let mut pending = vec![window];
    let mut visited = 0;
    while let Some(element) = pending.pop() {
        visited += 1;
        if !element.is_password().unwrap_or(true)
            && !element.is_offscreen().unwrap_or(true)
            && let Ok(pattern) = element.get_pattern::<uiautomation::patterns::UITextPattern>()
            && let Ok(range) = pattern.get_document_range()
            && let Ok(text) = range.get_text(-1)
            && !text.trim().is_empty()
        {
            return Ok(text
                .chars()
                .rev()
                .take(4000)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect());
        }
        let mut child = walker.get_first_child(&element).ok();
        while let Some(item) = child {
            if visited + pending.len() >= 100 {
                break;
            }
            child = walker.get_next_sibling(&item).ok();
            pending.push(item);
        }
    }
    Err(failed(
        "The visible speech viewer exposed no readable text.",
    ))
}

fn accessibility(
    automation: &UIAutomation,
    args: &Value,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, ToolError> {
    let action = crate::string_arg(args, "action")?;
    let describe = |item: &UIElement| {
        serde_json::json!({
            "name":item.get_name().ok(),"id":item.get_automation_id().ok(),
            "type":item.get_localized_control_type().ok(),"focused":item.has_keyboard_focus().ok(),
            "enabled":item.is_enabled().ok(),"pid":item.get_process_id().ok()
        })
    };
    if action == "focus" {
        return Ok(describe(&automation.get_focused_element().map_err(uia)?).to_string());
    }
    if !matches!(action.as_str(), "unlabeled" | "focusable" | "live_regions") {
        return Err(failed("unknown accessibility action"));
    }
    let walker = automation.get_control_view_walker().map_err(uia)?;
    let mut pending = std::collections::VecDeque::from([(find_window(automation, args)?, 0)]);
    let mut controls = Vec::new();
    let mut visited = 0;
    let mut truncated = false;
    while let Some((element, level)) = pending.pop_front() {
        if cancel.is_cancelled() {
            return Err(ToolError::new(
                bh_types::ErrorCode::Cancelled,
                "accessibility scan cancelled",
            ));
        }
        visited += 1;
        if action == "live_regions" {
            if let Ok(setting) =
                element.get_property_value(uiautomation::types::UIProperty::LiveSetting)
                && let Ok(level) = setting.to_string().parse::<u32>()
                && level > 0
            {
                let mut control = describe(&element);
                control["live"] = Value::from(if level == 1 { "polite" } else { "assertive" });
                controls.push(control);
            }
        } else if element.is_keyboard_focusable().unwrap_or(false)
            && !element.is_offscreen().unwrap_or(false)
            && (action == "focusable"
                || element.get_name().is_ok_and(|name| name.trim().is_empty()))
        {
            controls.push(describe(&element));
        }
        if level >= depth(args) {
            continue;
        }
        let mut child = walker.get_first_child(&element).ok();
        while let Some(item) = child {
            if visited + pending.len() >= MAX_NODES {
                truncated = true;
                break;
            }
            child = walker.get_next_sibling(&item).ok();
            pending.push_back((item, level + 1));
        }
    }
    Ok(serde_json::json!({"visited":visited,"depth":depth(args),"truncated":truncated,"controls":controls}).to_string())
}

fn read(automation: &UIAutomation, args: &Value) -> Result<String, ToolError> {
    let window = find_window(automation, args)?;
    let walker = automation.get_control_view_walker().map_err(uia)?;
    let depth = depth(args).min(MAX_DEPTH);
    let mut out = String::new();
    let mut nodes = 0;
    collect(&walker, &window, 0, depth, &mut nodes, &mut out);
    let class = window.get_classname().unwrap_or_default();
    let chromium = class.contains("Chrome_WidgetWin") || class.contains("MozillaWindowClass");
    if chromium && nodes < 20 {
        out.push_str(
            "Chromium exposes almost nothing through UI Automation unless it runs with assistive support. For Chrome or Edge pages use browser_attach with a browser started with --remote-debugging-port=9222, or the browser_* tools, instead of guessing coordinates.\n",
        );
    }
    if out.is_empty() {
        Ok("the window exposed no controls".to_owned())
    } else {
        Ok(out)
    }
}

fn click(scope: &str, automation: &UIAutomation, args: &Value) -> Result<String, ToolError> {
    let right = args.get("button").and_then(Value::as_str) == Some("right");
    let double = crate::flag_arg(args, "double");
    if let (Some(x), Some(y)) = (number(args, "x"), number(args, "y")) {
        let image_x = f64::from(u32::try_from(x).unwrap_or(0));
        let image_y = f64::from(u32::try_from(y).unwrap_or(0));
        let mut screen_x = i32::try_from(x).unwrap_or(0);
        let mut screen_y = i32::try_from(y).unwrap_or(0);
        let image_space = args
            .get("coordinates")
            .and_then(Value::as_str)
            .unwrap_or("image")
            != "screen";
        if image_space {
            let Some(frame) = crate::screen::last_capture(scope) else {
                return Err(failed(
                    "there is no screen screenshot to map image coordinates from. Take a screenshot with target screen, or pass coordinates \"screen\" for real desktop pixels.",
                ));
            };
            if !frame.covers(image_x, image_y) {
                return Err(failed(format!(
                    "x,y ({x},{y}) is outside the last screen screenshot ({}x{}). Take a new screenshot and use a point inside it, or pass coordinates \"screen\".",
                    frame.image_width, frame.image_height
                )));
            }
            (screen_x, screen_y) = frame.to_screen(image_x, image_y);
        }
        focus_window_at(automation, screen_x, screen_y)?;
        bh_wininput::click(screen_x, screen_y, right, double).map_err(failed)?;
        if image_space
            && (screen_x, screen_y)
                != (i32::try_from(x).unwrap_or(0), i32::try_from(y).unwrap_or(0))
        {
            return Ok(format!(
                "clicked screen {screen_x},{screen_y} (image {x},{y}) with a real SendInput click"
            ));
        }
        return Ok(format!(
            "clicked screen {screen_x},{screen_y} with a real SendInput click"
        ));
    }
    let element = find_target(automation, args)?;
    let name = element.get_name().unwrap_or_default();
    focus_element(&element)?;
    let point = element
        .get_clickable_point()
        .ok()
        .flatten()
        .or_else(|| {
            element.get_bounding_rectangle().ok().map(|rect| {
                Point::new(
                    rect.get_left() + (rect.get_right() - rect.get_left()) / 2,
                    rect.get_top() + (rect.get_bottom() - rect.get_top()) / 2,
                )
            })
        })
        .ok_or_else(|| {
            failed("the control has no clickable point; pass x and y from a screenshot instead")
        })?;
    bh_wininput::click(point.get_x(), point.get_y(), right, double).map_err(failed)?;
    Ok(format!(
        "clicked \"{name}\" at {},{} with a real SendInput click",
        point.get_x(),
        point.get_y()
    ))
}

#[cfg(windows)]
fn focus_element(element: &UIElement) -> Result<(), ToolError> {
    let handle = element
        .get_native_window_handle()
        .map_err(|error| failed(format!("the window handle could not be read: {error}")))?;
    bh_wininput::foreground(isize::from(handle)).map_err(failed)
}

#[cfg(windows)]
fn focus_window_at(automation: &UIAutomation, x: i32, y: i32) -> Result<(), ToolError> {
    let mut element = automation
        .element_from_point(Point::new(x, y))
        .map_err(uia)?;
    let walker = automation.get_control_view_walker().map_err(uia)?;
    for _ in 0..64 {
        if element
            .get_native_window_handle()
            .is_ok_and(|handle| isize::from(handle) != 0)
        {
            return focus_element(&element);
        }
        match walker.get_parent(&element) {
            Ok(parent) => element = parent,
            Err(_) => break,
        }
    }
    Ok(())
}

fn focused_control(automation: &UIAutomation, window: &UIElement) -> Result<UIElement, ToolError> {
    let focused = automation.get_focused_element().map_err(uia)?;
    let walker = automation.get_control_view_walker().map_err(uia)?;
    let mut current = focused.clone();
    for _ in 0..64 {
        if automation.compare_elements(&current, window).map_err(uia)? {
            return Ok(focused);
        }
        let Ok(parent) = walker.get_parent(&current) else {
            break;
        };
        current = parent;
    }
    Err(failed(
        "the focused control is outside the requested window",
    ))
}

fn type_text(automation: &UIAutomation, args: &Value) -> Result<String, ToolError> {
    let text = args
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| failed("text must be a string"))?;
    let named = args.get("name").is_some() || args.get("automation_id").is_some();
    let element = if named {
        let target = find_target(automation, args)?;
        target.set_focus().map_err(uia)?;
        let actual = automation.get_focused_element().map_err(uia)?;
        if !automation.compare_elements(&target, &actual).map_err(uia)? {
            return Err(failed("the requested control did not receive focus"));
        }
        target
    } else if args.get("window").is_some() {
        let window = find_window(automation, args)?;
        focus_element(&window)?;
        focused_control(automation, &window)?
    } else {
        automation.get_focused_element().map_err(uia)?
    };
    element.send_text(text, 10).map_err(uia)?;
    Ok(format!("typed {} characters", text.chars().count()))
}

fn keys(automation: &UIAutomation, args: &Value) -> Result<String, ToolError> {
    let keys = args
        .get("keys")
        .and_then(Value::as_str)
        .filter(|keys| !keys.trim().is_empty())
        .ok_or_else(|| failed("keys must be a non-empty string such as {ctrl}s or {enter}"))?;
    let root = automation.get_root_element().map_err(uia)?;
    root.send_keys(keys, 10).map_err(uia)?;
    Ok(format!("sent keys {keys}"))
}

fn focus(automation: &UIAutomation, args: &Value) -> Result<String, ToolError> {
    let window = find_window(automation, args)?;
    let title = window.get_name().unwrap_or_default();
    let handle = window.get_native_window_handle().map_err(uia)?;
    bh_wininput::foreground(isize::from(handle)).map_err(failed)?;
    Ok(format!("focused \"{title}\" with SetForegroundWindow"))
}

fn scroll(automation: &UIAutomation, args: &Value) -> Result<String, ToolError> {
    let direction = args
        .get("direction")
        .and_then(Value::as_str)
        .unwrap_or("down");
    let amount = number(args, "amount").unwrap_or(1).clamp(1, 10);
    let key = if direction == "up" {
        "{PageUp}"
    } else {
        "{PageDown}"
    };
    let root = automation.get_root_element().map_err(uia)?;
    for _ in 0..amount {
        root.send_keys(key, 0).map_err(uia)?;
    }
    Ok(format!("scrolled {direction} {amount} page(s)"))
}

fn wait_for(
    automation: &UIAutomation,
    args: &Value,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, ToolError> {
    let timeout = Duration::from_millis(number(args, "timeout_ms").unwrap_or(10_000).min(60_000));
    let wanted = args
        .get("window")
        .and_then(Value::as_str)
        .or_else(|| args.get("name").and_then(Value::as_str))
        .unwrap_or_default()
        .to_lowercase();
    if wanted.is_empty() {
        return Err(failed("window or name must be set"));
    }
    let lookup = serde_json::json!({ "window": wanted });
    let started = Instant::now();
    while started.elapsed() < timeout {
        if cancel.is_cancelled() {
            return Err(ToolError::new(
                bh_types::ErrorCode::Cancelled,
                "the wait was stopped",
            ));
        }
        if find_window(automation, &lookup).is_ok() {
            return Ok(format!(
                "found \"{wanted}\" after {} ms",
                started.elapsed().as_millis()
            ));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(failed(format!(
        "\"{wanted}\" did not appear within {} ms",
        timeout.as_millis()
    )))
}

fn find_window(automation: &UIAutomation, args: &Value) -> Result<UIElement, ToolError> {
    let wanted = args
        .get("window")
        .and_then(Value::as_str)
        .or_else(|| args.get("title").and_then(Value::as_str))
        .unwrap_or_default()
        .to_lowercase();
    if args.get("window").is_some() && wanted.trim().is_empty() {
        return Err(failed("window must contain a window title"));
    }
    let root = automation.get_root_element().map_err(uia)?;
    let walker = automation.get_control_view_walker().map_err(uia)?;
    let mut child = walker.get_first_child(&root).ok();
    while let Some(window) = child {
        let title = window.get_name().unwrap_or_default();
        if wanted.is_empty() || title.to_lowercase().contains(&wanted) {
            return Ok(window);
        }
        child = walker.get_next_sibling(&window).ok();
    }
    Err(failed(if wanted.is_empty() {
        "no window was found".to_owned()
    } else {
        format!("no window title contains \"{wanted}\"")
    }))
}

fn find_target(automation: &UIAutomation, args: &Value) -> Result<UIElement, ToolError> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    let id = args
        .get("automation_id")
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    if name.is_none() && id.is_none() {
        return Err(failed("give name, automation_id or x and y"));
    }
    let window = if args.get("window").is_some() {
        find_window(automation, args)?
    } else {
        find_window(automation, args).or_else(|_| automation.get_focused_element().map_err(uia))?
    };
    let walker = automation.get_control_view_walker().map_err(uia)?;
    let depth = depth(args).min(MAX_DEPTH);
    let mut nodes = 0;
    find(
        &walker,
        &window,
        0,
        depth,
        &mut nodes,
        name.as_deref(),
        id.as_deref(),
    )
    .ok_or_else(|| failed("no matching control was found"))
}

#[allow(clippy::too_many_arguments)]
fn find(
    walker: &UITreeWalker,
    element: &UIElement,
    level: usize,
    max: usize,
    nodes: &mut usize,
    name: Option<&str>,
    id: Option<&str>,
) -> Option<UIElement> {
    if level > max || *nodes >= MAX_NODES {
        return None;
    }
    let mut child = walker.get_first_child(element).ok();
    while let Some(current) = child {
        if *nodes >= MAX_NODES {
            break;
        }
        *nodes += 1;
        let matches_name = name.is_none_or(|name| {
            current
                .get_name()
                .is_ok_and(|value| value.to_lowercase().contains(name))
        });
        let matches_id = id.is_none_or(|id| {
            current
                .get_automation_id()
                .is_ok_and(|value| value.to_lowercase().contains(id))
        });
        if matches_name && matches_id {
            return Some(current);
        }
        if let Some(found) = find(walker, &current, level + 1, max, nodes, name, id) {
            return Some(found);
        }
        child = walker.get_next_sibling(&current).ok();
    }
    None
}

fn collect(
    walker: &UITreeWalker,
    element: &UIElement,
    level: usize,
    depth: usize,
    nodes: &mut usize,
    out: &mut String,
) {
    if level > depth || *nodes >= MAX_NODES {
        return;
    }
    let mut child = walker.get_first_child(element).ok();
    while let Some(current) = child {
        if *nodes >= MAX_NODES {
            break;
        }
        *nodes += 1;
        let name = current.get_name().unwrap_or_default();
        let id = current.get_automation_id().unwrap_or_default();
        let kind = format!(
            "{:?}",
            current.get_localized_control_type().unwrap_or_default()
        );
        if !name.trim().is_empty() || !id.trim().is_empty() {
            let _ = writeln!(
                out,
                "{}{kind}: {name}{}{}",
                "  ".repeat(level),
                if id.is_empty() {
                    String::new()
                } else {
                    format!(" [#{id}]")
                },
                if current.is_enabled().unwrap_or(false) {
                    String::new()
                } else {
                    " (disabled)".to_owned()
                }
            );
        }
        collect(walker, &current, level + 1, depth, nodes, out);
        child = walker.get_next_sibling(&current).ok();
    }
}

fn depth(args: &Value) -> usize {
    usize::try_from(
        number(args, "depth")
            .unwrap_or(3)
            .clamp(1, u64::try_from(MAX_DEPTH).unwrap_or(6)),
    )
    .unwrap_or(3)
}

fn number(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(crate::lenient_u64)
}

#[allow(clippy::needless_pass_by_value)]
fn uia(error: uiautomation::Error) -> ToolError {
    failed(format!("UI Automation failed: {error}"))
}

fn failed(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolFailed, message)
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    #[ignore = "reads the real desktop"]
    fn windows_are_listed() {
        let output = super::run(
            "computer-test",
            "computer_windows",
            &serde_json::json!({}),
            &tokio_util::sync::CancellationToken::new(),
        )
        .unwrap();
        assert_ne!(output, "");
    }
}
