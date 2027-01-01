// SPDX-License-Identifier: Apache-2.0
use std::{
    fs,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn recursive_builds_nested_projects_and_reports_failures() {
    let root = std::env::temp_dir().join(format!(
        "build-wrapper-recursive-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    for (name, recipe) in [
        ("a", "all:\n\t@false\n"),
        ("nested/b", "all:\n\t@echo success\n"),
        ("target/ignored", "all:\n\t@false\n"),
    ] {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Makefile"), recipe).unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
        .current_dir(&root)
        .args(["-r", "--json"])
        .output()
        .unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["total"], 2);
    assert_eq!(report["failed"], 1);
    assert_eq!(report["projects"][1]["success"], true);
}

#[test]
fn single_and_recursive_use_the_same_build_and_test_commands() {
    let root = std::env::temp_dir().join(format!(
        "build-wrapper-planning-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
    ));
    let project = root.join("component");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("Makefile"),
        "all:\n\t@echo building\ntest:\n\t@echo testing\n",
    ).unwrap();
    for mode in ["--force", "--test"] {
        let run = |recursive: bool| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
            command
                .current_dir(if recursive { &root } else { &project })
                .args(["--json", "--environment", "native", mode]);
            if recursive {
                command.arg("--recursive");
            }
            let output = command.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            let stages = if recursive {
                &json["projects"][0]["report"]["stages"]
            } else {
                &json["stages"]
            };
            let mut stages = stages.as_array().unwrap().clone();
            for stage in &mut stages {
                stage.as_object_mut().unwrap().remove("duration_ms");
            }
            stages
        };
        assert_eq!(run(false), run(true), "{mode}");
    }
    fs::remove_dir_all(&root).unwrap();
}
