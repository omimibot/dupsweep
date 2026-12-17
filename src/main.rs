//! Command-line entry point.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
fn main() -> std::process::ExitCode {
    match dupsweep::cli::run(std::env::args_os().skip(1)) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dupsweep: {e}");
            std::process::ExitCode::from(2)
        }
    }
}
