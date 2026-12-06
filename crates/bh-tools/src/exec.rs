use std::{path::Path, time::Duration};

use crate::{ToolContext, supervise};

pub(crate) struct Captured {
    pub code: Option<i32>,
    pub text: String,
}

pub(crate) enum Failure {
    Start(String),
    Stopped,
    TimedOut,
}

pub(crate) async fn run(
    context: &ToolContext<'_>,
    program: &str,
    args: &[String],
    env: &[(&str, &str)],
    deadline: Duration,
) -> Result<Captured, Failure> {
    run_in(context, context.root, program, args, env, deadline).await
}

pub(crate) async fn run_in(
    context: &ToolContext<'_>,
    directory: &Path,
    program: &str,
    args: &[String],
    env: &[(&str, &str)],
    deadline: Duration,
) -> Result<Captured, Failure> {
    let mut spec = supervise::Spec::new(program, directory.to_path_buf(), deadline);
    spec.args = args.to_vec();
    spec.env = env
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    let sink = context.output;
    let mut stdout = String::new();
    let mut stderr = String::new();
    let (finished, output) = supervise::run(
        &spec,
        &context.cancel,
        |stream, text| {
            match stream {
                supervise::Stream::Stdout => stdout.push_str(text),
                supervise::Stream::Stderr => stderr.push_str(text),
            }
            if let Some(sink) = sink {
                sink.output(stream, text);
            }
        },
        None,
    )
    .await
    .map_err(|error| Failure::Start(error.message))?;
    if let Some(sink) = sink {
        sink.exit(output.code, output.duration, output.truncated);
    }
    match finished {
        supervise::Finished::Cancelled => return Err(Failure::Stopped),
        supervise::Finished::TimedOut => return Err(Failure::TimedOut),
        supervise::Finished::Exited => {}
    }
    stdout.push_str(&stderr);
    Ok(Captured {
        code: output.code,
        text: stdout,
    })
}
