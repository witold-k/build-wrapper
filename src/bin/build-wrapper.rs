// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

fn main() {
    let code = build_wrapper::cli::run_cli();
    if code != 0 {
        std::process::exit(code);
    }
}
