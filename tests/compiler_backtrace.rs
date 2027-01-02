// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(unix)]

use build_wrapper::diagnostics::{DiagnosticFrameKind as Kind, DiagnosticLanguage};
use build_wrapper::{BltRunner, BuildCommands, CommandSpec, RunReport};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "build-wrapper-backtrace-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
    fn file(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    fn run(&self, command: CommandSpec) -> RunReport {
        BltRunner::new(
            &self.0,
            BuildCommands {
                build: Some(command.env("LC_ALL", "C")),
                ..Default::default()
            },
        )
        .run()
        .unwrap()
    }
    fn run_cli(&self, command: CommandSpec) -> RunReport {
        let config = BuildCommands {
            build: Some(command.env("LC_ALL", "C")),
            ..Default::default()
        };
        self.file("commands.json", &serde_json::to_string(&config).unwrap());
        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&self.0)
            .args(["--json", "--erroronly", "--commands", "commands.json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 1);
        let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
        assert!(report.first_failure().unwrap().stdout.is_empty());
        report
    }
    fn output(&self, output: &str) -> RunReport {
        self.file("compiler-output.txt", output);
        self.run(CommandSpec::new("sh").args(["-c", "cat compiler-output.txt >&2; exit 1"]))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn actual_rust_macros_preserve_order_and_distinct_source_files() {
    if !Command::new("cargo")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(
            std::env::var_os("BUILD_WRAPPER_E2E_REQUIRED").is_none(),
            "cargo required"
        );
        eprintln!("SKIP actual Rust: cargo missing");
        return;
    }
    let f = Fixture::new();
    f.file(
        "Cargo.toml",
        "[package]\nname='trace-test'\nversion='0.1.0'\nedition='2024'\n",
    );
    f.file(
        "src/lib.rs",
        "#[macro_use] mod inner;\n#[macro_use] mod outer;\npub fn run() { outer!(); }\n",
    );
    f.file("src/inner.rs", "macro_rules! inner { () => { nope() } }\n");
    f.file(
        "src/outer.rs",
        "macro_rules! outer { () => { inner!() } }\n",
    );
    let report = f.run_cli(CommandSpec::new("cargo").args(["check", "--offline"]));
    let diagnostic = report
        .first_failure()
        .unwrap()
        .diagnostics
        .iter()
        .find(|d| d.code.as_deref() == Some("E0425"))
        .expect("macro error");
    assert_eq!(diagnostic.file, Some(f.0.join("src/inner.rs")));
    let expanded: Vec<_> = diagnostic
        .backtrace
        .iter()
        .filter(|x| x.kind == Kind::MacroExpansion)
        .collect();
    assert_eq!(expanded.len(), 2, "{diagnostic:?}");
    assert_eq!(expanded[0].file, Some(f.0.join("src/outer.rs")));
    assert_eq!(expanded[0].line, Some(1));
    assert_eq!(expanded[1].file, Some(f.0.join("src/lib.rs")));
    assert_eq!(expanded[1].line, Some(3));
    assert!(
        expanded
            .iter()
            .all(|x| x.column.is_some() && x.reported_file.is_some())
    );
    assert!(
        diagnostic
            .backtrace
            .iter()
            .any(|x| x.kind == Kind::MacroDefinition)
    );
    // Older serialized reports remain readable without the new field.
    let mut json = serde_json::to_value(diagnostic).unwrap();
    json.as_object_mut().unwrap().remove("backtrace");
    let old: build_wrapper::diagnostics::Diagnostic = serde_json::from_value(json).unwrap();
    assert!(old.backtrace.is_empty());
}

#[test]
fn actual_gcc_template_backtrace_keeps_include_and_required_from_locations() {
    if !Command::new("g++")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(
            std::env::var_os("BUILD_WRAPPER_E2E_REQUIRED").is_none(),
            "g++ required"
        );
        eprintln!("SKIP actual GCC: g++ missing");
        return;
    }
    let f = Fixture::new();
    f.file(
        "main.cpp",
        "#include \"inner.hpp\"\nint main() { outer(1); }\n",
    );
    f.file("inner.hpp", "template<class T> void inner(T x) { x.missing(); }\ntemplate<class T> void outer(T x) { inner(x); }\n");
    let report = f.run_cli(CommandSpec::new("g++").args(["-fsyntax-only", "main.cpp"]));
    let d = report
        .first_failure()
        .unwrap()
        .diagnostics
        .iter()
        .find(|d| d.severity == "error")
        .expect("GCC error");
    assert_eq!(d.file, Some(f.0.join("inner.hpp")));
    let trace = &d.backtrace;
    assert!(
        trace
            .iter()
            .any(|x| x.kind == Kind::Include && x.file == Some(f.0.join("main.cpp")))
    );
    let required: Vec<_> = trace
        .iter()
        .filter(|x| x.message.starts_with("required from"))
        .collect();
    assert_eq!(required.len(), 2, "{trace:?}");
    assert_eq!(required[0].file, Some(f.0.join("inner.hpp")));
    assert_eq!(required[0].line, Some(2));
    assert_eq!(required[1].file, Some(f.0.join("main.cpp")));
    assert_eq!(required[1].line, Some(2));
    assert!(required.iter().all(|x| x.column.is_some()));
    assert!(
        trace
            .iter()
            .any(|x| x.message.starts_with("In instantiation") && x.line.is_none())
    );
}

#[test]
fn clang_notes_and_gcc_macro_context_preserve_reported_locations() {
    let f = Fixture::new();
    f.file("main.cpp", "");
    f.file("macro.h", "");
    let report = f.output(
        "main.cpp:3:4: error: bad template\nmain.cpp:8:9: note: in instantiation of function template specialization requested here\nmacro.h:7:2: note: expanded from macro 'BAD'\n<scratch space>:1:2: note: expanded from here\nmain.cpp:10: warning: other\nmain.cpp:11: note: ordinary detail\n"
    );
    let d = &report.first_failure().unwrap().diagnostics;
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].children.len(), 3);
    assert_eq!(d[0].backtrace[0].kind, Kind::TemplateInstantiation);
    assert_eq!(d[0].backtrace[0].line, Some(8));
    assert_eq!(d[0].backtrace[1].kind, Kind::MacroExpansion);
    assert_eq!(d[0].backtrace[1].file, Some(f.0.join("macro.h")));
    assert_eq!(
        d[0].backtrace[2].reported_file.as_deref(),
        Some("<scratch space>")
    );
    assert_eq!(d[0].backtrace[2].file, None);
    assert_eq!(d[1].backtrace[0].kind, Kind::RelatedLocation);
    assert_eq!(d[1].backtrace[0].column, None);
}

