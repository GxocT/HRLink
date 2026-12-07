//! Re-render the HTML report of an already-finalized session from its JSON record,
//! using the current generator code. Useful when the report layout changes after the
//! session was recorded: the JSON is the source of truth, the HTML is derived.
//!
//! Not part of the app. Build with `cargo build --release --example regen_report` and
//! run `target\release\examples\regen_report.exe <record.json> <out.html>`.

#![allow(clippy::print_stdout)]

use std::process::ExitCode;

use hrlink::session_tools::{SessionRecord, render_session_html};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(json_path), Some(out_path)) = (args.next(), args.next()) else {
        eprintln!("usage: regen_report.exe <record.json> <out.html>");
        return ExitCode::FAILURE;
    };

    let record = match load(&json_path) {
        Ok(record) => record,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let html = render_session_html(&record);
    if let Err(error) = std::fs::write(&out_path, html) {
        eprintln!("cannot write {out_path}: {error}");
        return ExitCode::FAILURE;
    }
    println!("rendered {out_path} from {json_path}");
    ExitCode::SUCCESS
}

fn load(json_path: &str) -> Result<SessionRecord, String> {
    let text =
        std::fs::read_to_string(json_path).map_err(|e| format!("cannot read {json_path}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("cannot parse {json_path}: {e}"))
}
