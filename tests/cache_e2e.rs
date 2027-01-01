// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(unix)]

use build_wrapper::{RunReport, Stage, StageStatus};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "build-wrapper-cache-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        fs::create_dir(root.join("home")).unwrap();
        fs::create_dir(root.join("cargo-home")).unwrap();
        fs::create_dir(root.join("conan-home")).unwrap();
        fs::create_dir(root.join("installed")).unwrap();
        Self {
            root: root.canonicalize().unwrap(),
            project: project.canonicalize().unwrap(),
        }
    }

    fn file(&self, path: &str, content: &str) {
        let path = self.project.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn tool(&self, name: &str, body: &str) {
        let path = self.root.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\nset -e\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn command(&self) -> Command {
        let mut cmd = self.live_command();
        cmd.arg("--json");
        cmd
    }

    fn live_command(&self) -> Command {
        self.live_command_for(std::path::Path::new(env!("CARGO_BIN_EXE_build-wrapper")))
    }

    fn live_command_for(&self, executable: &std::path::Path) -> Command {
        let mut path = vec![self.root.join("bin")];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let mut cmd = Command::new(executable);
        cmd.current_dir(&self.project)
            .env("HOME", self.root.join("home"))
            .env("CARGO_HOME", self.root.join("cargo-home"))
            .env("CARGO_INSTALL_ROOT", self.root.join("installed"))
            .env("CONAN_HOME", self.root.join("conan-home"))
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("CALLS", self.root.join("calls"))
            .env("FAIL", self.root.join("fail"))
            .env("ARTIFACT_ROOT", self.root.join("installed"))
            .env("CARGO_NET_OFFLINE", "true")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .args(["--environment", "native"]);
        // rustup's default home follows HOME, keep the actual toolchain.
        if std::env::var_os("RUSTUP_HOME").is_none()
            && let Some(home) = std::env::var_os("HOME")
        {
            cmd.env("RUSTUP_HOME", PathBuf::from(home).join(".rustup"));
        }
        cmd
    }

    fn run(&self, args: &[&str]) -> RunReport {
        let output = self.command().args(args).output().unwrap();
        report(output, true)
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.root.join("calls")).unwrap_or_default()
    }

    fn receipt(&self) -> PathBuf {
        // The fixture uses one source project per target. Include the
        // actual external/workspace and BitBake output locations.
        for target in [
            self.project.join("build/install-release"),
            self.project.join("build"),
            self.project.join("target"),
            self.project.join(".lake/build"),
            self.project.join("tmp"),
            self.root.join("shared-target"),
            self.root.join("target"),
        ] {
            if let Ok(entries) = fs::read_dir(target.join(".build-wrapper-cache")) {
                for entry in entries.flatten() {
                    let state = entry.path().join("state.json");
                    if state.is_file() {
                        return state;
                    }
                }
            }
        }
        self.project.join("build/.build-wrapper-cache/state.json")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn json_debug(output: &Output) -> String {
    assert!(output.stderr.is_empty(), "{output:?}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    value["debug"].as_str().unwrap_or_default().to_owned()
}

fn report(output: Output, success: bool) -> RunReport {
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(output.status.success(), success, "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

fn status(report: &RunReport, stage: Stage) -> StageStatus {
    report
        .stages
        .iter()
        .find(|r| r.stage == stage)
        .unwrap()
        .status
}

fn assert_hit(f: &Fixture, args: &[&str], install: bool) {
    assert!(
        f.receipt().is_file(),
        "missing validation receipt for {args:?}"
    );
    assert!(!f.project.join(".build-wrapper-cache").exists());
    let calls = f.calls();
    let result = f.run(args);
    assert_eq!(
        status(&result, Stage::Build),
        if install && f.project.join("Cargo.toml").is_file() {
            StageStatus::Skipped
        } else {
            StageStatus::UpToDate
        },
        "{result:?}"
    );
    if install {
        assert_eq!(status(&result, Stage::Install), StageStatus::UpToDate);
    }
    assert_eq!(f.calls(), calls, "a cache hit must not execute a stage");
    assert!(result.succeeded());
}

fn assert_executed(report: RunReport) {
    if status(&report, Stage::Build) == StageStatus::Skipped {
        assert_eq!(status(&report, Stage::Lint), StageStatus::Succeeded);
        assert_eq!(status(&report, Stage::Test), StageStatus::Succeeded);
        assert_eq!(status(&report, Stage::Install), StageStatus::Succeeded);
    } else {
        assert_eq!(
            status(&report, Stage::Build),
            StageStatus::Succeeded,
            "{report:?}"
        );
    }
    assert!(report.succeeded());
}

// One end-to-end CLI matrix exercises every built-in backend; the native
// tools are stand-ins with real output and install evidence. Separate tests
// below use actual Cargo and optional CMake/Meson executables.
#[test]
fn caches_every_backend_forces_and_invalidates_changed_outputs() {
    for profile in [
        "cargo", "cmake", "meson", "conan", "maven", "make", "just", "lake", "bitbake",
    ] {
        let f = Fixture::new();
        f.file("source.txt", "original");
        let (target, args, install) = match profile {
            "cargo" => {
                f.file(
                    "Cargo.toml",
                    "[package]\nname='cache-stub'\nversion='0.1.0'\n",
                );
                let metadata = serde_json::json!({"target_directory": f.project.join("target"), "workspace_root": f.project, "packages":[{"manifest_path": f.project.join("Cargo.toml"),"source":null}]}).to_string();
                f.tool("cargo", &format!(r#"
case "$1" in
metadata) printf '%s\n' '{metadata}'; exit 0;;
-V) printf 'cargo 1.99\n'; exit 0;;
esac
echo "$1" >> "$CALLS"
test ! -f "$FAIL"
case "$1" in
build) mkdir -p target; echo artifact > target/artifact;;
install) mkdir -p target "$ARTIFACT_ROOT/bin"; echo artifact > target/artifact; echo binary > "$ARTIFACT_ROOT/bin/cache-stub"; printf '{{"installs":{{"cache-stub 0.1.0 (path+file://%s)":{{"bins":["cache-stub"]}}}}}}\n' "$PWD" > "$ARTIFACT_ROOT/.crates2.json";;
clean) rm -rf target;;
esac"#));
                ("target", vec!["--install"], true)
            }
            "cmake" => {
                f.file("CMakeLists.txt", "project(stub)\n");
                f.tool("cmake", r#"
echo "$1" >> "$CALLS"; test ! -f "$FAIL"
case "$1" in
-S) mkdir -p build; echo configured > build/CMakeCache.txt;;
--build) if [ "$3" = --target ]; then exit 0; fi; echo artifact > build/artifact;;
--install) echo installed > "$ARTIFACT_ROOT/stub"; printf '%s\n' "$ARTIFACT_ROOT/stub" > build/install_manifest.txt;;
esac"#);
                f.tool("ctest", "echo test >> \"$CALLS\"; test ! -f \"$FAIL\"");
                ("build", vec!["--install"], true)
            }
            "meson" => {
                f.file("meson.build", "project('stub')\n");
                f.tool("meson", r#"
echo "$1" >> "$CALLS"; test ! -f "$FAIL"
case "$1" in
setup) mkdir -p build/meson-private build/meson-info; echo config > build/meson-private/coredata.dat; echo '[{"name":"lint"}]' > build/meson-info/intro-targets.json; echo '[{"name":"check"}]' > build/meson-info/intro-tests.json;;
compile) echo artifact > build/artifact;;
install) mkdir -p build/meson-logs; echo installed > "$ARTIFACT_ROOT/stub"; printf '%s\n' "$ARTIFACT_ROOT/stub" > build/meson-logs/install-log.txt;;
esac"#);
                ("build", vec!["--install"], true)
            }
            "conan" => {
                f.file("conanfile.py", "# stub recipe\n");
                f.tool(
                    "conan",
                    r#"
echo "$1" >> "$CALLS"; test ! -f "$FAIL"
case "$1" in
profile) echo '["default"]';;
build) mkdir -p build/install-release; echo configured > build/install-release/config; echo artifact > build/install-release/artifact;;
export-pkg) mkdir -p "$CONAN_HOME/p/b/pkg/p"; echo installed > "$CONAN_HOME/p/b/pkg/p/binary";;
esac"#,
                );
                f.tool(
                    "python3",
                    r#"printf '{"records":[["package","stub/1#r:id#p","%s/p/b/pkg/p"]],"installed":"%s/p/b/pkg/p"}\n' "$CONAN_HOME" "$CONAN_HOME""#,
                );
                ("build/install-release", vec!["--install"], true)
            }
            "maven" => {
                f.file("pom.xml", "<project/>");
                f.tool("mvn", "echo \"$1\" >> \"$CALLS\"; test ! -f \"$FAIL\"; mkdir -p target; echo artifact > target/artifact");
                ("target", vec![], false)
            }
            "make" => {
                f.file("Makefile", "all:\n");
                f.tool("make","echo make >> \"$CALLS\"; test ! -f \"$FAIL\"; if [ \"$1\" != clean ]; then mkdir -p build; echo artifact > build/artifact; fi");
                ("build", vec![], false)
            }
            "just" => {
                f.file("Justfile", "build:\n");
                f.tool("just","echo \"$1\" >> \"$CALLS\"; test ! -f \"$FAIL\"; mkdir -p target; echo artifact > target/artifact");
                ("target", vec![], false)
            }
            "lake" => {
                f.file("lakefile.lean", "-- stub");
                f.tool("lake","echo \"$1\" >> \"$CALLS\"; test ! -f \"$FAIL\"; mkdir -p .lake/build; echo artifact > .lake/build/artifact");
                (".lake/build", vec![], false)
            }
            "bitbake" => {
                f.file("conf/local.conf", "");
                f.file("conf/bblayers.conf", "");
                f.tool("bitbake","echo \"$1\" >> \"$CALLS\"; test ! -f \"$FAIL\"; mkdir -p tmp; echo artifact > tmp/artifact");
                (
                    "tmp",
                    vec!["--recipe", "image", "--test-task", "check"],
                    false,
                )
            }
            _ => unreachable!(),
        };
        assert_executed(f.run(&args));
        assert_hit(&f, &args, install);
        if profile == "cargo" {
            let calls = f.calls();
            let live = f.live_command().args(&args).output().unwrap();
            assert!(live.status.success(), "{live:?}");
            let json = report(f.command().arg("--erroronly").args(&args).output().unwrap(), true);
            assert_eq!(status(&json, Stage::Install), StageStatus::UpToDate);
            assert!(json.stages.iter().all(|stage| stage.diagnostics.is_empty()));
            assert_eq!(f.calls(), calls, "output mode must not invalidate validation");
        }
        let mut forced = args.clone();
        forced.push("--force");
        assert_executed(f.run(&forced));
        assert_hit(&f, &args, install);

        f.file("source.txt", "edited without commit");
        assert_executed(f.run(&args));
        assert_hit(&f, &args, install);
        fs::remove_file(f.project.join(target).join("artifact")).unwrap();
        assert_executed(f.run(&args));
        assert_hit(&f, &args, install);

        // A cache bypass executes normally, retires the previous receipt,
        // and does not publish a new one, even when combined with --force.
        let mut bypass = forced.clone();
        bypass.push("--no-cache");
        let receipt = f.receipt();
        assert_executed(f.run(&bypass));
        assert!(!receipt.exists());
        assert_executed(f.run(&bypass));
        assert!(!receipt.exists());
        assert_executed(f.run(&args));
        assert_hit(&f, &args, install);
        fs::write(f.root.join("fail"), "fail").unwrap();
        let failed = report(f.command().args(&bypass).output().unwrap(), false);
        assert!(failed.first_failure().is_some());
        assert!(!receipt.exists());
        fs::remove_file(f.root.join("fail")).unwrap();
        assert_executed(f.run(&args));
        assert_hit(&f, &args, install);

        // A failed forced run invalidates the previously valid receipt.
        fs::write(f.root.join("fail"), "fail").unwrap();
        let failed = report(f.command().args(&forced).output().unwrap(), false);
        assert!(failed.first_failure().is_some());
        assert!(!f.receipt().exists());
        fs::remove_file(f.root.join("fail")).unwrap();
        assert_executed(f.run(&args));
    }
}