#[test]
fn compiler_stack_traces_are_not_application_panics_or_exceptions() {
    let f = Fixture::new();
    f.file("demo/Processor.java", "");
    f.file("Main.java", "");
    f.file("compiler.rs", "");
    let report = f.output(
        "[ERROR] An annotation processor threw an uncaught exception.\njava.lang.IllegalStateException: broken\n  at demo.Processor.run(Processor.java:11)\n  at jdk.compiler/com.sun.tools.javac.Main.main(Main.java:9)\n  at demo.Processor.nativeCall(Native Method)\nCaused by: java.lang.Exception: cause\n  at demo.Processor.other(Unknown Source)\n  ... 2 more\n\njava.lang.IllegalStateException: application failure\n  at app.Main.main(Main.java:100)\n\nthread 'rustc' panicked at compiler.rs:3:7:\ncompiler panic\nstack backtrace:\n   0: rustc_driver::run\n      at compiler.rs:10:3\n   1: rustc_driver::main\n\nthread 'app' panicked at src/main.rs:22:6:\nstack backtrace:\n  0: app::main\n"
    );
    let d = &report.first_failure().unwrap().diagnostics;
    assert_eq!(d.len(), 2, "{d:?}");
    let java = d
        .iter()
        .find(|d| d.language == DiagnosticLanguage::Java)
        .unwrap();
    let stack: Vec<_> = java
        .backtrace
        .iter()
        .filter(|x| x.kind == Kind::StackFrame)
        .collect();
    assert_eq!(stack.len(), 4);
    assert_eq!(stack[0].reported_file.as_deref(), Some("Processor.java"));
    assert_eq!(stack[0].file, Some(f.0.join("demo/Processor.java")));
    assert_eq!(stack[0].line, Some(11));
    assert_eq!(stack[0].column, None);
    assert_eq!(stack[1].reported_file.as_deref(), Some("Main.java"));
    assert_eq!(stack[1].file, None);
    assert_eq!(stack[2].reported_file, None);
    assert_eq!(stack[3].line, None);
    assert!(
        java.backtrace
            .iter()
            .any(|x| x.message.starts_with("Caused by:"))
    );
    let rust = d
        .iter()
        .find(|d| d.language == DiagnosticLanguage::Rust)
        .unwrap();
    assert_eq!(rust.file, Some(f.0.join("compiler.rs")));
    assert_eq!(rust.line, Some(3));
    assert_eq!(rust.column, Some(7));
    assert_eq!(rust.backtrace.len(), 2);
    assert_eq!(rust.backtrace[0].file, Some(f.0.join("compiler.rs")));
    assert_eq!(rust.backtrace[0].line, Some(10));
    assert_eq!(rust.backtrace[0].column, Some(3));
    assert_eq!(rust.backtrace[1].reported_file, None);
}

