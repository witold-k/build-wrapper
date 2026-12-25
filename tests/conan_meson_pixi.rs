// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use build_wrapper::{BuildSystem, RunReport, Stage, StageStatus};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "build-wrapper-meson-conan-pixi-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
    fn write_executable(&self, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = self.0.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let executable = bin.join(name);
        fs::write(&executable, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }
    fn run(&self, args: &[&str]) -> Output {
        let path = std::env::join_paths(std::iter::once(self.0.join("bin")).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&self.0)
            .args(args)
            .arg("--json")
            .env("PATH", path)
            .env("PIXI_BIN", self.0.join("bin/pixi"))
            .env("CONAN_HOME", self.0.join("conan-home"))
            .output()
            .unwrap()
    }
    fn tools(&self) {
        fs::write(
            self.0.join("conanfile.txt"),
            "[generators]\nMesonToolchain\nVirtualBuildEnv\n",
        )
        .unwrap();
        fs::write(self.0.join("meson.build"), "project('fixture', 'c')\n").unwrap();
        self.write_executable("pixi", "test \"$1\" = run || exit 98\ntest \"$2\" = --manifest-path || exit 97\ntest -f \"$3\" || exit 96\ntest \"$4\" = --executable || exit 95\nshift 4\ntest \"$1\" = -- || exit 94\nshift\nexport TEST_PIXI=activated\nexec \"$@\"");
        fs::create_dir_all(self.0.join("recipes/local tool")).unwrap();
        fs::write(self.0.join("recipes/local tool/conanfile.py"), "").unwrap();
        fs::write(
            self.0.join("build-wrapper.toml"),
            "[conan]\nlocal_recipes = ['recipes/local tool']\n",
        )
        .unwrap();
        self.write_executable(
            "conan",
            r#"test "$TEST_PIXI" = activated || exit 91
case "$1" in
profile)
    case "$2" in
    list)
        test "$3" = --format=json || exit 90
        if [ -f profile ]; then printf '{"profiles":["default"]}'; else printf '{"profiles":[]}'; fi
        ;;
    detect)
        test "$#" = 2 || exit 89
        test ! -f profile || exit 88
        printf 'detected' > profile
        ;;
    *) exit 87 ;;
    esac
    ;;
export)
    test -f profile || exit 86
    test -f "$2/conanfile.py" || exit 85
    touch exported
    ;;
install)
    test -f exported || exit 84
    test "$2" = . || exit 83
    test "$3" = --output-folder || exit 82
    mkdir -p "$4"
    printf '[binaries]\n' > "$4/conan_meson_native.ini"
    printf 'CONAN\n'
    ;;
*) exit 81 ;;
esac"#,
        );
        self.write_executable("meson", "test \"$TEST_PIXI\" = activated || exit 91\naction=$1\nif [ \"$action\" = setup ]; then\n    target=$2\n    test \"$3\" = --native-file || exit 88\n    test -f \"$4\" || exit 87\n    mkdir -p \"$target/meson-private\" \"$target/meson-info\"\n    touch \"$target/meson-private/coredata.dat\"\n    printf '[]\\n' > \"$target/meson-info/intro-targets.json\"\nfi\nprintf 'MESON:%s\\n' \"$action\"");
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
#[test]
fn meson_conan_project_uses_pixi_and_runs_dependencies_first() {
    let f = Fixture::new();
    f.tools();
    fs::write(f.0.join("pixi.toml"), "[workspace]\nname = 'test'\n").unwrap();
    assert_eq!(BuildSystem::detect(&f.0), Some(BuildSystem::Meson));

    let output = f.run(&[]);
    assert!(output.status.success(), "{output:?}");
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report.stages.iter().map(|s| s.stage).collect::<Vec<_>>(),
        [
            Stage::ProfileCheck,
            Stage::ProfileDetect,
            Stage::RecipeExport,
            Stage::Prepare,
            Stage::Setup,
            Stage::Build,
            Stage::Lint,
            Stage::Test
        ]
    );
    assert_eq!(report.stages[3].stdout, "CONAN\n");
    assert_eq!(report.stages[4].stdout, "MESON:setup\n");
    assert_eq!(report.stages[5].stdout, "MESON:compile\n");
    assert_eq!(report.stages[6].status, StageStatus::Skipped);
    fs::write(f.0.join("profile"), "custom profile").unwrap();

    let second = f.run(&[]);
    assert!(second.status.success(), "{second:?}");
    let second: RunReport = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second.stages[1].status, StageStatus::Skipped);
    assert_eq!(second.stages[2].status, StageStatus::Succeeded);
    assert_eq!(second.stages[3].status, StageStatus::Succeeded);
    assert_eq!(second.stages[4].status, StageStatus::Skipped);
    assert_eq!(second.stages[5].status, StageStatus::Succeeded);
    assert_eq!(
        fs::read_to_string(f.0.join("profile")).unwrap(),
        "custom profile"
    );
}