#[test]
fn actual_cargo_install_reuses_validation_and_detects_missing_binary() {
    let f = Fixture::new();
    f.file(
        "Cargo.toml",
        "[package]\nname='cache-actual'\nversion='0.1.0'\nedition='2024'\n",
    );
    f.file("src/main.rs", "fn main() { println!(\"hello\"); }\n");
    let args = ["--install"];
    assert_executed(f.run(&args));
    assert!(
        f.receipt().is_file(),
        "first successful real Cargo install should create receipt"
    );
    assert_hit(&f, &args, true);
    let installed = f.root.join("installed/bin/cache-actual");
    assert!(installed.is_file());
    fs::remove_file(&installed).unwrap();
    let result = f.run(&args);
    assert_eq!(status(&result, Stage::Install), StageStatus::Succeeded);
    assert!(installed.is_file());
    assert_hit(&f, &args, true);
    f.run(&["--clean"]);
    assert!(!f.receipt().exists());
    assert_executed(f.run(&args));
}

#[test]
fn cargo_cache_excludes_unrelated_target_directories_without_following_links() {
    use std::os::unix::fs::symlink;

    let f = Fixture::new();
    f.file(
        "Cargo.toml",
        "[package]\nname='cache-inventory'\nversion='0.1.0'\nedition='2024'\n",
    );
    f.file("src/main.rs", "fn main() {}\n");
    // Match the reported failure: a qualification work directory in target,
    // linking to a source document directory outside the Cargo output root.
    let external = f.root.join("documents");
    fs::create_dir(&external).unwrap();
    fs::write(external.join("source.md"), "original document").unwrap();
    f.file("target/independent-work/user-input/report.json", "{}");
    let link = f.project.join("target/independent-work/user-input/document");
    symlink(&external, &link).unwrap();

    // Include a representative cross target layout without needing another
    // Rust target installed on the test runner.
    f.file(
        "target/aarch64-unknown-linux-gnu/release/deps/probe",
        "cross artifact",
    );
    f.file("target/debug/deps/probe", "host debug artifact");

    let args = ["--install"];
    let first = f.command().args(args).arg("--debug").output().unwrap();
    let diagnostics = json_debug(&first);
    assert_executed(report(first, true));
    assert!(
        diagnostics.contains("Validation receipt saved"),
        "{diagnostics}"
    );
    assert_hit(&f, &args, true);
    assert_eq!(fs::read_link(&link).unwrap(), external);

    // Independent data changes neither invalidate the receipt nor require
    // traversal of the external directory.
    f.file("target/independent-work/user-input/report.json", "changed");
    fs::write(external.join("source.md"), "revised document").unwrap();
    f.file("target/another-independent-run/result.json", "{}");
    assert_hit(&f, &args, true);

    // Real output changes still force validation, even in a cross target,
    // in the native debug tree, or in the selected native release tree.
    f.file("target/aarch64-unknown-linux-gnu/release/deps/probe", "changed");
    assert_executed(f.run(&args));
    assert_hit(&f, &args, true);
    fs::remove_file(f.project.join("target/debug/deps/probe")).unwrap();
    assert_executed(f.run(&args));
    assert_hit(&f, &args, true);
    f.file("target/release/deps/output-probe", "new artifact");
    assert_executed(f.run(&args));
    assert_hit(&f, &args, true);
    fs::remove_file(f.project.join("target/release/deps/output-probe")).unwrap();
    assert_executed(f.run(&args));
    assert_hit(&f, &args, true);

    // A symlink in a real output tree is still rejected, whether its
    // destination is external or an excluded part of the target directory.
    let output_link = f.project.join("target/release/deps/document");
    for destination in [
        external,
        f.project.join("target/independent-work/user-input"),
    ] {
        symlink(destination, &output_link).unwrap();
        let result = f.command().args(args).arg("--debug").output().unwrap();
        let diagnostics = json_debug(&result);
        assert_executed(report(result, true));
        assert!(
            diagnostics.contains("Validation receipt not saved: untracked directory symlink"),
            "{diagnostics}"
        );
        assert!(!f.receipt().exists());
        fs::remove_file(&output_link).unwrap();
        assert_executed(f.run(&args));
        assert_hit(&f, &args, true);
    }

    // Source discovery remains strict, including links outside the project.
    symlink(
        f.root.join("documents"),
        f.project.join("source-directory"),
    )
    .unwrap();
    let result = f.command().args(args).arg("--debug").output().unwrap();
    let diagnostics = json_debug(&result);
    assert_executed(report(result, true));
    assert!(
        diagnostics.contains("Cache input unavailable: untracked directory symlink"),
        "{diagnostics}"
    );
    assert!(!f.receipt().exists());
}

