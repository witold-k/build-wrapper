// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Command-line orchestration and optional convenience integrations.

mod args;
mod cache_control;
mod maintenance;
pub mod mux;
mod orchestrate;
mod pipeline;
mod plan;
pub use crate::progress;
mod recursive;
mod report;
pub mod vc;

use mux::mux_system::MuxSystem;

/// CLI entry point; the binary owns the process exit code.
pub fn run_cli() -> i32 {
    progress::init();
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let parsed = args::Options::parse(arguments.iter().cloned());
    let json = match &parsed {
        Ok(Some(options)) => options.json(),
        _ => arguments
            .iter()
            .take_while(|arg| *arg != "--")
            .any(|arg| arg == "--json"),
    };
    if json {
        progress::begin_json();
    }
    let mut clipboard = None;
    let result = match parsed {
        Ok(Some(options)) => orchestrate::run(options, &mut clipboard),
        Ok(None) => {
            if json {
                report::print_json(&serde_json::json!({"help": args::usage()})).map(|_| true)
            } else {
                print!("{}", args::usage());
                Ok(true)
            }
        }
        Err(err) => Err(err),
    };
    let mut error = None;
    let mut code = match result {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(err) => {
            if json {
                error = Some(err);
            } else {
                eprintln!("{err}");
            }
            2
        }
    };
    let mut clipboard_error = None;
    if let Some(mux) = clipboard {
        let result = mux
            .or_else(MuxSystem::detect)
            .ok_or_else(|| {
                "no active multiplexer detected; use --mux-system to select one".to_owned()
            })
            .and_then(|mux| {
                let text = mux.capture()?;
                let backend = mux::clipboard::copy_with_backend(&text)?;
                Ok((mux, backend, text.len()))
            });
        match result {
            Ok((mux, backend, bytes)) => {
                if !json {
                    progress::emit(format_args!(
                        "Clipboard: Copied {bytes} bytes from {} via {backend}",
                        mux.capture_command().program
                    ));
                }
            }
            Err(err) => {
                if json {
                    clipboard_error = Some(err);
                } else {
                    eprintln!("clipboard: {err}");
                }
                if code == 0 {
                    code = 2;
                }
            }
        }
    }
    if json {
        let mut document =
            report::take_json().unwrap_or_else(|| serde_json::json!({"success": code == 0}));
        if let Some(err) = error {
            document["error"] = serde_json::Value::String(err);
            document["success"] = false.into();
        }
        if let Some(err) = clipboard_error {
            document["clipboard_error"] = serde_json::Value::String(err);
            document["success"] = false.into();
        }
        let debug = progress::take_json();
        if !debug.is_empty() {
            document["debug"] = debug.into();
        }
        println!(
            "{}",
            serde_json::to_string(&document).expect("JSON value serializes")
        );
    }
    code
}
