// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

mod args;
mod cache_control;
mod maintenance;
mod orchestrate;
mod pipeline;
mod plan;
pub mod progress;
mod recursive;
mod report;

use crate::MuxSystem;

/// CLI entry point; the binary owns the process exit code.
pub fn run_cli() -> i32 {
    progress::init();
    let mut clipboard = None;
    let mut code = match orchestrate::run(&mut clipboard) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(err) => {
            eprintln!("{err}");
            2
        }
    };
    if let Some(mux) = clipboard {
        let result = mux
            .or_else(MuxSystem::detect)
            .ok_or_else(|| {
                "no active multiplexer detected; use --mux-system to select one".to_owned()
            })
            .and_then(MuxSystem::capture)
            .and_then(|text| crate::clipboard::copy(&text));
        if let Err(err) = result {
            eprintln!("clipboard: {err}");
            if code == 0 {
                code = 2;
            }
        }
    }
    code
}