#[test]
fn cargo_unrecognized_output_layout_retains_conservative_inventory() {
    use std::os::unix::fs::symlink;

    let f = Fixture::new();
    f.file("Cargo.toml", "[package]\nname='cache-stub'\nversion='0.1.0'\n");
    let metadata = serde_json::json!({
        "target_directory": f.project.join("target"),
        "workspace_root": f.project,
        "packages": [{"manifest_path": f.project.join("Cargo.toml"), "source": null}]
    });
    f.tool("cargo", &format!(r#"
case "$1" in
metadata) printf '%s\n' '{metadata}'; exit 0;;
-V) printf 'cargo 1.99\n'; exit 0;;
esac
echo "$1" >> "$CALLS"
mkdir -p target/custom-layout
echo artifact > target/custom-layout/artifact"#));
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
    f.file("target/custom-layout/artifact", "changed");
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);

    symlink(
        f.root.join("home"),
        f.project.join("target/custom-layout/document"),
    )
    .unwrap();
    let result = f.command().arg("--debug").output().unwrap();
    let diagnostics = json_debug(&result);
    assert_executed(report(result, true));
    assert!(
        diagnostics.contains("Validation receipt not saved: untracked directory symlink"),
        "{diagnostics}"
    );
    assert!(!f.receipt().exists());
}

#[test]
fn non_cargo_output_inventory_still_rejects_external_directory_symlinks() {
    use std::os::unix::fs::symlink;

    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.tool("make", "mkdir -p build; echo artifact > build/artifact");
    f.file("build/independent-work/report.json", "{}");
    symlink(
        f.root.join("home"),
        f.project.join("build/independent-work/document"),
    )
    .unwrap();
    let result = f.command().arg("--debug").output().unwrap();
    let diagnostics = json_debug(&result);
    assert_executed(report(result, true));
    assert!(
        diagnostics.contains("Validation receipt not saved: untracked directory symlink"),
        "{diagnostics}"
    );
    assert!(!f.receipt().exists());
}

// Change the full executable digest without changing its behavior. Copying
// a real wrapper and appending bytes to the executable works on Linux and
// lets the regression exercise the actual CLI and receipt across processes.
#[cfg(target_os = "linux")]
#[test]
fn cargo_self_install_hands_receipt_only_to_the_installed_wrapper() {
    use std::io::Write;
    let f = Fixture::new();
    f.file(
        "Cargo.toml",
        "[package]\nname='build-wrapper'\nversion='0.1.0'\n",
    );
    let installed = f.root.join("installed/bin/build-wrapper");
    let payload = f.root.join("replacement");
    fs::create_dir_all(installed.parent().unwrap()).unwrap();
    // Copy executable files in a separate process, so parallel tests in
    // this process cannot inherit their open-for-write descriptors.
    let copy_executable = |source: &std::path::Path, destination: &std::path::Path| {
        let output = Command::new("cp")
            .arg(source)
            .arg(destination)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    let original = std::path::Path::new(env!("CARGO_BIN_EXE_build-wrapper"));
    copy_executable(original, &installed);
    copy_executable(&installed, &payload);
    fs::OpenOptions::new()
        .append(true)
        .open(&payload)
        .unwrap()
        .write_all(b"replacement identity")
        .unwrap();
    let metadata = serde_json::json!({
        "target_directory": f.project.join("target"),
        "workspace_root": f.project,
        "packages": [{"manifest_path": f.project.join("Cargo.toml"), "source": null}]
    });
    f.tool("cargo", &format!(r#"
case "$1" in
metadata) printf '%s\n' '{metadata}'; exit 0;;
-V) printf 'cargo 1.99\n'; exit 0;;
esac
echo "$1" >> "$CALLS"
test ! -f "$FAIL"
case "$1" in
install)
    mkdir -p target "$ARTIFACT_ROOT/bin"
    echo artifact > target/artifact
    cp "$WRAPPER_PAYLOAD" "$ARTIFACT_ROOT/bin/replacement"
    mv "$ARTIFACT_ROOT/bin/replacement" "$ARTIFACT_ROOT/bin/build-wrapper"
    printf '{{"installs":{{"build-wrapper 0.1.0 (path+file://%s)":{{"bins":["build-wrapper"]}}}}}}\n' "$PWD" > "$ARTIFACT_ROOT/.crates2.json"
    ;;
esac"#));
    let run = |executable: &std::path::Path| {
        // Other tests in this process may fork while a writable descriptor
        // for a freshly copied executable is open. Linux can transiently
        // reject exec with ETXTBSY until the forked child closes it on exec.
        // Retry only that launch error, never a failed wrapper invocation.
        for attempt in 0..50 {
            match f
                .live_command_for(executable)
                .env("WRAPPER_PAYLOAD", &payload)
                .args(["--json", "--install"])
                .output()
            {
                Ok(output) => return report(output, true),
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 49 =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(error) => panic!("cannot launch {}: {error}", executable.display()),
            }
        }
        unreachable!("bounded executable launch retry")
    };
    assert_executed(run(&installed));
    assert!(f.receipt().is_file());
    assert_eq!(fs::read(&installed).unwrap(), fs::read(&payload).unwrap());
    let calls = f.calls();
    let result = run(&installed);
    assert_eq!(status(&result, Stage::Test), StageStatus::UpToDate);
    assert_eq!(status(&result, Stage::Install), StageStatus::UpToDate);
    assert_eq!(f.calls(), calls);

    // A wrapper launched from another location must not adopt the digest
    // of an installed executable merely because the package names match.
    let alternate = f.root.join("alternate-wrapper");
    copy_executable(original, &alternate);
    assert_executed(run(&alternate));
    let calls = f.calls();
    assert_eq!(status(&run(&alternate), Stage::Test), StageStatus::UpToDate);
    assert_eq!(f.calls(), calls);
    // Replacing an unrelated running executable outside the path install
    // continues to invalidate its receipt even when source/outputs match.
    let alternate_replacement = f.root.join("alternate-replacement");
    copy_executable(&payload, &alternate_replacement);
    fs::rename(&alternate_replacement, &alternate).unwrap();
    assert_executed(run(&alternate));
    assert_eq!(status(&run(&alternate), Stage::Test), StageStatus::UpToDate);
}

#[test]
fn cache_distinguishes_options_environment_and_installed_artifacts() {
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.tool("make","echo make >> \"$CALLS\"; test ! -f \"$FAIL\"; mkdir -p build; echo artifact > build/artifact");
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
    let changed = report(
        f.command()
            .env("CACHE_TEST_NEW_SETTING", "yes")
            .output()
            .unwrap(),
        true,
    );
    assert_executed(changed);
    assert_executed(f.run(&[]));
    assert_executed(f.run(&["--no-setup"]));
    assert_hit(&f, &["--no-setup"], false);
    f.run(&["--clean"]);
    assert!(!f.receipt().is_file());
    assert_executed(f.run(&[]));
}

