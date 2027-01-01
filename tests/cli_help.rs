// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use std::process::Command;

#[test]
fn help_displays_the_crate_version_without_running_the_pipeline() {
    for flag in ["--help", "-h"] {
        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .args(["--update", flag])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.starts_with(concat!(
            "build-wrapper ",
            env!("CARGO_PKG_VERSION"),
            " - Build, lint and test projects"
        )));
        assert!(stdout.contains("Copyright (c) 2026 Witold Kaminski"));
        assert!(stdout.contains("License: Apache-2.0"));
        assert!(stdout.contains("USAGE:"));
        assert!(stdout.contains("--install"));
        assert!(stdout.contains("--no-cache"));
    }
}
