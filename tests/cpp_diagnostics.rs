// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(unix)]

use build_wrapper::{BuildCommands, BuildConfig, BuildSystem, CommandSpec, RunReport};
use std::os::unix::fs::PermissionsExt;
use build_wrapper::diagnostics::{DependencyScope, DiagnosticLanguage};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[test]
fn compiler_diagnostics_from_any_backend_are_single_json_even_with_erroronly() {
    let dir = Fixture(std::env::temp_dir().join(format!("wrapper-cpp-diagnostics-{}", std::process::id())));
    fs::create_dir_all(dir.0.join("build")).unwrap();
    fs::create_dir_all(dir.0.join("include")).unwrap();
    let root = dir.0.canonicalize().unwrap();
    fs::write(root.join("main.c"), "").unwrap();
    fs::write(root.join("include/one header.h"), "extern int missing_symbol;\n").unwrap();
    fs::write(root.join("include/two.h"), "").unwrap();
    fs::write(root.join("build/file.d"), "file.o: ../main.c ../include/one\\ header.h ../include/two.h\n").unwrap();
    // Use each built-in backend's actual build command, substituting only
    // the executable with a deterministic test double. No toolchain launches
    // or backend-specific diagnostic flags are required.
    fs::create_dir_all(root.join("conf")).unwrap();
    fs::write(root.join("conf/local.conf"), "").unwrap();
    fs::write(root.join("conf/bblayers.conf"), "").unwrap();
    fs::write(root.join("conanfile.py"), "").unwrap();
    fs::create_dir_all(root.join("tools")).unwrap();
    for backend in ["meson", "cmake", "conan", "make", "just", "bitbake", "maven", "cargo", "lake", "custom"] {
        let config = root.join("commands.json");
        let body = format!(r#"echo {backend} >> calls
printf 'ninja: Entering directory `%s/build\047\n' "$PWD"
printf '\033[31m%s\033[0m\n' "../main.c:4:2: error: use of undeclared identifier 'missing_symbol'"
printf '../main.c:4:2: note: additional detail\n'
printf 'native stderr\n' >&2
exit 9"#);
        let mut build = if let Some(system) = BuildSystem::parse(backend) {
            let target = if system == BuildSystem::Bitbake { root.clone() } else { root.join("build") };
            let mut config = BuildConfig::new(root.clone(), target);
            if system == BuildSystem::Bitbake {
                config.build_targets.push("image".into());
            }
            system.commands_with_config(&config).unwrap().build.unwrap()
        } else {
            CommandSpec::new("custom")
        };
        let executable = root.join("tools").join(&build.program);
        fs::write(&executable, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        build.program = executable.to_string_lossy().into_owned();
        let commands = BuildCommands { build: Some(build), ..Default::default() };
        fs::write(&config, serde_json::to_vec(&commands).unwrap()).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&root)
            .args(["--json", "--erroronly", "--debug", "--commands"])
            .arg(&config).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 1);
        let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
        let failure = report.first_failure().unwrap();
        assert!(failure.stdout.is_empty());
        assert_eq!(failure.stderr, "native stderr\n");
        assert_eq!(failure.diagnostics.len(), 1);
        let diagnostic = &failure.diagnostics[0];
        assert_eq!(diagnostic.language, DiagnosticLanguage::C);
        assert_eq!(diagnostic.file, Some(root.join("main.c")));
        assert_eq!(diagnostic.line, Some(4));
        assert_eq!(diagnostic.column, Some(2));
        assert_eq!(diagnostic.children.len(), 1);
        assert_eq!(diagnostic.backtrace.len(), 1);
        assert_eq!(diagnostic.backtrace[0].file, Some(root.join("main.c")));
        assert_eq!(diagnostic.symbols.len(), 1);
        assert_eq!(diagnostic.symbols[0].name, "missing_symbol");
        assert_eq!(diagnostic.symbols[0].candidate_files, vec![root.join("include/one header.h")]);
        assert_eq!(diagnostic.dependencies.scope, DependencyScope::CompilationUnit);
        assert_eq!(diagnostic.dependencies.transitive, vec![root.join("include/one header.h"), root.join("include/two.h")]);
        assert!(!diagnostic.dependencies.complete);
    }
    assert_eq!(fs::read_to_string(root.join("calls")).unwrap().lines().count(), 10);
}

#[test]
fn json_configuration_errors_are_documents_not_stderr() {
    let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
        .args(["--json", "--invalid-option"])
        .output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stderr.is_empty(), "{output:?}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["success"], false);
    assert!(value["error"].as_str().unwrap().contains("invalid-option"));
}