fn available(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn actual_cmake_and_meson_installations_are_cached_and_repaired() {
    for profile in ["cmake", "meson"] {
        if !available(profile) || !available("ninja") || !available("cc") {
            eprintln!("SKIP actual {profile} cache test: missing toolchain");
            continue;
        }
        let f = Fixture::new();
        f.file("main.c", "int main(void) { return 0; }\n");
        let prefix = f.root.join("installed");
        let configure = if profile == "cmake" {
            f.file("CMakeLists.txt", "cmake_minimum_required(VERSION 3.16)\nproject(cacheprobe C)\nadd_executable(cacheprobe main.c)\nenable_testing()\nadd_test(NAME probe COMMAND cacheprobe)\ninstall(TARGETS cacheprobe DESTINATION bin)\n");
            format!("-DCMAKE_INSTALL_PREFIX={}", prefix.display())
        } else {
            f.file("meson.build", "project('cacheprobe', 'c')\nprobe = executable('cacheprobe', 'main.c', install: true)\ntest('probe', probe)\n");
            format!("--prefix={}", prefix.display())
        };
        let args = ["--install", "--configure-arg", configure.as_str()];
        assert_executed(f.run(&args));
        assert_hit(&f, &args, true);
        let installed = prefix.join("bin/cacheprobe");
        assert!(installed.exists());
        fs::remove_file(&installed).unwrap();
        let result = f.run(&args);
        assert_eq!(status(&result, Stage::Install), StageStatus::Succeeded);
        assert!(installed.exists());
        assert_hit(&f, &args, true);
    }
}

#[test]
fn actual_conan_installation_is_cached() {
    if !available("conan") || !available("meson") || !available("ninja") || !available("cc") {
        eprintln!("SKIP actual Conan cache test: missing toolchain");
        return;
    }
    let f = Fixture::new();
    let output = Command::new("conan")
        .current_dir(&f.project)
        .env("CONAN_HOME", f.root.join("conan-home"))
        .args(["profile", "detect"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    // Initialize the remote inventory too, so no implicit configuration
    // change occurs during the first measured validation.
    let output = Command::new("conan")
        .current_dir(&f.project)
        .env("CONAN_HOME", f.root.join("conan-home"))
        .args(["remote", "list"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    // Exercise real host and test-only dependencies, without network access.
    let create_dependency = |name: &str| {
        let path = f.root.join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("conanfile.py"),
            format!(
                r#"import os
from conan import ConanFile
from conan.tools.files import save
class Dep(ConanFile):
    name = "{name}"
    version = "1.0"
    package_type = "header-library"
    def package(self):
        save(self, os.path.join(self.package_folder, "include", "dep.h"), "// header")
"#
            ),
        ).unwrap();
        let result = Command::new("conan")
            .current_dir(&path)
            .env("CONAN_HOME", f.root.join("conan-home"))
            .args(["create", ".", "--no-remote"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    create_dependency("cache-dep");
    create_dependency("cache-testdep");
    f.file(
        "test_package/conanfile.py",
        r#"from conan import ConanFile
class PackageTest(ConanFile):
    test_type = "explicit"
    def requirements(self):
        self.requires(self.tested_reference_str)
        self.requires("cache-testdep/1.0")
    def layout(self):
        self.folders.build = "build"
        self.folders.generators = "generators"
    def test(self):
        pass
"#,
    );
    f.file(
        "conanfile.py",
        r#"from conan import ConanFile
from conan.tools.meson import Meson, MesonToolchain
class CacheProbe(ConanFile):
    name = "cacheprobe"
    version = "1.0"
    requires = "cache-dep/1.0"
    settings = "os", "compiler", "build_type", "arch"
    def layout(self):
        self.folders.build = "meson"
    def generate(self):
        MesonToolchain(self).generate()
    def build(self):
        meson = Meson(self)
        meson.configure()
        meson.build()
    def package(self):
        Meson(self).install()
"#,
    );
    f.file("meson.build", "project('cacheprobe', 'c')\nprobe = executable('cacheprobe', 'main.c', install: true)\ntest('probe', probe)\n");
    f.file("main.c", "int main(void) { return 0; }\n");
    let args = ["--install"];
    assert_executed(f.run(&args));
    assert_hit(&f, &args, true);
    create_dependency("cache-unrelated");
    assert_hit(&f, &args, true);
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let o = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {o:?}");
}

fn init_remote(f: &Fixture) {
    git(&f.project, &["init", "-b", "main"]);
    git(&f.project, &["add", "."]);
    git(&f.project, &["commit", "-m", "initial"]);
    let remote = f.root.join("remote");
    git(
        &f.root,
        &[
            "clone",
            "--bare",
            f.project.to_str().unwrap(),
            remote.to_str().unwrap(),
        ],
    );
    git(
        &f.project,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&f.project, &["fetch", "origin"]);
    git(
        &f.project,
        &["branch", "--set-upstream-to=origin/main", "main"],
    );
}

#[test]
fn update_of_unchanged_git_checkout_keeps_cache_and_mrproper_removes_it() {
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.file(".gitignore", "build/\n.build-wrapper-cache/\n");
    f.tool("make","echo make >> \"$CALLS\"; if [ \"$1\" != clean ]; then mkdir -p build; echo artifact > build/artifact; fi");
    init_remote(&f);
    assert_executed(f.run(&["--update"]));
    assert_hit(&f, &["--update"], false);
    assert_hit(&f, &["--latest"], false);
    f.run(&["--mrproper"]);
    assert!(!f.receipt().exists());
    assert_executed(f.run(&["--update"]));
}

#[test]
fn recursive_force_and_corrupt_receipt_are_handled() {
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.tool(
        "make",
        "echo make >> \"$CALLS\"; mkdir -p build; echo artifact > build/artifact",
    );
    let run = |args: &[&str]| {
        let o = f
            .command()
            .args(["--recursive"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        let report: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        let result: RunReport =
            serde_json::from_value(report["projects"][0]["report"].clone()).unwrap();
        status(&result, Stage::Build)
    };
    assert_eq!(run(&[]), StageStatus::Succeeded);
    assert_eq!(run(&[]), StageStatus::UpToDate);
    assert_eq!(run(&["--force"]), StageStatus::Succeeded);
    fs::write(f.receipt(), "{invalid json").unwrap();
    assert_eq!(run(&[]), StageStatus::Succeeded);
}

#[test]
fn cargo_path_dependency_outside_project_invalidates_receipt() {
    let f = Fixture::new();
    let dependency = f.root.join("dep");
    fs::create_dir_all(dependency.join("src")).unwrap();
    fs::write(
        dependency.join("Cargo.toml"),
        "[package]\nname='cachedep'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(
        dependency.join("src/lib.rs"),
        "pub fn value() -> u32 { 1 }\n",
    )
    .unwrap();
    f.file("Cargo.toml", "[package]\nname='cache-user'\nversion='0.1.0'\nedition='2024'\n[dependencies]\ncachedep = { path = '../dep' }\n");
    f.file(
        "src/main.rs",
        "fn main() { println!(\"{}\", cachedep::value()); }\n",
    );
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
    fs::write(
        dependency.join("src/lib.rs"),
        "pub fn value() -> u32 { 2 }\n",
    )
    .unwrap();
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
}

#[test]
fn pixi_cache_fingerprints_effective_environment_and_package_inventory() {
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.file("pixi.toml", "[workspace]\nname='fixture'\n");
    f.file("pixi.lock", "locked");
    let prefix = f.root.join("pixi-env");
    fs::create_dir_all(prefix.join("conda-meta")).unwrap();
    fs::write(prefix.join("conda-meta/tool.json"), "first version").unwrap();
    f.tool(
        "make",
        r#"echo make >> "$CALLS"; mkdir -p build; echo artifact > build/artifact
# Package managers may rewrite identical inventory records.
touch "$TEST_PIXI_PREFIX/conda-meta/tool.json""#,
    );
    f.tool(
        "pixi",
        r#"
test "$1" = run; shift
test "$1" = --manifest-path; shift 2
test "$1" = --executable; shift
test "$1" = --; shift
export CONDA_PREFIX="$TEST_PIXI_PREFIX"
exec "$@""#,
    );
    let run = || {
        let o = f
            .command()
            .env("PIXI_BIN", f.root.join("bin/pixi"))
            .env("TEST_PIXI_PREFIX", &prefix)
            .args(["--environment", "pixi"])
            .output()
            .unwrap();
        report(o, true)
    };
    assert_executed(run());
    assert_eq!(status(&run(), Stage::Build), StageStatus::UpToDate);
    fs::write(prefix.join("conda-meta/tool.json"), "second version").unwrap();
    assert_executed(run());
    assert_eq!(status(&run(), Stage::Build), StageStatus::UpToDate);
}

#[test]
fn repaired_pixi_prefix_invalidates_an_existing_validation_receipt() {
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.file("pixi.toml", "[workspace]\nname='fixture'\n");
    f.file("pixi.lock", "locked");
    let prefix = f.project.join(".pixi/envs/default");
    let current_meta = prefix.join("conda-meta");
    f.file(".pixi/envs/default/conda-meta/pixi_env_prefix", current_meta.to_str().unwrap());
    f.file(".pixi/envs/default/conda-meta/tool.json", "identical inventory");
    f.tool("make", r#"echo make >> "$CALLS"; mkdir -p build; echo artifact > build/artifact"#);
    f.tool(
        "pixi",
        r#"
test "$1" = run; shift
test "$1" = --manifest-path; shift 2
test "$1" = --executable; shift
test "$1" = --; shift
export CONDA_PREFIX="$TEST_PIXI_PREFIX"
marker="$CONDA_PREFIX/conda-meta/pixi_env_prefix"
if [ ! -f "$marker" ]; then
    mkdir -p "$CONDA_PREFIX/conda-meta"
    printf '%s' "$CONDA_PREFIX/conda-meta" > "$marker"
    printf 'identical inventory' > "$CONDA_PREFIX/conda-meta/tool.json"
fi
test "$(cat "$marker")" = "$CONDA_PREFIX/conda-meta"
exec "$@""#,
    );
    let run = || report(f.command()
        .env("PIXI_BIN", f.root.join("bin/pixi"))
        .env("TEST_PIXI_PREFIX", &prefix)
        .args(["--environment", "pixi"])
        .output().unwrap(), true);
    assert_executed(run());
    assert_eq!(status(&run(), Stage::Build), StageStatus::UpToDate);
    assert!(f.receipt().is_file());

    fs::write(current_meta.join("pixi_env_prefix"),
        f.root.join("old/.pixi/envs/default/conda-meta").to_str().unwrap()).unwrap();
    fs::write(prefix.join("stale"), "old package").unwrap();
    assert_executed(run());
    assert!(!prefix.join("stale").exists());
    assert_eq!(fs::read_to_string(current_meta.join("pixi_env_prefix")).unwrap(), current_meta.to_str().unwrap());
    assert_eq!(status(&run(), Stage::Build), StageStatus::UpToDate);
}


#[test]
fn conan_bootstrap_and_identical_config_rewrites_allow_second_run_cache_hit() {
    let f = Fixture::new();
    f.file("conanfile.py", "# stub recipe\n");
    f.file("source.c", "original\n");
    f.tool("conan", r#"
echo "$1" >> "$CALLS"
case "$1" in
profile)
    case "$2" in
    list)
        if [ -f "$CONAN_HOME/profiles/default" ]; then echo '["default"]'; else echo '[]'; fi;;
    detect)
        mkdir -p "$CONAN_HOME/profiles"
        echo 'profile' > "$CONAN_HOME/profiles/default";;
    esac;;
remote)
    test "$2" = list
    test -f "$CONAN_HOME/remotes.json" || echo '[]' > "$CONAN_HOME/remotes.json";;
build)
    mkdir -p build/install-release
    echo artifact > build/install-release/artifact
    # Conan initializes this file lazily if the wrapper has not done so.
    test -f "$CONAN_HOME/remotes.json" || echo '[]' > "$CONAN_HOME/remotes.json"
    # Identical configuration rewrites must not invalidate the receipt.
    touch "$CONAN_HOME/remotes.json" "$CONAN_HOME/profiles/default"
    if [ -f "$ARTIFACT_ROOT/mutate-source" ]; then echo changed > source.c; fi
    if [ -f "$ARTIFACT_ROOT/mutate-profile" ]; then echo changed > "$CONAN_HOME/profiles/default"; fi;;
export-pkg)
    mkdir -p "$CONAN_HOME/p/b/pkg/p"
    echo installed > "$CONAN_HOME/p/b/pkg/p/binary";;
esac"#);
    f.tool(
        "python3",
        r#"printf '{"records":[["package","stub/1#r:id#p","%s/p/b/pkg/p"]],"installed":"%s/p/b/pkg/p"}\n' "$CONAN_HOME" "$CONAN_HOME""#,
    );
    let args = ["--install"];
    let run_debug = |extra: &[&str]| {
        let output = f.command().arg("--debug").args(args).args(extra).output().unwrap();
        let diagnostics = json_debug(&output);
        assert_executed(report(output, true));
        diagnostics
    };
    let diagnostics = run_debug(&[]);
    assert!(f.receipt().exists(), "{diagnostics}");
    assert!(diagnostics.contains("Validation receipt saved"), "{diagnostics}");
    assert_hit(&f, &args, true);

    // Revalidate after a real source change immediately, without a second build.
    f.file("source.c", "new revision\n");
    let diagnostics = run_debug(&[]);
    assert!(f.receipt().exists(), "{diagnostics}");
    assert_hit(&f, &args, true);

    // A real profile change during compilation is not initialization.
    fs::write(f.root.join("installed/mutate-profile"), "").unwrap();
    let diagnostics = run_debug(&["--force"]);
    assert!(!f.receipt().exists(), "{diagnostics}");
    assert!(diagnostics.contains("first differing section: Conan configuration and profiles"), "{diagnostics}");
    assert!(diagnostics.contains("profiles/default"), "{diagnostics}");
    fs::remove_file(f.root.join("installed/mutate-profile")).unwrap();
    run_debug(&[]);
    assert_hit(&f, &args, true);

    // Still reject a source edit during execution, even if the build reports success.
    fs::write(f.root.join("installed/mutate-source"), "").unwrap();
    let diagnostics = run_debug(&["--force"]);
    assert!(!f.receipt().exists(), "{diagnostics}");
    assert!(diagnostics.contains("first differing section: source files"), "{diagnostics}");
    assert!(diagnostics.contains("source.c"), "{diagnostics}");
}

#[test]
fn cargo_install_with_missing_foreign_platform_dependencies_and_shared_target() {
    cargo_install_with_metadata_recovery(false);
}

#[test]
fn cargo_install_repairs_failed_offline_metadata_without_repeating_validation() {
    cargo_install_with_metadata_recovery(true);
}

fn cargo_install_with_metadata_recovery(repair_needed: bool) {
    let f = Fixture::new();
    f.file(
        "Cargo.toml",
        "[package]\nname='cache-native-only'\nversion='0.1.0'\nedition='2024'\n",
    );
    f.file("src/main.rs", "fn main() {}\n");
    f.file(
        ".cargo/config.toml",
        "[build]\ntarget-dir='../shared-target'\n",
    );
    f.file(".gitignore", "Cargo.lock\n.build-wrapper-cache/\n");
    // The reported repeated-install case already has a resolved lockfile.
    let lock = f.project.join("Cargo.lock");
    let generated = Command::new(env!("CARGO"))
        .current_dir(&f.project)
        .args(["generate-lockfile", "--offline"])
        .output()
        .unwrap();
    assert!(generated.status.success(), "{generated:?}");
    let locked_resolution = fs::read(&lock).unwrap();
    init_remote(&f);
    f.tool("tmux", "printf 'pane output\\n'");
    f.tool("wl-copy", "cat > \"$CLIP_FILE\"");
    f.tool("pbcopy", "cat > \"$CLIP_FILE\"");
    // Real native Cargo build, but emulate an offline cache lacking a crate
    // used only on another platform. This must not disable validation.
    f.tool(
        "cargo",
        r#"
if [ "$1" = metadata ]; then
    case " $* " in
        *' --no-deps '*) ;;
        *' --locked '*' --filter-platform '*)
            echo locked >> "$CALLS"
            if [ -f "$METADATA_FAIL" ]; then echo 'locked metadata unavailable' >&2; exit 101; fi
            "$REAL_CARGO" "$@"
            touch "$METADATA_READY"
            exit 0;;
        *' --offline '*' --filter-platform '*)
            echo filtered >> "$CALLS"
            if [ "$REPAIR_NEEDED" = 1 ] && [ ! -f "$METADATA_READY" ]; then
                echo 'missing dependency metadata in offline mode' >&2; exit 101
            fi
            if [ -f "$METADATA_FAIL" ]; then echo 'missing dependency metadata in offline mode' >&2; exit 101; fi;;
        *' --offline '*)
            if [ ! -f "$METADATA_READY" ] || [ -f "$METADATA_FAIL" ]; then
                echo 'failed to download foreign dependency in offline mode' >&2; exit 101
            fi;;
        *) echo 'unexpected unlocked online metadata probe' >&2; exit 101;;
    esac
else
    echo "$1" >> "$NATIVE_CALLS"
fi
exec "$REAL_CARGO" "$@"
"#,
    );
    let native_calls = f.root.join("native-calls");
    let ready = f.root.join("metadata-ready");
    let fail = f.root.join("metadata-fail");
    let run = || {
        let output = f
            .command()
            .env("REAL_CARGO", env!("CARGO"))
            .env("NATIVE_CALLS", &native_calls)
            .env("REPAIR_NEEDED", if repair_needed { "1" } else { "0" })
            .env("METADATA_READY", &ready)
            .env("METADATA_FAIL", &fail)
            .arg("--debug")
            .env("WAYLAND_DISPLAY", "test-wayland")
            .env("TMUX", "test-socket,1,1")
            .env("CLIP_FILE", f.root.join("clipboard"))
            .args(["--update", "--install", "--cb", "--mux-system", "tmux"])
            .output()
            .unwrap();
        let diagnostics = json_debug(&output);
        (report(output, true), diagnostics)
    };
    let (first, diagnostics) = run();
    assert_executed(first);
    assert!(f.receipt().is_file(), "{diagnostics}");
    assert!(
        f.receipt()
            .starts_with(f.root.join("shared-target/.build-wrapper-cache"))
    );
    assert!(!f.project.join(".build-wrapper-cache").exists());
    assert!(
        f.root
            .join("shared-target/release/cache-native-only")
            .is_file()
    );
    assert!(f.calls().contains("filtered"));
    assert_eq!(
        f.calls().lines().filter(|l| *l == "locked").count(),
        usize::from(repair_needed)
    );
    assert_eq!(fs::read(&lock).unwrap(), locked_resolution);
    let calls = fs::read_to_string(&native_calls).unwrap();
    let (second, diagnostics) = run();
    assert_eq!(
        status(&second, Stage::Build),
        StageStatus::Skipped,
        "{diagnostics}"
    );
    assert_eq!(status(&second, Stage::Test), StageStatus::UpToDate);
    assert_eq!(status(&second, Stage::Install), StageStatus::UpToDate);
    assert_eq!(fs::read_to_string(&native_calls).unwrap(), calls);
    assert_eq!(
        fs::read_to_string(f.root.join("clipboard")).unwrap(),
        "pane output\n"
    );
    assert_eq!(
        f.calls().lines().filter(|l| *l == "locked").count(),
        usize::from(repair_needed)
    );
    assert_eq!(fs::read(&lock).unwrap(), locked_resolution);

    if repair_needed {
        // If neither offline nor locked metadata is available later, never
        // reuse a stale receipt or certify an incomplete dependency graph.
        fs::write(&fail, "").unwrap();
        let (unavailable, diagnostics) = run();
        assert_executed(unavailable);
        assert!(!f.receipt().exists(), "{diagnostics}");
        assert!(
            diagnostics.contains("locked metadata unavailable"),
            "{diagnostics}"
        );
        assert!(
            diagnostics.contains("missing dependency metadata in offline mode"),
            "{diagnostics}"
        );
        assert_eq!(fs::read(&lock).unwrap(), locked_resolution);
    }
}