#[test]
fn same_cpp_error_with_distinct_traces_is_not_merged() {
    let f = Fixture::new();
    f.file("main.cpp", "");
    let report = f.output(
        "main.cpp:1:2: error: template error\nmain.cpp:3:4: note: in instantiation requested here\nmain.cpp:1:2: error: template error\nmain.cpp:5:6: note: in instantiation requested here\nmain.cpp:1:2: error: template error\nmain.cpp:3:4: note: in instantiation requested here\n"
    );
    let d = &report.first_failure().unwrap().diagnostics;
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].backtrace[0].line, Some(3));
    assert_eq!(d[1].backtrace[0].line, Some(5));
}

#[test]
fn actual_gcc_c_macro_backtrace_through_cli() {
    if !Command::new("gcc")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(
            std::env::var_os("BUILD_WRAPPER_E2E_REQUIRED").is_none(),
            "gcc required"
        );
        eprintln!("SKIP actual C: gcc missing");
        return;
    }
    let f = Fixture::new();
    f.file(
        "main.c",
        "#include \"bad.h\"\nint main(void) { return BAD; }\n",
    );
    f.file("bad.h", "#define BAD missing_identifier\n");
    let report = f.run_cli(CommandSpec::new("gcc").args(["-fsyntax-only", "main.c"]));
    let diagnostic = report
        .first_failure()
        .unwrap()
        .diagnostics
        .iter()
        .find(|d| d.severity == "error")
        .expect("C macro error");
    assert_eq!(diagnostic.file, Some(f.0.join("bad.h")));
    let frame = diagnostic
        .backtrace
        .iter()
        .find(|f| f.kind == Kind::MacroExpansion)
        .expect("macro expansion note");
    assert_eq!(frame.file, Some(f.0.join("main.c")));
    assert_eq!(frame.line, Some(2));
    assert!(frame.column.is_some());
}

