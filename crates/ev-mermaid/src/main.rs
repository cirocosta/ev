use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use ev_mermaid::{FixedWidth, source::MAX_SOURCE_BYTES};

const HELP: &str = "ev-mermaid: Mermaid diagrams without a browser

Usage:
  ev-mermaid validate FILE...
  ev-mermaid convert INPUT OUTPUT.svg
  ev-mermaid --help
  ev-mermaid --version

Use - for stdin or stdout. Inputs are standalone Mermaid source, not Markdown.
Validation checks acceptance by ev's parser, not full upstream Mermaid syntax.
Conversion writes SVG in ev's dark palette, with approximate text measurement.
Existing output files are overwritten only after successful rendering.
Exit codes: 0 success, 1 input/parse/output error, 2 usage error.
";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.split_first() {
        Some((cmd, rest)) if cmd == "validate" && !rest.is_empty() => validate(rest),
        Some((cmd, rest)) if cmd == "convert" && rest.len() == 2 => convert(&rest[0], &rest[1]),
        Some((cmd, [])) if cmd == "--help" || cmd == "-h" => print_output(HELP),
        Some((cmd, [])) if cmd == "--version" => {
            print_output(concat!("ev-mermaid ", env!("CARGO_PKG_VERSION"), "\n"))
        }
        _ => {
            eprintln!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn print_output(text: &str) -> ExitCode {
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("stdout: {err}");
            ExitCode::FAILURE
        }
    }
}

fn read_source(path: &OsStr) -> Result<String, String> {
    if path == "-" {
        read_bounded(io::stdin().lock())
    } else {
        let file = File::open(path).map_err(|err| err.to_string())?;
        read_bounded(file)
    }
}

fn read_bounded(reader: impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "the diagram is longer than {MAX_SOURCE_BYTES} bytes"
        ));
    }
    String::from_utf8(bytes).map_err(|err| format!("input must be UTF-8: {err}"))
}

fn validate(paths: &[OsString]) -> ExitCode {
    if paths.iter().filter(|path| *path == "-").count() > 1 {
        eprintln!("stdin (-) can be read only once");
        return ExitCode::from(2);
    }
    let mut failed = false;
    for path in paths {
        let result = read_source(path)
            .and_then(|source| ev_mermaid::parse(&source).map_err(|err| err.to_string()));
        match result {
            Ok(_) => eprintln!("{}: accepted by ev's parser", Path::new(path).display()),
            Err(err) => {
                eprintln!("{}: {err}", Path::new(path).display());
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn convert(input: &OsStr, output: &OsStr) -> ExitCode {
    if output != "-" && Path::new(output).extension() != Some(OsStr::new("svg")) {
        eprintln!("output must have a .svg extension; use - for stdout");
        return ExitCode::from(2);
    }
    match render(input) {
        Ok(svg) if output == "-" => print_output(&svg),
        Ok(svg) => match std::fs::write(output, svg) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{}: {err}", Path::new(output).display());
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("{}: {err}", Path::new(input).display());
            ExitCode::FAILURE
        }
    }
}

fn render(path: &OsStr) -> Result<String, String> {
    let source = read_source(path)?;
    let scene = ev_mermaid::render(&source, &FixedWidth(0.56)).map_err(|err| err.to_string())?;
    Ok(ev_mermaid::svg(&scene))
}