#[test]
fn large_unsampled_source_edit_still_invalidates_cache_via_metadata() {
    use std::io::{Seek, SeekFrom, Write};
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.tool(
        "make",
        "echo make >> \"$CALLS\"; mkdir -p build; echo artifact > build/artifact",
    );
    let source = f.project.join("large-input.dat");
    fs::write(&source, vec![0; 128 * 1024]).unwrap();
    let original = build_wrapper::hash::sampled_file_hash(&source).unwrap();
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
    let mut file = fs::OpenOptions::new().write(true).open(&source).unwrap();
    file.seek(SeekFrom::Start(4096)).unwrap();
    file.write_all(&[1]).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(12345))
        .unwrap();
    drop(file);
    assert_eq!(
        build_wrapper::hash::sampled_file_hash(&source).unwrap(),
        original
    );
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
}

#[test]
fn cargo_workspace_only_scans_selected_dependency_graph() {
    let f = Fixture::new();
    fs::write(
        f.root.join("Cargo.toml"),
        "[workspace]\nmembers=['project','used','unrelated']\nresolver='3'\n",
    )
    .unwrap();
    for name in ["used", "unrelated"] {
        let path = f.root.join(name);
        fs::create_dir_all(path.join("src")).unwrap();
        fs::write(
            path.join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n"),
        )
        .unwrap();
        fs::write(path.join("src/lib.rs"), "pub fn value() -> u32 { 1 }\n").unwrap();
    }
    f.file("Cargo.toml", "[package]\nname='workspace-probe'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nused={path='../used'}\n");
    f.file(
        "src/main.rs",
        "fn main() { println!(\"{}\", used::value()); }\n",
    );
    assert_executed(f.run(&[]));
    // First build can create the workspace lockfile.
    if !f.receipt().exists() {
        assert_executed(f.run(&[]));
    }
    assert_hit(&f, &[], false);
    fs::write(
        f.root.join("unrelated/src/lib.rs"),
        "pub fn value() -> u32 { 2 }\n",
    )
    .unwrap();
    let output = f.command().arg("--debug").output().unwrap();
    let diagnostics = json_debug(&output);
    assert!(
        diagnostics.contains("Cargo dependencies: 2/3 packages"),
        "{diagnostics}"
    );
    assert_eq!(
        status(&report(output, true), Stage::Build),
        StageStatus::UpToDate
    );
    fs::write(
        f.root.join("used/src/lib.rs"),
        "pub fn value() -> u32 { 3 }\n",
    )
    .unwrap();
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
}

