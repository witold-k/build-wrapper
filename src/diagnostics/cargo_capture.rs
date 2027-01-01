// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Cargo execution-copy policy; no diagnostic parsing.
use crate::CommandSpec;
use std::path::Path;

fn is_cargo(program: &str) -> bool {
    matches!(
        Path::new(program)
            .file_name()
            .and_then(|name| name.to_str()),
        Some("cargo" | "cargo.exe")
    )
}

/// Change only the execution copy, after validation-cache lookup. Cargo's
/// install subcommand does not support this option. Never add a new command.
pub(crate) fn json_command(command: &CommandSpec) -> Option<CommandSpec> {
    let args = &command.args;
    let (program, start) = crate::environment::native_command(command);
    if !is_cargo(program) {
        return None;
    }
    let subcommand = args.get(start)?;
    if !matches!(
        subcommand.as_str(),
        "build" | "check" | "clippy" | "test" | "rustc"
    ) {
        return None;
    }
    let end = args[start..]
        .iter()
        .position(|arg| arg == "--")
        .map_or(args.len(), |index| start + index);
    let mut execution = command.clone();
    for (index, arg) in args[start..end].iter().enumerate() {
        let format = if arg == "--message-format" {
            args.get(start + index + 1).map(String::as_str)?
        } else if let Some(format) = arg.strip_prefix("--message-format=") {
            format
        } else {
            continue;
        };
        // Respect explicitly configured formats rather than overriding them.
        return format
            .split(',')
            .any(|value| value == "json" || value.starts_with("json-"))
            .then_some(execution);
    }
    execution.args.insert(end, "--message-format=json".into());
    Some(execution)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_supported_cargo_commands_are_adjusted() {
        let original = CommandSpec::new("cargo").args(["test", "--release", "--", "--nocapture"]);
        let effective = json_command(&original).unwrap();
        assert_eq!(original.args, ["test", "--release", "--", "--nocapture"]);
        assert_eq!(
            effective.args,
            [
                "test",
                "--release",
                "--message-format=json",
                "--",
                "--nocapture"
            ]
        );
        let pixi = CommandSpec::new("/custom/pixi").args([
            "run",
            "--manifest-path",
            "/tmp/pixi.toml",
            "--executable",
            "--environment",
            "dev",
            "--",
            "cargo",
            "clippy",
            "--release",
        ]);
        assert_eq!(
            json_command(&pixi).unwrap().args.last().unwrap(),
            "--message-format=json"
        );
        for engine in ["docker", "podman"] {
            let wrapped = CommandSpec::new(engine).args([
                "exec",
                "--interactive",
                "--workdir",
                "/project",
                "--user",
                "1000:1000",
                "--env",
                "MODE=dev",
                "--",
                "container-id",
                "cargo",
                "test",
                "--",
                "--nocapture",
            ]);
            let adjusted = json_command(&wrapped).unwrap();
            let mut expected = wrapped.args.clone();
            expected.insert(expected.len() - 2, "--message-format=json".into());
            assert_eq!(adjusted.args, expected);
            assert_eq!(wrapped.args.last().unwrap(), "--nocapture");
        }
        for args in [
            vec!["install", "--path", "."],
            vec!["metadata", "--format-version=1"],
            vec!["build", "--message-format=human"],
            vec!["test", "--message-format", "short"],
        ] {
            assert!(json_command(&CommandSpec::new("cargo").args(args)).is_none());
        }
        let explicit = CommandSpec::new("cargo").args(["check", "--message-format=json"]);
        assert_eq!(json_command(&explicit).unwrap(), explicit);
        assert!(json_command(&CommandSpec::new("other").args(["build"])).is_none());
    }
}