#[cfg(unix)]
#[test]
fn shared_pixi_manifest_can_be_selected_explicitly() {
    let f = Fixture::new();
    f.tools();
    let shared = f.0.join("shared-pixi");
    fs::create_dir(&shared).unwrap();
    let manifest = shared.join("pixi.toml");
    fs::write(&manifest, "[workspace]\nname = 'shared'\n").unwrap();

    let output = f.run(&["--pixi-manifest", manifest.to_str().unwrap()]);
    assert!(output.status.success(), "{output:?}");
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.stages[0].stage, Stage::ProfileCheck);
    assert_eq!(
        report.stages[0].command.as_ref().unwrap().program,
        f.0.join("bin/pixi").to_str().unwrap()
    );
    assert_eq!(report.stages[4].stage, Stage::Setup);
}

#[cfg(unix)]
#[test]
fn dependency_install_failure_prevents_meson_execution() {
    let f = Fixture::new();
    f.tools();
    fs::write(f.0.join("pixi.toml"), "[workspace]\nname = 'test'\n").unwrap();
    f.write_executable(
        "conan",
        r#"case "$1" in
profile) printf '{"profiles":["default"]}';;
export) exit 0;;
install) exit 17;;
esac"#,
    );

    let output = f.run(&[]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.stages[3].stage, Stage::Prepare);
    assert_eq!(report.stages[3].exit_code, Some(17));
    assert!(
        report.stages[4..]
            .iter()
            .all(|s| s.status == StageStatus::NotRun)
    );
}

#[cfg(unix)]
#[test]
fn python_conan_recipe_retains_conan_priority_and_text_only_remains_safe() {
    let f = Fixture::new();
    f.tools();
    fs::write(f.0.join("conanfile.py"), "").unwrap();
    assert_eq!(BuildSystem::detect(&f.0), Some(BuildSystem::Conan));
    fs::remove_file(f.0.join("conanfile.py")).unwrap();
    fs::remove_file(f.0.join("meson.build")).unwrap();
    assert_eq!(BuildSystem::detect(&f.0), Some(BuildSystem::Conan));
    assert_eq!(f.run(&[]).status.code(), Some(2));
}

#[cfg(unix)]
#[test]
fn bootstrap_failures_stop_the_pipeline() {
    for (script, stage) in [
        ("exit 13", Stage::ProfileCheck),
        ("printf 'not json'", Stage::ProfileCheck),
        (
            r#"if [ "$2" = list ]; then printf '[]'; else exit 14; fi"#,
            Stage::ProfileDetect,
        ),
        (
            r#"if [ "$1" = profile ]; then printf '["default"]'; else exit 15; fi"#,
            Stage::RecipeExport,
        ),
    ] {
        let f = Fixture::new();
        f.tools();
        fs::write(f.0.join("pixi.toml"), "").unwrap();
        f.write_executable("conan", script);
        let output = f.run(&[]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report.first_failure().unwrap().stage, stage);
        assert!(
            report
                .stages
                .iter()
                .filter(|s| matches!(
                    s.stage,
                    Stage::Prepare | Stage::Setup | Stage::Build | Stage::Test
                ))
                .all(|s| s.status == StageStatus::NotRun)
        );
    }
}