#[test]
fn cache_diagnostics_are_opt_in_without_invalidating_receipts() {
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.tool(
        "make",
        "echo make >> \"$CALLS\"; mkdir -p build; echo artifact > build/artifact",
    );

    let first = f.live_command().output().unwrap();
    assert!(first.status.success(), "{first:?}");
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert!(
        stderr.contains("Build system: Make, Environment: Native"),
        "{stderr}"
    );
    assert!(!stderr.contains("Cache:"), "{stderr}");
    assert!(!stderr.contains("Cache miss"), "{stderr}");
    assert!(!stderr.contains("Validation receipt saved"), "{stderr}");
    assert!(f.receipt().is_file());
    let calls = f.calls();

    for (json, recursive) in [(false, false), (true, false), (false, true), (true, true)] {
        for debug in [false, true, false] {
            let mut cmd = f.live_command();
            if json {
                cmd.arg("--json");
            }
            if recursive {
                cmd.arg("--recursive");
            }
            if debug {
                cmd.arg("--debug");
            }
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            let stderr = if json {
                json_debug(&output)
            } else {
                String::from_utf8_lossy(&output.stderr).into_owned()
            };
            assert_eq!(
                stderr.contains("Cache: Opening validation state"),
                debug,
                "{stderr}"
            );
            assert_eq!(stderr.contains("Cache: Build outputs:"), debug, "{stderr}");
            assert_eq!(stderr.contains("Cache hit"), debug, "{stderr}");
            if json {
                let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                let report: RunReport = serde_json::from_value(if recursive {
                    value["projects"][0]["report"].clone()
                } else {
                    value
                })
                .unwrap();
                assert_eq!(status(&report, Stage::Build), StageStatus::UpToDate);
            } else {
                assert!(stderr.contains("Nothing to do."), "{stderr}");
                assert!(
                    stderr.contains("Build system: Make, Environment: Native"),
                    "{stderr}"
                );
            }
            assert_eq!(f.calls(), calls);
        }
    }
}

#[test]
fn persists_sample_memo_and_displays_backend_phase_timings() {
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.file("input.txt", "source");
    f.tool(
        "make",
        "echo make >> \"$CALLS\"; mkdir -p build; echo artifact > build/artifact",
    );
    // Allow a margin for filesystem clock granularity beyond the two-second
    // reuse guard. Its exact nanosecond boundary is tested separately.
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_executed(f.run(&[]));
    let memo = f.receipt().with_file_name("samples-v1.json");
    assert!(memo.is_file());
    let o = f.command().arg("--debug").output().unwrap();
    let diagnostics = json_debug(&o);
    for label in [
        "Effective environment",
        "Wrapper identity",
        "Toolchain and commands",
        "Sources: 2 files, 0 sampled, 2 reused",
        "Build outputs: 1 files",
        "Backend dependency outputs:",
        "Installation evidence",
    ] {
        assert!(diagnostics.contains(label), "{diagnostics}");
    }
    assert_eq!(
        status(&report(o, true), Stage::Build),
        StageStatus::UpToDate
    );
    let source = f.project.join("input.txt");
    let original_time = fs::metadata(&source).unwrap().modified().unwrap();
    f.file("input.txt", "edited"); // same size
    fs::OpenOptions::new()
        .write(true)
        .open(&source)
        .unwrap()
        .set_modified(original_time)
        .unwrap();
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
    fs::write(&memo, "corrupt memo").unwrap();
    assert_hit(&f, &[], false);
}