#[test]
fn actual_javac_annotation_processor_stack_through_cli() {
    if !Command::new("javac")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(
            std::env::var_os("BUILD_WRAPPER_E2E_REQUIRED").is_none(),
            "javac required"
        );
        eprintln!("SKIP actual Java: javac missing");
        return;
    }
    let f = Fixture::new();
    f.file(
        "BrokenProcessor.java",
        r#"import java.util.Set;
import javax.annotation.processing.*;
import javax.lang.model.SourceVersion;
import javax.lang.model.element.TypeElement;
@SupportedAnnotationTypes("*")
@SupportedSourceVersion(SourceVersion.RELEASE_8)
public class BrokenProcessor extends AbstractProcessor {
    public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment roundEnv) {
        throw new IllegalStateException("processor failed");
    }
}
"#,
    );
    f.file("Main.java", "public class Main {}\n");
    let setup = Command::new("javac")
        .current_dir(&f.0)
        .args(["-proc:none", "BrokenProcessor.java"])
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");
    let report = f.run_cli(CommandSpec::new("javac").args([
        "-J-Duser.language=en",
        "-J-Duser.country=US",
        "-processorpath",
        ".",
        "-processor",
        "BrokenProcessor",
        "Main.java",
    ]));
    let diagnostic = report
        .first_failure()
        .unwrap()
        .diagnostics
        .iter()
        .find(|d| {
            d.language == DiagnosticLanguage::Java
                && d.backtrace.iter().any(|f| f.kind == Kind::StackFrame)
        })
        .expect("javac processor crash");
    let frame = diagnostic
        .backtrace
        .iter()
        .find(|f| {
            f.kind == Kind::StackFrame && f.reported_file.as_deref() == Some("BrokenProcessor.java")
        })
        .expect("processor stack location");
    assert_eq!(frame.file, Some(f.0.join("BrokenProcessor.java")));
    assert_eq!(frame.line, Some(9));
    assert_eq!(frame.column, None);
}

#[test]
fn unrelated_output_resets_cpp_include_and_note_context() {
    let f = Fixture::new();
    f.file("old.cpp", "");
    f.file("old.hpp", "");
    f.file("other.hpp", "");
    f.file("old.d", "old.o: old.cpp old.hpp\n");
    let report = f.output(
        "In file included from old.cpp:1:\nunrelated output\nother.hpp:3:4: error: invalid\n\
         unrelated output\nold.hpp:5:6: note: independent detail\n\
         In file included from old.cpp:1:\nold.hpp:2:3: error: real include\n\
         2 | something\n  | ^\nold.hpp:8:9: note: related detail\n"
    );
    let diagnostics = &report.first_failure().unwrap().diagnostics;
    assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
    assert_eq!(diagnostics[0].file, Some(f.0.join("other.hpp")));
    assert_eq!(diagnostics[0].locations.len(), 1);
    assert!(diagnostics[0].backtrace.is_empty());
    assert!(diagnostics[0].children.is_empty());
    assert!(diagnostics[0].dependencies.compilation_unit.is_none());
    assert_eq!(diagnostics[1].severity, "note");
    assert_eq!(diagnostics[2].locations.len(), 2);
    assert_eq!(diagnostics[2].backtrace[0].kind, Kind::Include);
    assert_eq!(diagnostics[2].backtrace[0].file, Some(f.0.join("old.cpp")));
    assert_eq!(diagnostics[2].children.len(), 1);
    assert_eq!(diagnostics[2].dependencies.compilation_unit, Some(f.0.join("old.cpp")));
}