#[test]
fn linker_symbol_candidates_do_not_replace_actual_error_location() {
    let dir = Fixture(std::env::temp_dir().join(format!("wrapper-linker-symbol-{}", std::process::id())));
    fs::create_dir_all(&dir.0).unwrap();
    let root = dir.0.canonicalize().unwrap();
    fs::write(root.join("main.cpp"), "int main() { return 0; }").unwrap();
    fs::write(root.join("method.cpp"), "namespace demo { int method() { return 1; } }").unwrap();
    let commands = BuildCommands {
        build: Some(CommandSpec::new("sh").args(["-c", r#"printf '%s\n' "main.cpp:(.text+0x1): undefined reference to \`demo::method()'" >&2; exit 1"#])),
        ..Default::default()
    };
    let report = build_wrapper::BltRunner::new(&root, commands).run().unwrap();
    let diagnostic = &report.first_failure().unwrap().diagnostics[0];
    assert_eq!(diagnostic.compiler, "linker");
    assert_eq!(diagnostic.file, Some(root.join("main.cpp")));
    assert_eq!(diagnostic.line, None);
    assert_eq!(diagnostic.symbols[0].name, "demo::method");
    assert_eq!(diagnostic.symbols[0].candidate_files, vec![root.join("method.cpp")]);
    assert_eq!(diagnostic.dependencies.scope, DependencyScope::Unavailable);
}

#[test]
fn java_diagnostics_from_maven_and_meson_are_single_json_with_symbols() {
    let dir = Fixture(std::env::temp_dir().join(format!("wrapper-java-diagnostics-{}", std::process::id())));
    fs::create_dir_all(dir.0.join("build")).unwrap();
    fs::create_dir_all(dir.0.join("src")).unwrap();
    fs::create_dir_all(dir.0.join("custom")).unwrap();
    let root = dir.0.canonicalize().unwrap();
    fs::write(root.join("src/Main.java"), "package app; import demo.Wanted; class Main { Wanted value; }").unwrap();
    fs::write(root.join("custom/Wanted.java"), "package demo; class Wanted {}").unwrap();
    let config = root.join("commands.json");
    for (backend, body) in [
        ("maven", r#"printf '%s\n' '[ERROR] src/Main.java:[3,7] cannot find symbol' '[ERROR]   symbol: class Wanted' '[ERROR]   location: class Main' '[ERROR] src/Main.java:[3,7] cannot find symbol' '[ERROR]   symbol: class Wanted'"#),
        ("meson", r#"printf 'ninja: Entering directory `%s/build\047\n' "$PWD"
printf '%s\n' '../src/Main.java:3: error: cannot find symbol' '      Wanted value;' '      ^' '  symbol: class Wanted' '  location: class Main' >&2"#),
    ] {
        let system = BuildSystem::parse(backend).unwrap();
        let config_build = BuildConfig::new(root.clone(), root.join("build"));
        let mut build = system.commands_with_config(&config_build).unwrap().build.unwrap();
        let executable = root.join(backend);
        fs::write(&executable, format!("#!/bin/sh\necho {backend} >> calls\n{body}\nexit 1\n")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        build.program = executable.to_string_lossy().into_owned();
        let commands = BuildCommands { build: Some(build), ..Default::default() };
        fs::write(&config, serde_json::to_vec(&commands).unwrap()).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&root)
            .args(["--json", "--erroronly", "--commands"])
            .arg(&config).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 1);
        let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
        let failure = report.first_failure().unwrap();
        assert!(failure.stdout.is_empty());
        assert_eq!(failure.diagnostics.len(), 1, "{backend}");
        let diagnostic = &failure.diagnostics[0];
        assert_eq!(diagnostic.language, DiagnosticLanguage::Java);
        assert_eq!(diagnostic.file, Some(root.join("src/Main.java")));
        assert_eq!(diagnostic.line, Some(3));
        assert_eq!(diagnostic.column, Some(7));
        assert_eq!(diagnostic.backtrace.len(), 2);
        assert!(diagnostic.backtrace.iter().all(|frame| frame.file.is_none()));
        assert_eq!(diagnostic.symbols[0].name, "Wanted");
        assert_eq!(diagnostic.symbols[0].candidate_files, vec![root.join("custom/Wanted.java")]);
        assert_eq!(diagnostic.dependencies.scope, DependencyScope::File);
        assert_eq!(diagnostic.dependencies.direct, vec![root.join("custom/Wanted.java")]);
        assert_eq!(diagnostic.dependencies.transitive, vec![root.join("custom/Wanted.java")]);
        assert!(!diagnostic.dependencies.complete);
    }
    assert_eq!(fs::read_to_string(root.join("calls")).unwrap(), "maven\nmeson\n");
}