#[test]
fn nested_conan_project_ignores_unrelated_repository_sources() {
    use std::os::unix::fs::symlink;

    let mut f = Fixture::new();
    let repository = f.project.clone();
    f.project = repository.join("meta-layer/meta-cide/recipes-compress/zlib");
    fs::create_dir_all(&f.project).unwrap();
    f.file("zlib.bb", "inherit simplecmake encapsulate\n");
    f.file("source.c", "original source\n");
    f.file("conanfile.py", "# stub recipe\n");
    f.file("build-wrapper.toml", "[conan]\nlocal_recipes = ['local']\n");
    f.file("local/conanfile.py", "# local dependency recipe\n");

    let classes = repository.join("meta-layer/meta-cide/classes");
    fs::create_dir_all(&classes).unwrap();
    symlink("missing.bbclass", classes.join("mesonproperties.bbclass")).unwrap();
    fs::write(classes.join("unrelated.bbclass"), "class metadata").unwrap();
    git(&repository, &["init", "-b", "main"]);
    // A submodule inside the recipe is a real input; an unrelated
    // submodule elsewhere in the enclosing repository is not.
    let origin = f.root.join("submodule-origin");
    fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-b", "main"]);
    fs::write(origin.join("source.h"), "header").unwrap();
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-m", "initial"]);
    let local_submodule = repository.join("meta-layer/meta-cide/recipes-compress/zlib/vendor");
    let other_submodule = repository.join("other/vendor");
    for path in [&local_submodule, &other_submodule] {
        git(
            &repository,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                origin.to_str().unwrap(),
                path.strip_prefix(&repository).unwrap().to_str().unwrap(),
            ],
        );
    }
    git(&repository, &["add", "."]);
    git(&repository, &["commit", "-m", "initial"]);

    f.tool(
        "conan",
        r#"
echo "$1" >> "$CALLS"
test ! -f "$FAIL"
case "$1" in
profile) echo '["default"]';;
remote) echo '[]';;
build) mkdir -p build; echo artifact > build/artifact;;
esac"#,
    );
    f.tool("python3", r#"printf '{"records":[],"installed":null}\n'"#);
    fs::create_dir(f.root.join("conan-home/p")).unwrap();

    let result = f.command().arg("--debug").output().unwrap();
    let diagnostics = json_debug(&result);
    assert_executed(report(result, true));
    assert!(f.receipt().is_file(), "{diagnostics}");
    assert_hit(&f, &[], false);
    assert_hit(&f, &[], false);

    // Independent edits and repaired links elsewhere in the enclosing
    // checkout must neither run Conan nor invalidate the receipt.
    fs::write(classes.join("unrelated.bbclass"), "changed").unwrap();
    fs::write(classes.join("missing.bbclass"), "now available").unwrap();
    assert_hit(&f, &[], false);
    fs::remove_file(classes.join("missing.bbclass")).unwrap();
    assert_hit(&f, &[], false);
    git(
        &other_submodule,
        &["commit", "--allow-empty", "-m", "unrelated revision"],
    );
    assert_hit(&f, &[], false);
    git(
        &local_submodule,
        &["commit", "--allow-empty", "-m", "new local revision"],
    );
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);

    // The local source, metadata, configured dependency recipes and
    // actual build output still invalidate the receipt.
    for (path, content) in [
        ("source.c", "changed source"),
        ("zlib.bb", "updated metadata"),
        ("local/conanfile.py", "# changed dependency recipe"),
        ("conanfile.py", "# changed root recipe"),
        ("build/artifact", "modified output"),
    ] {
        f.file(path, content);
        assert_executed(f.run(&[]));
        assert_hit(&f, &[], false);
    }
}

#[test]
fn native_conan_source_and_submodule_commit_only_changes_invalidate_receipt() {
    let f = Fixture::new();
    f.file("conanfile.py", "# stub recipe\n");
    f.file("build/projectsetup-source/source.c", "source\n");
    f.file("build/projectsetup-source/.projectsetup-source-id", "pin\n");
    let source = f.project.join("build/projectsetup-source");
    let origin = f.root.join("submodule-origin");
    fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-b", "main"]);
    fs::write(origin.join("source.h"), "header").unwrap();
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-m", "initial"]);
    git(&source, &["init", "-b", "main"]);
    git(
        &source,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            origin.to_str().unwrap(),
            "vendor",
        ],
    );
    git(&source, &["add", "."]);
    git(&source, &["commit", "-m", "initial"]);

    f.tool(
        "conan",
        r#"
echo "$1" >> "$CALLS"
case "$1" in
profile) echo '["default"]';;
remote) echo '[]';;
build) mkdir -p build; echo artifact > build/artifact;;
esac"#,
    );
    f.tool("python3", r#"printf '{"records":[],"installed":null}\n'"#);
    fs::create_dir(f.root.join("conan-home/p")).unwrap();
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
    git(
        &source.join("vendor"),
        &["commit", "--allow-empty", "-m", "new submodule revision"],
    );
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
    git(
        &source,
        &["commit", "--allow-empty", "-m", "new source revision"],
    );
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
}

#[test]
fn conan_dangling_optional_source_link_is_tracked() {
    use std::os::unix::fs::symlink;

    let f = Fixture::new();
    f.file("conanfile.py", "# stub recipe\n");
    let target = f.root.join("optional-justfile");
    symlink(&target, f.project.join("Justfile")).unwrap();
    f.tool(
        "conan",
        r#"
echo "$1" >> "$CALLS"
case "$1" in
profile) echo '["default"]';;
remote) echo '[]';;
build) mkdir -p build; echo artifact > build/artifact;;
esac"#,
    );
    f.tool("python3", r#"printf '{"records":[],"installed":null}\n'"#);
    fs::create_dir(f.root.join("conan-home/p")).unwrap();

    let result = f.command().arg("--debug").output().unwrap();
    let diagnostics = json_debug(&result);
    assert_executed(report(result, true));
    assert!(f.receipt().is_file(), "{diagnostics}");
    assert_hit(&f, &[], false);
    // A formerly absent target becoming available is a source change.
    fs::write(&target, "default:").unwrap();
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
    fs::write(&target, "changed:").unwrap();
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
    fs::remove_file(&target).unwrap();
    assert_executed(f.run(&[]));
    assert_hit(&f, &[], false);
}

#[test]
fn conan_inventory_excludes_work_trees_and_tracks_published_packages() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    f.file("conanfile.py", "# stub recipe\n");
    f.file("test_package/conanfile.py", "# stub package test\n");
    f.file("build/meson/old-artifact", "old build");
    // Simulate transient Conan work trees and an exported package with a
    // legitimately dangling optional symlink.
    let store = f.root.join("conan-home/p");
    let recipe = store.join("dependency/e");
    let binary = store.join("b/dependency/p");
    let scratch = store.join("b/dependency/b");
    let sources = store.join("dependency/s");
    for dir in [&recipe, &binary, &scratch, &sources, &store.join("t")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(recipe.join("conanfile.py"), "recipe").unwrap();
    fs::write(binary.join("libdependency.a"), "binary").unwrap();
    symlink("missing-file", scratch.join("broken-link")).unwrap();
    symlink("missing-file", sources.join("broken-link")).unwrap();
    symlink("missing-file", binary.join("optional-link")).unwrap();
    for index in 0..500 {
        fs::write(scratch.join(format!("object-{index}")), "scratch").unwrap();
    }

    f.tool(
        "conan",
        r#"
echo "$1" >> "$CALLS"
case "$1" in
profile) echo '["default"]';;
build) mkdir -p build/install-release; echo configured > build/install-release/config; echo artifact > build/install-release/artifact;;
export-pkg)
    mkdir -p "$CONAN_HOME/p/b/pkg/p" test_package/build test_package/generators
    echo installed > "$CONAN_HOME/p/b/pkg/p/binary"
    echo generated > test_package/build/artifact
    echo generated > test_package/generators/toolchain;;
esac"#,
    );
    f.tool(
        "python3",
        r#"printf '{"records":[["recipe","dependency/1#r","%s/p/dependency/e"],["sources","dependency/1#r","%s/p/dependency/es"],["package","dependency/1#r:id#p","%s/p/b/dependency/p"],["package","stub/1#r:id#p","%s/p/b/pkg/p"]],"installed":"%s/p/b/pkg/p"}\n' "$CONAN_HOME" "$CONAN_HOME" "$CONAN_HOME" "$CONAN_HOME" "$CONAN_HOME""#,
    );
    let args = ["--install"];
    let result = f.command().arg("--debug").args(args).output().unwrap();
    let diagnostics = json_debug(&result);
    assert_executed(report(result, true));
    assert!(f.receipt().is_file(), "{diagnostics}");
    assert!(
        diagnostics.contains("Backend dependency outputs: 4 files"),
        "{diagnostics}"
    );
    assert!(
        f.receipt()
            .starts_with(f.project.join("build/install-release/.build-wrapper-cache"))
    );
    assert_hit(&f, &args, true);

    // Updates in the work tree are irrelevant; actual installed artifact
    // mutations, recipe changes and a dangling link becoming valid are not.
    fs::write(scratch.join("object-0"), "new").unwrap();
    fs::write(sources.join("more-source"), "new").unwrap();
    let unrelated = store.join("b/unrelated/p");
    fs::create_dir_all(&unrelated).unwrap();
    for index in 0..500 {
        fs::write(unrelated.join(format!("unrelated-{index}")), "unrelated").unwrap();
    }
    fs::write(store.join("cache.sqlite3"), "unrelated index update").unwrap();
    f.file("test_package/build/artifact", "generated again");
    assert_hit(&f, &args, true);
    fs::write(binary.join("libdependency.a"), "updated binary").unwrap();
    assert_executed(f.run(&args));
    assert_hit(&f, &args, true);
    fs::write(binary.join("missing-file"), "new link target").unwrap();
    assert_executed(f.run(&args));
    assert_hit(&f, &args, true);
    fs::write(recipe.join("conanfile.py"), "updated recipe").unwrap();
    assert_executed(f.run(&args));
    assert_hit(&f, &args, true);
    fs::remove_file(store.join("b/pkg/p/binary")).unwrap();
    assert_executed(f.run(&args));
    assert_hit(&f, &args, true);
}

