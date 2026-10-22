//! One bounded request per process; no files, window, network, or rasterization.

use std::io::{self, Read, Write};

fn main() {
    if let Err(error) = run() {
        eprintln!("ev-validate: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut input = Vec::new();
    io::stdin()
        .take((ev_validate::MAX_REQUEST + 1) as u64)
        .read_to_end(&mut input)
        .map_err(|error| format!("read request: {error}"))?;
    if input.len() > ev_validate::MAX_REQUEST {
        return Err("visual validation request exceeds 4 MiB".into());
    }
    let request =
        serde_json::from_slice(&input).map_err(|error| format!("invalid request: {error}"))?;
    let response = ev_validate::check(&request)?;
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &response)
        .map_err(|error| format!("write response: {error}"))?;
    stdout
        .write_all(b"\n")
        .map_err(|error| format!("write response: {error}"))
}
