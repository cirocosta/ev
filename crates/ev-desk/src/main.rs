//! ev's desktop viewer. See docs/ev-desk/README.md.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match ev_desk::cli::parse(&args) {
        Ok(_) => {
            eprintln!("ev-desk: the window is not built yet");
            ExitCode::from(2)
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
