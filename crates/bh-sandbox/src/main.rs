use sha2 as _;
#[cfg(windows)]
use windows as _;

fn main() -> std::process::ExitCode {
    let args = std::env::args_os().skip(2);
    match bh_sandbox::Plan::from_args(args).and_then(|plan| bh_sandbox::run(&plan)) {
        Ok(code) => std::process::exit(code.cast_signed()),
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