#[test]
fn upgrades_legacy_cache_into_build_directory_without_new_source_files() {
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.file(".build-wrapper-cache/state.json", "old receipt");
    f.file(".build-wrapper-cache/samples-v1.json", "old samples");
    f.file(".build-wrapper-cache/state.123.tmp", "interrupted write");
    f.tool("make", "mkdir -p build; echo artifact > build/artifact");
    assert_executed(f.run(&[]));
    assert!(!f.project.join(".build-wrapper-cache").exists());
    assert!(
        f.receipt()
            .starts_with(f.project.join("build/.build-wrapper-cache"))
    );
    assert_hit(&f, &[], false);
    f.run(&["--clean"]);
    assert!(!f.project.join("build/.build-wrapper-cache").exists());
}

#[test]
fn cargo_structured_errors_survive_erroronly_without_additional_commands() {
    let f = Fixture::new();
    f.file("Cargo.toml", "[package]\nname='diagnostic-stub'\nversion='0.1.0'\n");
    f.file("src/lib.rs", "broken\n");
    f.file("src/other.rs", "pub const missing_symbol: i32 = 1;\n");
    let metadata = serde_json::json!({
        "target_directory": f.project.join("target"),
        "workspace_root": f.project,
        "packages": [{"manifest_path": f.project.join("Cargo.toml"), "source": null}]
    });
    let event = serde_json::json!({
        "reason": "compiler-message",
        "package_id": "diagnostic-stub",
        "manifest_path": f.project.join("Cargo.toml"),
        "target": {"name": "diagnostic-stub", "src_path": f.project.join("src/lib.rs")},
        "message": {
            "message": "cannot find value `missing_symbol` in this scope", "level": "error", "code": {"code": "E0425"},
            "spans": [{
                "file_name": "src/lib.rs", "line_start": 1, "column_start": 1,
                "line_end": 1, "column_end": 7, "is_primary": true
            }]
        }
    });
    // The stand-in rejects a missing JSON flag, emits the event once, and
    // records actual build/lint/test invocations separately from metadata.
    f.tool("cargo", &format!(r#"
case "$1" in
metadata) printf '%s\n' '{metadata}'; exit 0;;
-V) printf 'cargo 1.99\n'; exit 0;;
esac
echo "$1" >> "$CALLS"
case " $* " in *" --message-format=json "*) ;; *) exit 90;; esac
mkdir -p target
printf 'target/file.o: %s/src/lib.rs %s/src/other.rs\n' "$PWD" "$PWD" > target/file.d
printf '%s\n' '{event}'
echo ordinary-stderr >&2
exit 1"#));
    let result = report(f.command().args(["--erroronly", "--force"]).output().unwrap(), false);
    let failure = result.first_failure().unwrap();
    assert_eq!(failure.stage, Stage::Build);
    assert_eq!(failure.exit_code, Some(1));
    assert!(failure.stdout.is_empty());
    assert!(failure.stderr.contains("ordinary-stderr"));
    assert_eq!(failure.diagnostics.len(), 1);
    let diagnostic = &failure.diagnostics[0];
    assert_eq!(diagnostic.file, Some(f.project.join("src/lib.rs")));
    assert_eq!(diagnostic.code.as_deref(), Some("E0425"));
    assert_eq!(diagnostic.symbols[0].name, "missing_symbol");
    assert_eq!(diagnostic.symbols[0].candidate_files, vec![f.project.join("src/other.rs")]);
    assert_eq!(diagnostic.dependencies.transitive, vec![f.project.join("src/other.rs")]);
    assert!(!diagnostic.dependencies.complete);
    assert_eq!(f.calls(), "build\n");
    assert_eq!(status(&result, Stage::Test), StageStatus::NotRun);
    assert!(!f.receipt().exists());
}

#[test]
fn cpp_warnings_are_not_replayed_or_rebuilt_on_cache_hit() {
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.file("main.c", "int main(void) { return 0; }\n");
    f.file("include.h", "");
    f.tool("make", r#"
echo make >> "$CALLS"
mkdir -p build
echo 'build/main.o: main.c include.h' > build/main.d
echo 'main.c:1:1: warning: test warning [-Wunused]' 
echo artifact > build/main.o
"#);
    let first = f.run(&[]);
    let build = first.stages.iter().find(|stage| stage.stage == Stage::Build).unwrap();
    assert_eq!(build.diagnostics.len(), 1);
    assert_eq!(build.diagnostics[0].file, Some(f.project.join("main.c")));
    assert_eq!(build.diagnostics[0].dependencies.transitive, vec![f.project.join("include.h")]);
    assert!(f.receipt().is_file());
    let calls = f.calls();
    let result = report(f.command().args(["--debug", "--erroronly"]).output().unwrap(), true);
    assert_eq!(status(&result, Stage::Build), StageStatus::UpToDate);
    assert!(result.stages.iter().all(|stage| stage.diagnostics.is_empty()));
    assert_eq!(f.calls(), calls);
}

#[test]
fn diagnostic_observer_preserves_the_input_fingerprint() {
    use build_wrapper::{BltRunner, BuildSystem, ExecutionEnvironment, cache::ValidationCache};
    use std::path::Path;
    use std::sync::Mutex;

    let f = Fixture::new();
    f.file("Makefile", "all:\n\t@echo build\n");
    let system = BuildSystem::Make;
    let target = Path::new("build");
    let runner = BltRunner::new(&f.project, system.commands(&f.project, target));
    let environment = ExecutionEnvironment::Native;
    let messages = Mutex::new(Vec::new());
    let observe = |message: std::fmt::Arguments<'_>| {
        messages.lock().unwrap().push(message.to_string());
    };
    let cache = ValidationCache::new(&runner, system, target, &environment)
        .unwrap()
        .with_progress_observer(&observe);
    let baseline = cache.input_before().unwrap();
    assert!(messages.lock().unwrap().is_empty());
    let cache = cache.with_diagnostics(true);
    assert_eq!(cache.input_before().unwrap(), baseline);
    assert!(messages.lock().unwrap().iter().any(|message| {
        message.starts_with("Cache: Effective environment (")
    }));
}

#[test]
fn no_cache_does_not_probe_fingerprints_or_create_state() {
    let f = Fixture::new();
    f.file("Cargo.toml", "[package]\nname='no-cache-stub'\nversion='0.1.0'\n");
    f.tool("cargo", r#"
echo "$1" >> "$CALLS"
case "$1" in
build) mkdir -p target; echo artifact > target/artifact;;
clippy|test) ;;
*) echo "unexpected cache probe: $1" >&2; exit 1;;
esac"#);
    f.tool("rustc", r#"echo rustc >> "$CALLS"; exit 1"#);
    for extra in [vec![], vec!["--force"]] {
        let output = f.command().args(["--target", "target", "--no-cache", "--debug"])
            .args(extra).output().unwrap();
        let debug = json_debug(&output);
        assert!(debug.contains("Cache bypassed: --no-cache"), "{debug}");
        assert!(!debug.contains("fingerprint"), "{debug}");
        assert_executed(report(output, true));
        assert!(!f.project.join("target/.build-wrapper-cache").exists());
    }
    assert_eq!(f.calls(), "build\nclippy\ntest\nbuild\nclippy\ntest\n");
}

#[test]
fn recursive_no_cache_remains_uncached() {
    let f = Fixture::new();
    f.file("Makefile", "all:\n");
    f.tool("make", r#"echo make >> "$CALLS"; mkdir -p build; echo artifact > build/artifact"#);
    for _ in 0..2 {
        let output = f.command().args(["--recursive", "--no-cache", "--debug"]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(json_debug(&output).contains("Cache bypassed: --no-cache"));
        assert!(!f.project.join("build/.build-wrapper-cache").exists());
    }
    assert!(!f.calls().is_empty());
}

#[test]
fn standalone_test_with_disabled_policy_leaves_existing_receipt_unchanged() {
    let f = Fixture::new();
    f.file("pom.xml", "<project/>");
    f.tool("mvn", r#"echo "$1" >> "$CALLS"; mkdir -p target; echo artifact > target/artifact"#);
    assert_executed(f.run(&[]));
    let receipt = f.receipt();
    let before = fs::read(&receipt).unwrap();
    let calls = f.calls();
    let report = f.run(&["--test", "--force", "--no-cache"]);
    assert_eq!(report.stages.len(), 1);
    assert_eq!(report.stages[0].stage, Stage::Test);
    assert_eq!(f.calls(), format!("{calls}test\n"));
    assert_eq!(fs::read(receipt).unwrap(), before);
}
