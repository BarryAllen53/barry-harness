use std::{path::Path, time::Duration};

use bh_types::ErrorCode;
use serde_json::Value;

use super::{ToolContext, ToolError, cancelled, count, failed, invalid};
use crate::exec::Captured;

pub(super) const QUICK: u64 = 120;

pub(super) async fn capture(
    context: &ToolContext<'_>,
    program: &str,
    args: &[String],
    seconds: u64,
) -> Result<Captured, ToolError> {
    capture_in(context, context.root, program, args, seconds).await
}

pub(super) async fn capture_in(
    context: &ToolContext<'_>,
    folder: &Path,
    program: &str,
    args: &[String],
    seconds: u64,
) -> Result<Captured, ToolError> {
    crate::exec::run_in(
        context,
        folder,
        program,
        args,
        &[("NO_COLOR", "1"), ("GH_PROMPT_DISABLED", "1")],
        Duration::from_secs(seconds),
    )
    .await
    .map_err(|failure| match failure {
        crate::exec::Failure::Start(message) => {
            failed(format!("{program} could not be started: {message}"))
        }
        crate::exec::Failure::Stopped => cancelled(),
        crate::exec::Failure::TimedOut => ToolError::new(
            ErrorCode::ToolTimeout,
            format!("{program} ran longer than {seconds} seconds and was stopped"),
        ),
    })
}

pub(super) async fn text(
    context: &ToolContext<'_>,
    program: &str,
    args: &[String],
    seconds: u64,
) -> Result<String, ToolError> {
    let found = capture(context, program, args, seconds).await?;
    if found.code == Some(0) {
        return Ok(found.text);
    }
    Err(failed(format!(
        "{program} ended with exit code {}\n{}",
        found.code.unwrap_or(-1),
        crate::plain_terminal_text(found.text.trim())
    )))
}

pub(super) fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

pub(super) fn seconds(args: &Value, default: usize, most: usize) -> Result<u64, ToolError> {
    Ok(count(args, "seconds", default)?.clamp(1, most) as u64)
}

pub(super) fn plain_name(value: &str, what: &str) -> Result<String, ToolError> {
    let name = value.trim();
    let fits = !name.is_empty()
        && !name.starts_with('-')
        && !name.chars().any(|c| c.is_control() || c.is_whitespace());
    if fits {
        Ok(name.to_owned())
    } else {
        Err(invalid(format!("{value:?} is not a usable {what}")))
    }
}

pub(super) fn last_lines(text: &str, most: usize) -> String {
    let text = crate::plain_terminal_text(text);
    let lines: Vec<&str> = text.lines().collect();
    let skipped = lines.len().saturating_sub(most);
    let shown = lines[skipped..].join("\n");
    if skipped > 0 {
        format!("… {skipped} earlier lines\n{shown}")
    } else {
        shown
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_that_look_like_options_are_refused() {
        assert!(super::plain_name("web-1", "container").is_ok());
        for wrong in ["", "-rm", "a b", "a\nb"] {
            assert!(super::plain_name(wrong, "container").is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn only_the_end_of_a_long_output_is_kept() {
        assert_eq!(super::last_lines("a\nb\nc", 2), "… 1 earlier lines\nb\nc");
        assert_eq!(super::last_lines("a\nb", 2), "a\nb");
    }
}