#[test]
fn mixed_native_diagnostics_keep_language_specific_enrichment() {
    let f = Fixture::new();
    f.file("main.cpp", "");
    f.file("included.hpp", "void missing();\n");
    f.file("native.d", "main.o: main.cpp included.hpp\n");
    f.file("demo/Main.java", "package demo; import demo.Helper; class Main {}\n");
    f.file("demo/Helper.java", "package demo; class Helper {}\n");
    let report = f.output(
        "main.cpp:3:4: error: 'missing' was not declared in this scope\n\
         demo/Main.java:6: error: cannot find symbol\n  symbol: class Helper\n"
    );
    let diagnostics = &report.first_failure().unwrap().diagnostics;
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    let cpp = &diagnostics[0];
    assert_eq!(cpp.language, DiagnosticLanguage::Cpp);
    assert_eq!(cpp.dependencies.compilation_unit, Some(f.0.join("main.cpp")));
    assert_eq!(cpp.symbols[0].candidate_files, vec![f.0.join("included.hpp")]);
    let java = &diagnostics[1];
    assert_eq!(java.language, DiagnosticLanguage::Java);
    assert_eq!(java.symbols[0].candidate_files, vec![f.0.join("demo/Helper.java")]);
    assert!(java.dependencies.transitive.contains(&f.0.join("demo/Helper.java")));
}

#[test]
fn legacy_cpp_source_excerpt_does_not_detach_related_note() {
    let f = Fixture::new();
    f.file("main.cpp", "");
    let report = f.output(
        "main.cpp:3:4: error: bad template\n    bad();\n    ^~~\nmain.cpp:8:9: note: in instantiation requested here\n"
    );
    let diagnostics = &report.first_failure().unwrap().diagnostics;
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].children.len(), 1);
    assert_eq!(diagnostics[0].backtrace[0].kind, Kind::TemplateInstantiation);
}

#[test]
fn cli_java_notes_and_candidates_survive_shared_resolver_enrichment() {
    let f = Fixture::new();
    f.file("demo/Main.java", "package demo; import demo.A; class Main {}");
    f.file("demo/A.java", "package /* valid comment */ demo; class A {}");
    f.file("demo/B.java", "package demo; class B {}");
    f.file("compiler-output.txt", "demo/Main.java:3: error: cannot find symbol\n  symbol: class demo.A\n[INFO] unrelated output\n  symbol: class Stale\ndemo/Main.java:3: error: cannot find symbol\n  symbol: class demo.B\n");
    let report = f.run_cli(CommandSpec::new("sh").args(["-c", "cat compiler-output.txt >&2; exit 1"]));
    let diagnostics = &report.first_failure().unwrap().diagnostics;
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(diagnostics[0].symbols.len(), 1);
    assert_eq!(diagnostics[0].symbols[0].candidate_files, vec![f.0.join("demo/A.java")]);
    assert_eq!(diagnostics[1].symbols[0].candidate_files, vec![f.0.join("demo/B.java")]);
    assert_eq!(diagnostics[0].dependencies.direct, vec![f.0.join("demo/A.java")]);
}

#[test]
fn cli_rust_recursive_module_returns_diagnostic_instead_of_abort() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    f.file("src/lib.rs", r#"#[path="lib.rs"] mod looping; pub struct Example;"#);
    let message = serde_json::json!({
        "reason":"compiler-message",
        "message":{"level":"error","message":"cannot find type `Example` in this scope",
            "code":{"code":"E0412"},"spans":[{"file_name":"src/lib.rs","line_start":1,
            "column_start":1,"line_end":1,"column_end":7,"is_primary":true}]},
        "target":{"name":"example","src_path":f.0.join("src/lib.rs")}
    });
    f.file("compiler-output.txt", &message.to_string());
    f.file("cargo", "#!/bin/sh\ncat compiler-output.txt\nexit 1\n");
    fs::set_permissions(f.0.join("cargo"), fs::Permissions::from_mode(0o755)).unwrap();
    let report = f.run_cli(CommandSpec::new(f.0.join("cargo").to_str().unwrap()).args(["check"]));
    let diagnostics = &report.first_failure().unwrap().diagnostics;
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].symbols[0].candidate_files, vec![f.0.join("src/lib.rs")]);
}