#[cfg(unix)]
#[test]
fn invalid_local_recipe_is_rejected_before_bootstrap() {
    let f = Fixture::new();
    f.tools();
    fs::write(f.0.join("pixi.toml"), "").unwrap();
    fs::write(
        f.0.join("build-wrapper.toml"),
        "[conan]\nlocal_recipes = ['missing']\n",
    )
    .unwrap();
    assert_eq!(f.run(&[]).status.code(), Some(2));
    assert!(!f.0.join("profile").exists());
}

#[cfg(unix)]
#[test]
fn install_runs_release_cargo_pipeline_and_never_installs_after_failure() {
    for fail in ["none", "build", "clippy", "test", "install"] {
        let f = Fixture::new();
        fs::write(f.0.join("Cargo.toml"), "").unwrap();
        fs::write(f.0.join("fail"), fail).unwrap();
        f.write_executable(
            "cargo",
            r#"action=$1
printf '%s\n' "$action" >> calls
case "$action" in
build|clippy|test)
    case " $* " in *" --release "*) ;; *) exit 97;; esac
    ;;
install)
    test "$2" = --path && test "$3" = . && test "$4" = --target-dir || exit 96
    ;;
*) exit 95;;
esac
test "$action" != "$(cat fail)""#,
        );
        let output = f.run(&["--environment", "native", "--target", "target", "--install"]);
        let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
        let calls = fs::read_to_string(f.0.join("calls")).unwrap();
        let install = report.stages.last().unwrap();
        assert_eq!(install.stage, Stage::Install);
        if fail == "none" {
            assert!(output.status.success(), "{output:?}");
            assert_eq!(calls, "build\nclippy\ntest\ninstall\n");
            assert_eq!(install.status, StageStatus::Succeeded);
        } else {
            assert_eq!(output.status.code(), Some(1));
            if fail == "install" {
                assert_eq!(install.status, StageStatus::Failed);
            } else {
                assert!(!calls.contains("install"));
                assert_eq!(install.status, StageStatus::NotRun);
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn actual_conan_bootstraps_empty_cache_and_preserves_profile() {
    if !Command::new("conan")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("skipping: Conan 2 unavailable");
        return;
    }
    let f = Fixture::new();
    f.tools();
    fs::remove_file(f.0.join("bin/conan")).unwrap();
    fs::write(f.0.join("pixi.toml"), "").unwrap();
    fs::write(
        f.0.join("recipes/local tool/conanfile.py"),
        "from conan import ConanFile\nclass LocalTool(ConanFile):\n    name = 'local_tool'\n    version = '1.0'\n    package_type = 'application'\n",
    ).unwrap();
    fs::write(
        f.0.join("conanfile.txt"),
        "[tool_requires]\nlocal_tool/1.0\n[generators]\nMesonToolchain\nVirtualBuildEnv\n",
    )
    .unwrap();
    let disabled = Command::new("conan")
        .args(["remote", "disable", "conancenter"])
        .env("CONAN_HOME", f.0.join("conan-home"))
        .output()
        .unwrap();
    assert!(disabled.status.success(), "{disabled:?}");
    let first = f.run(&[]);
    assert!(first.status.success(), "{first:?}");
    let profile = f.0.join("conan-home/profiles/default");
    let mut contents = fs::read_to_string(&profile).unwrap();
    contents.push_str("\n# user-owned comment\n");
    fs::write(&profile, &contents).unwrap();
    let second = f.run(&[]);
    assert!(second.status.success(), "{second:?}");
    let report: RunReport = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(report.stages[1].status, StageStatus::Skipped);
    assert_eq!(fs::read_to_string(profile).unwrap(), contents);
}
