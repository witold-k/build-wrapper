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