#[test]
fn cli_preserves_partial_rust_module_expansion_results() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    f.file("src/lib.rs", r#"#[path="m0.rs"] mod first;"#);
    for i in 0..20 {
        f.file(&format!("src/m{i}.rs"), &format!("#[path=\"m{0}.rs\"] mod left; #[path=\"m{0}.rs\"] mod right;", i+1));
    }
    f.file("src/m20.rs", "pub struct Example;");
    let message = serde_json::json!({
        "reason":"compiler-message",
        "message":{"level":"error","message":"cannot find type `Example` in this scope",
            "code":{"code":"E0412"},"spans":[{"file_name":"src/lib.rs","line_start":1,
            "column_start":1,"line_end":1,"column_end":7,"is_primary":true}]},
        "target":{"name":"example","src_path":f.0.join("src/lib.rs")}
    });
    f.file("compiler-output.txt", &message.to_string());
    f.file("cargo", "#!/bin/sh\ncat compiler-output.txt\nexit 1\n");
    fs::set_permissions(f.0.join("cargo"), fs::Permissions::from_mode(0o755)).unwrap();

    let report = f.run_cli(CommandSpec::new(f.0.join("cargo").to_str().unwrap()).args(["check"]));
    let diagnostics = &report.first_failure().unwrap().diagnostics;
    assert_eq!(diagnostics.len(), 1);
    assert!(diagnostics[0].enrichment_truncated);
    assert_eq!(diagnostics[0].symbols[0].candidate_files, vec![f.0.join("src/m20.rs")]);
}

#[test]
fn cli_preserves_source_candidates_when_build_discovery_is_truncated() {
    let f = Fixture::new();
    f.file("src/main.cpp", "");
    f.file("src/definition.cpp", "void missing() {}");
    f.file("compiler-output.txt", &format!("make: Entering directory '{}'\nsrc/main.cpp:1:15: error: 'missing' was not declared in this scope\n", f.0.join("src").display()));
    fs::create_dir_all(f.0.join("build")).unwrap();
    for i in 0..16_385 {
        fs::File::create(f.0.join(format!("build/{i}.tmp"))).unwrap();
    }
    let report = f.run_cli(CommandSpec::new("sh").args(["-c", "cat compiler-output.txt >&2; exit 1"]));
    let diagnostics = &report.first_failure().unwrap().diagnostics;
    assert_eq!(diagnostics.len(), 1);
    assert!(diagnostics[0].enrichment_truncated);
    assert_eq!(diagnostics[0].symbols[0].candidate_files, vec![f.0.join("src/definition.cpp")]);
    assert_eq!(diagnostics[0].file, Some(f.0.join("src/main.cpp")));
}

#[test]
fn actual_cargo_global_options_and_toolchain_keep_structured_diagnostics() {
    if !Command::new("cargo").arg("--version").output().is_ok_and(|o| o.status.success()) {
        assert!(std::env::var_os("BUILD_WRAPPER_E2E_REQUIRED").is_none(), "cargo required");
        eprintln!("SKIP actual Rust: cargo missing");
        return;
    }
    let f = Fixture::new();
    f.file("Cargo.toml", "[package]\nname='capture-options'\nversion='0.1.0'\nedition='2024'\n");
    f.file("src/lib.rs", "pub fn broken() { missing(); }\n");
    let mut cases = vec![vec!["--color", "never", "check", "--offline"]];
    if Command::new("cargo").args(["+stable", "--version"]).output().is_ok_and(|o| o.status.success()) {
        cases.extend([
            vec!["+stable", "check", "--offline"],
            vec!["+stable", "--color=never", "check", "--offline", "--message-format=json"],
        ]);
    } else {
        eprintln!("SKIP actual +stable selector: rustup stable not available");
    }
    for args in cases {
        let report = f.run_cli(CommandSpec::new("cargo").args(args.iter().copied()));
        let failed = report.first_failure().unwrap();
        assert!(failed.diagnostics.iter().any(|d| d.code.as_deref() == Some("E0425")), "{args:?}: {failed:?}");
        let command = failed.command.as_ref().unwrap();
        assert_eq!(command.args.iter().filter(|arg| arg.as_str() == "--message-format=json").count(), 1);
    }
}

#[test]
fn cli_yosys_system_verilog_diagnostics_use_the_existing_json_schema() {
    let f = Fixture::new();
    f.file("rtl/top.sv", "");
    f.file("include/defs.svh", "");
    f.file(
        "yosys-output.txt",
        "Yosys 0.46\nrtl/top.sv:7: ERROR: syntax error, unexpected TOK_ID\n\
         include/defs.svh:4:2: note: declared here\n\
         ERROR: Module absent not found!\n",
    );
    let report = f.run_cli(CommandSpec::new("sh").args(["-c", "cat yosys-output.txt >&2; exit 1"]));
    let diagnostics = &report.first_failure().unwrap().diagnostics;
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    let d = &diagnostics[0];
    assert_eq!(d.language, DiagnosticLanguage::SystemVerilog);
    assert_eq!(d.compiler, "yosys");
    assert_eq!(d.severity, "error");
    assert_eq!(d.file, Some(f.0.join("rtl/top.sv")));
    assert_eq!(d.line, Some(7));
    assert_eq!(d.column, None);
    assert_eq!(d.backtrace[0].file, Some(f.0.join("include/defs.svh")));
    assert_eq!(d.backtrace[0].column, Some(2));
    let json = serde_json::to_value(d).unwrap();
    assert_eq!(json["stage"], "build");
    assert_eq!(json["language"], "system_verilog");
    assert_eq!(json["dependencies"]["scope"], "unavailable");
    assert_eq!(json["column"], serde_json::Value::Null);
    assert_eq!(diagnostics[1].file, None);
    assert_eq!(diagnostics[1].line, None);
    assert!(diagnostics[1].locations.is_empty());
}

#[test]
fn actual_yosys_system_verilog_errors_through_cli() {
    if !Command::new("yosys").arg("-V").output().is_ok_and(|o| o.status.success()) {
        assert!(std::env::var_os("YOSYS_E2E_REQUIRED").is_none(), "yosys required");
        eprintln!("SKIP actual SystemVerilog: yosys missing");
        return;
    }
    let f = Fixture::new();
    f.file("rtl/broken.sv", "module broken;\n  assign = ;\nendmodule\n");
    let report = f.run_cli(CommandSpec::new("yosys").args(["-Q", "-p", "read_verilog -sv rtl/broken.sv"]));
    let d = report.first_failure().unwrap().diagnostics.iter()
        .find(|d| d.language == DiagnosticLanguage::SystemVerilog && d.severity == "error")
        .expect("Yosys syntax error");
    assert_eq!(d.compiler, "yosys");
    assert_eq!(d.file, Some(f.0.join("rtl/broken.sv")));
    assert_eq!(d.line, Some(2));
    assert_eq!(d.column, None);
    assert!(d.message.contains("syntax error"), "{d:?}");

    f.file("rtl/valid.sv", "module valid; endmodule\n");
    let successful = f.run(CommandSpec::new("yosys").args([
        "-Q", "-p", "read_verilog -sv rtl/valid.sv; hierarchy -check -top valid; synth",
    ]));
    assert!(successful.succeeded(), "{successful:?}");
    assert!(successful.stages.iter().flat_map(|stage| &stage.diagnostics).all(|d| d.severity != "error"));

    let report = f.run_cli(CommandSpec::new("yosys").args([
        "-Q", "-q", "-p", "read_verilog -sv rtl/valid.sv; hierarchy -check -top absent",
    ]));
    let d = report.first_failure().unwrap().diagnostics.iter()
        .find(|d| d.language == DiagnosticLanguage::SystemVerilog && d.severity == "error")
        .expect("Yosys hierarchy error");
    assert!(d.message.contains("absent"), "{d:?}");
    assert_eq!(d.file, None);
    assert_eq!(d.line, None);
    assert_eq!(d.column, None);
    assert!(d.locations.is_empty());
}
