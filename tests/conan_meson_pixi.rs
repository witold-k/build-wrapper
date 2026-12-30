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
            .arg("--json")
            .args(args)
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
    test "$#" = 5 && test "$5" = --build=missing || exit 80
    mkdir -p "$4"
    printf '[binaries]\n' > "$4/conan_meson_native.ini"
    printf 'CONAN\n'
    ;;
*) exit 81 ;;
esac"#,
        );
        self.write_executable(
            "meson",
            r#"test "$TEST_PIXI" = activated || exit 91
action=$1
printf '%s\n' "$action" >> meson-calls
if [ "$action" = setup ]; then
    target=$2
    shift 2
    native=
    while [ "$#" -gt 0 ]; do
        if [ "$1" = --native-file ]; then
            shift
            native=$1
        fi
        shift
    done
    test -f "$native" || exit 87
    mkdir -p "$target/meson-private" "$target/meson-info"
    touch "$target/meson-private/coredata.dat"
    printf '[]\n' > "$target/meson-info/intro-targets.json"
fi
printf 'MESON:%s\n' "$action""#,
        );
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
fn configure_only_prepares_conan_and_reconfigures_meson_without_building() {
    let f = Fixture::new();
    f.tools();
    fs::write(f.0.join("pixi.toml"), "").unwrap();

    for (board, existing) in [("te0821_te0701", false), ("te0821_te0706", true)] {
        let board_arg = format!("-Dboard={board}");
        let output = f.run(&["--configure", "--", &board_arg]);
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
            ]
        );
        assert_eq!(
            report.stages[1].status,
            if existing {
                StageStatus::Skipped
            } else {
                StageStatus::Succeeded
            }
        );
        let prepare = report.stages[3].command.as_ref().unwrap();
        let setup = report.stages[4].command.as_ref().unwrap();
        assert!(!prepare.args.contains(&board_arg));
        assert!(setup.args.contains(&board_arg));
        assert!(setup.args.contains(&"--native-file".to_owned()));
        assert_eq!(setup.args.contains(&"--reconfigure".to_owned()), existing);
        assert!(f.0.join("build/conan_meson_native.ini").is_file());
        assert_eq!(report.stages[4].stdout, "MESON:setup\n");
        fs::write(f.0.join("profile"), "user-owned profile").unwrap();
    }
    assert_eq!(
        fs::read_to_string(f.0.join("profile")).unwrap(),
        "user-owned profile"
    );
    assert_eq!(
        fs::read_to_string(f.0.join("meson-calls")).unwrap(),
        "setup\nsetup\n"
    );

    // A normal build uses the configuration instead of running setup again.
    let output = f.run(&[]);
    assert!(output.status.success(), "{output:?}");
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.stages[4].status, StageStatus::Skipped);
    assert_eq!(report.stages[5].stage, Stage::Build);
}

#[cfg(unix)]
#[test]
fn configure_only_failure_stops_before_meson_and_reports_stage() {
    for (script, stage) in [
        ("exit 13", Stage::ProfileCheck),
        (
            r#"if [ "$2" = list ]; then printf '[]'; else exit 14; fi"#,
            Stage::ProfileDetect,
        ),
        (
            r#"if [ "$1" = profile ]; then printf '["default"]'; else exit 15; fi"#,
            Stage::RecipeExport,
        ),
        (
            r#"case "$1" in profile) printf '["default"]';; export) exit 0;; install) exit 17;; esac"#,
            Stage::Prepare,
        ),
    ] {
        let f = Fixture::new();
        f.tools();
        fs::write(f.0.join("pixi.toml"), "").unwrap();
        f.write_executable("conan", script);
        let output = f.run(&["--configure", "--", "-Dboard=te0821_te0701"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report.first_failure().unwrap().stage, stage);
        assert_eq!(report.stages.last().unwrap().stage, Stage::Setup);
        assert_eq!(report.stages.last().unwrap().status, StageStatus::NotRun);
        assert!(!f.0.join("meson-calls").exists());
    }
}

#[cfg(unix)]
#[test]
fn configure_only_meson_failure_does_not_run_build() {
    let f = Fixture::new();
    f.tools();
    fs::write(f.0.join("pixi.toml"), "").unwrap();
    f.write_executable("meson", "printf '%s\n' \"$1\" >> meson-calls; exit 23");
    let output = f.run(&["--configure", "--", "-Dboard=te0821_te0701"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    let failure = report.first_failure().unwrap();
    assert_eq!(failure.stage, Stage::Setup);
    assert_eq!(failure.exit_code, Some(23));
    assert_eq!(report.stages.last().unwrap().stage, Stage::Setup);
    assert_eq!(
        fs::read_to_string(f.0.join("meson-calls")).unwrap(),
        "setup\n"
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
fn meson_install_prepares_conan_dependencies_in_release_and_builds_once() {
    let f = Fixture::new();
    f.tools();
    fs::write(f.0.join("pixi.toml"), "").unwrap();
    f.write_executable(
        "conan",
        r#"test "$TEST_PIXI" = activated || exit 91
case "$1" in
profile) printf '["default"]'; exit 0 ;;
export) exit 0 ;;
install)
    test "$2" = . && test "$3" = --output-folder || exit 90
    test "$#" = 7 && test "$5" = --build=missing &&
        test "$6" = -s:h && test "$7" = build_type=Release || exit 89
    mkdir -p "$4"
    printf '[binaries]\n' > "$4/conan_meson_native.ini"
    printf 'install\n' >> conan-calls
    ;;
*) exit 88 ;;
esac"#,
    );
    let output = f.run(&["--install"]);
    assert!(output.status.success(), "{output:?}");
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        fs::read_to_string(f.0.join("conan-calls")).unwrap(),
        "install\n"
    );
    assert_eq!(
        fs::read_to_string(f.0.join("meson-calls")).unwrap(),
        "setup\ncompile\ninstall\n"
    );
    let setup = report
        .stages
        .iter()
        .find(|s| s.stage == Stage::Setup)
        .unwrap();
    assert!(
        setup
            .command
            .as_ref()
            .unwrap()
            .args
            .iter()
            .any(|a| a == "--buildtype=release")
    );
    let install = report.stages.last().unwrap();
    assert_eq!(install.status, StageStatus::Succeeded);
    assert!(
        install
            .command
            .as_ref()
            .unwrap()
            .args
            .iter()
            .any(|a| a == "--no-rebuild")
    );
}

#[cfg(unix)]
#[test]
fn install_runs_single_release_cargo_build_and_never_installs_after_failure() {
    for fail in ["none", "clippy", "test", "install"] {
        let f = Fixture::new();
        fs::write(f.0.join("Cargo.toml"), "").unwrap();
        fs::write(f.0.join("fail"), fail).unwrap();
        f.write_executable(
            "cargo",
            r#"action=$1
printf '%s\n' "$action" >> calls
case "$action" in
clippy|test)
    case " $* " in *" --release "*) ;; *) exit 97;; esac
    ;;
install)
    test "$2" = --path && test "$3" = . && test "$4" = --target-dir || exit 96
    test "$6" = --profile && test "$7" = release && test "$8" = --locked || exit 94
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
            assert_eq!(calls, "clippy\ntest\ninstall\n");
            assert_eq!(
                report
                    .stages
                    .iter()
                    .find(|s| s.stage == Stage::Build)
                    .unwrap()
                    .status,
                StageStatus::Skipped
            );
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

#[cfg(unix)]
#[test]
fn actual_conan_meson_configuration_selects_board_without_project_build() {
    for tool in ["conan", "meson", "ninja", "cc"] {
        if !Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
        {
            eprintln!("skipping: {tool} unavailable");
            return;
        }
    }
    let f = Fixture::new();
    f.tools();
    fs::remove_file(f.0.join("bin/conan")).unwrap();
    fs::remove_file(f.0.join("bin/meson")).unwrap();
    fs::write(f.0.join("pixi.toml"), "").unwrap();
    fs::write(
        f.0.join("meson.build"),
        "project('fixture', 'c')\nprobe = executable('probe', 'main.c')\ntest('probe', probe)\n",
    )
    .unwrap();
    fs::write(
        f.0.join("meson_options.txt"),
        "option('board', type: 'combo', choices: ['te0821_te0701', 'te0821_te0706'])\n",
    )
    .unwrap();
    fs::write(f.0.join("main.c"), "int main(void) { return 0; }\n").unwrap();
    fs::write(
        f.0.join("recipes/local tool/conanfile.py"),
        "from conan import ConanFile\nclass LocalTool(ConanFile):\n    name = 'local_tool'\n    version = '1.0'\n    package_type = 'application'\n",
    )
    .unwrap();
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

    for board in ["te0821_te0701", "te0821_te0706"] {
        let board_arg = format!("-Dboard={board}");
        let output = f.run(&["--configure", "--", &board_arg]);
        assert!(output.status.success(), "{output:?}");
        let options: Vec<serde_json::Value> = serde_json::from_slice(
            &fs::read(f.0.join("build/meson-info/intro-buildoptions.json")).unwrap(),
        )
        .unwrap();
        let option = options.iter().find(|o| o["name"] == "board").unwrap();
        assert_eq!(option["value"], board);
        assert!(!f.0.join("build/probe").exists());
    }
    let output = f.run(&[]);
    assert!(output.status.success(), "{output:?}");
    assert!(f.0.join("build/probe").is_file());
}

#[cfg(unix)]
#[test]
fn conan_meson_runs_registered_tests_as_separate_stage() {
    let f = Fixture::new();
    f.tools();
    fs::remove_file(f.0.join("conanfile.txt")).unwrap();
    fs::write(f.0.join("conanfile.py"), "").unwrap();
    fs::write(f.0.join("pixi.toml"), "").unwrap();
    fs::write(f.0.join("profile"), "already detected").unwrap();
    f.write_executable(
        "conan",
        r#"test "$TEST_PIXI" = activated || exit 91
case "$1" in
profile)
  if [ "$2" = list ]; then printf '{"profiles":["default"]}'; else exit 88; fi ;;
export) exit 0 ;;
install) mkdir -p build/generators; exit 0 ;;
build)
  mkdir -p build/meson/meson-info
  rm -f build/meson/meson-info/intro-tests.json
  if [ -f tests-inventory ]; then
    cp tests-inventory build/meson/meson-info/intro-tests.json
  fi
  exit 0 ;;
*) exit 89 ;;
esac"#,
    );
    fs::write(f.0.join("tests-inventory"), r#"[{"name":"allocctest"}]"#).unwrap();

    let result = f.run(&[]);
    assert!(result.status.success(), "{result:?}");
    let report: RunReport = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report.stages.last().unwrap().stage, Stage::Test);
    assert_eq!(report.stages.last().unwrap().status, StageStatus::Succeeded);
    assert_eq!(
        fs::read_to_string(f.0.join("meson-calls")).unwrap(),
        "test\n"
    );

    fs::write(f.0.join("tests-inventory"), "[]").unwrap();
    let result = f.run(&[]);
    assert!(result.status.success(), "{result:?}");
    let report: RunReport = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report.stages.last().unwrap().status, StageStatus::Skipped);
    assert_eq!(
        fs::read_to_string(f.0.join("meson-calls")).unwrap(),
        "test\n"
    );

    fs::remove_file(f.0.join("tests-inventory")).unwrap();
    let result = f.run(&[]);
    assert!(result.status.success(), "{result:?}");
    let report: RunReport = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report.stages.last().unwrap().status, StageStatus::Skipped);

    fs::write(f.0.join("tests-inventory"), "invalid json").unwrap();
    let result = f.run(&[]);
    assert!(!result.status.success());
    let report: RunReport = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report.stages.last().unwrap().status, StageStatus::Failed);
}

#[cfg(unix)]
#[test]
fn conan_install_exports_release_package_only_after_successful_tests() {
    for fail in ["none", "build", "test", "export-pkg"] {
        let f = Fixture::new();
        f.tools();
        fs::remove_file(f.0.join("conanfile.txt")).unwrap();
        fs::write(f.0.join("conanfile.py"), "").unwrap();
        fs::write(f.0.join("pixi.toml"), "").unwrap();
        fs::write(f.0.join("fail"), fail).unwrap();
        f.write_executable(
            "conan",
            r#"test "$TEST_PIXI" = activated || exit 91
case "$1" in
profile) printf '["default"]'; exit 0 ;;
export) exit 0 ;;
build|export-pkg)
    action=$1
    printf '%s\n' "$action" >> calls
    test "$2" = . && test "$3" = --output-folder || exit 90
    target=$4
    test "$target" = "$PWD/build/install-release" || exit 89
    shift 4
    case "$action" in
        build) test "$1" = --build=missing || exit 88; shift ;;
    esac
    test "$#" = 4 && test "$1" = -o:h && test "$2" = 'fixture/*:shared=False' &&
        test "$3" = -s:h && test "$4" = build_type=Release || exit 87
    test "$action" != "$(cat fail)" || exit 86
    if [ "$action" = build ]; then
        mkdir -p "$target/meson/meson-info"
        printf '[{"name":"fixture"}]' > "$target/meson/meson-info/intro-tests.json"
    elif [ "$action" = export-pkg ]; then
        test -f tested || exit 85
    fi
    ;;
*) exit 84 ;;
esac"#,
        );
        f.write_executable(
            "meson",
            r#"test "$TEST_PIXI" = activated || exit 91
test "$1" = test && test "$2" = -C &&
    test "$3" = "$PWD/build/install-release/meson" || exit 90
printf 'test\n' >> calls
test "$(cat fail)" != test || exit 89
touch tested"#,
        );
        let output = f.run(&[
            "--install",
            "--configure-arg",
            "-o:h",
            "--configure-arg",
            "fixture/*:shared=False",
        ]);
        let report: RunReport = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {output:?}"));
        let install = report.stages.last().unwrap();
        assert_eq!(install.stage, Stage::Install);
        let calls = fs::read_to_string(f.0.join("calls")).unwrap();
        let (expected, status) = match fail {
            "none" => ("build\ntest\nexport-pkg\n", StageStatus::Succeeded),
            "build" => ("build\n", StageStatus::NotRun),
            "test" => ("build\ntest\n", StageStatus::NotRun),
            _ => ("build\ntest\nexport-pkg\n", StageStatus::Failed),
        };
        assert_eq!(calls, expected);
        assert_eq!(install.status, status);
        assert_eq!(output.status.success(), fail == "none", "{output:?}");
    }
}

#[cfg(unix)]
#[test]
fn actual_conan_install_registers_a_package_for_a_consumer() {
    for tool in ["conan", "meson", "ninja", "cc"] {
        if !Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
        {
            eprintln!("skipping: {tool} unavailable");
            return;
        }
    }
    let f = Fixture::new();
    f.tools();
    for path in [
        "conanfile.txt",
        "build-wrapper.toml",
        "bin/conan",
        "bin/meson",
    ] {
        fs::remove_file(f.0.join(path)).unwrap();
    }
    fs::write(f.0.join("pixi.toml"), "").unwrap();
    fs::write(
        f.0.join("conanfile.py"),
        r#"from conan import ConanFile
from conan.tools.meson import Meson, MesonToolchain

class Fixture(ConanFile):
    name = "wrapper_fixture"
    version = "1.0"
    settings = "os", "arch", "compiler", "build_type"
    package_type = "application"
    exports_sources = "meson.build", "main.c"

    def layout(self):
        self.folders.build = "meson"
        self.folders.generators = "generators"

    def generate(self):
        MesonToolchain(self).generate()

    def build(self):
        meson = Meson(self)
        meson.configure()
        meson.build()

    def package(self):
        Meson(self).install()
"#,
    )
    .unwrap();
    fs::write(
        f.0.join("meson.build"),
        "project('fixture', 'c')\nprobe = executable('probe', 'main.c', install: true)\ntest('probe', probe)\n",
    )
    .unwrap();
    fs::write(f.0.join("main.c"), "int main(void) { return 0; }\n").unwrap();
    let output = f.run(&["--install"]);
    assert!(output.status.success(), "{output:?}");
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report
            .stages
            .iter()
            .any(|stage| { stage.stage == Stage::Test && stage.status == StageStatus::Succeeded })
    );
    assert_eq!(report.stages.last().unwrap().status, StageStatus::Succeeded);

    let consumer = f.0.join("consumer");
    fs::create_dir(&consumer).unwrap();
    let output = Command::new("conan")
        .current_dir(&consumer)
        .env("CONAN_HOME", f.0.join("conan-home"))
        .args([
            "install",
            "--requires=wrapper_fixture/1.0",
            "--no-remote",
            "-s:h",
            "build_type=Release",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[cfg(unix)]
#[test]
fn moved_pixi_prefixes_are_recovered_before_conan_profile_check() {
    let f = Fixture::new();
    f.tools();
    fs::remove_file(f.0.join("conanfile.txt")).unwrap();
    fs::write(f.0.join("conanfile.py"), "# unchanged recipe").unwrap();
    fs::write(f.0.join("pixi.toml"), "[workspace]\nname = 'fixture'\n[environments]\ndev = []\nhealthy = []\n").unwrap();
    fs::write(f.0.join("pixi.lock"), "unchanged lock").unwrap();

    // Pixi checks all declared environments even when default is selected.
    for name in ["default", "dev", "healthy"] {
        let current = f.0.join(".pixi/envs").join(name);
        fs::create_dir_all(current.join("conda-meta")).unwrap();
        let recorded = if name == "healthy" {
            current.join("conda-meta")
        } else {
            f.0.join("former location/.pixi/envs").join(name).join("conda-meta")
        };
        fs::write(current.join("conda-meta/pixi_env_prefix"), recorded.to_str().unwrap()).unwrap();
        fs::write(current.join("original-file"), "installed package").unwrap();
    }

    f.write_executable(
        "pixi",
        r#"test "$1" = run || exit 98
test "$2" = --manifest-path || exit 97
root=${3%/*}
test "$4" = --executable || exit 96
for p in "$root/.pixi/envs/default" "$root/.pixi/envs/dev" "$root/.pixi/envs/healthy"; do
    marker="$p/conda-meta/pixi_env_prefix"
    if [ -f "$marker" ] && [ "$(cat "$marker")" != "$p/conda-meta" ]; then
        echo 'Error: the environment directory has moved' >&2
        exit 1
    fi
done
prefix="$root/.pixi/envs/default"
if [ ! -f "$prefix/conda-meta/pixi_env_prefix" ]; then
    mkdir -p "$prefix/conda-meta"
    printf '%s' "$prefix/conda-meta" > "$prefix/conda-meta/pixi_env_prefix"
    printf 'recreated\n' >> "$root/pixi-recovery-calls"
fi
shift 4
test "$1" = -- || exit 95
shift
export TEST_PIXI=activated
exec "$@""#,
    );
    f.write_executable(
        "conan",
        r#"test "$TEST_PIXI" = activated || exit 91
case "$1" in
profile)
    test "$2" = list || exit 89
    printf '{"profiles":["default"]}'
    printf 'profile-check\n' >> actual-conan-calls ;;
export) exit 0 ;;
install) exit 0 ;;
build)
    mkdir -p build/meson/meson-info
    printf '[]' > build/meson/meson-info/intro-tests.json
    printf 'build\n' >> actual-conan-calls ;;
*) exit 88 ;;
esac"#,
    );

    let result = f.run(&[]);
    assert!(result.status.success(), "{result:?}");
    let json: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let report: RunReport = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(report.stages[0].stage, Stage::ProfileCheck);
    assert_eq!(report.stages[0].status, StageStatus::Succeeded);
    assert!(report.succeeded());
    assert!(json["debug"].as_str().unwrap().contains("Pixi: Removed relocated environment"));
    assert_eq!(fs::read_to_string(f.0.join("pixi-recovery-calls")).unwrap(), "recreated\n");
    assert_eq!(fs::read_to_string(f.0.join("actual-conan-calls")).unwrap(), "profile-check\nbuild\n");
    assert!(!f.0.join(".pixi/envs/default/original-file").exists());
    assert!(!f.0.join(".pixi/envs/dev").exists());
    assert!(f.0.join(".pixi/envs/healthy/original-file").is_file());
    assert_eq!(fs::read_to_string(f.0.join("pixi.lock")).unwrap(), "unchanged lock");
    assert_eq!(fs::read_to_string(f.0.join("conanfile.py")).unwrap(), "# unchanged recipe");

    let result = f.run(&[]);
    assert!(result.status.success(), "{result:?}");
    let json: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(!json["debug"].as_str().unwrap_or("").contains("Removed relocated environment"));
    assert_eq!(fs::read_to_string(f.0.join("pixi-recovery-calls")).unwrap(), "recreated\n");
}

/// Reproduce the actual shmemqueue failure, including Meson's saved absolute
/// Conan native-file path. No dependency downloads or fake Meson commands.
#[cfg(unix)]
#[test]
fn actual_conan_meson_release_build_recovers_after_project_move() {
    for tool in ["conan", "meson", "ninja", "cc"] {
        if !Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
        {
            assert!(
                std::env::var_os("BUILD_WRAPPER_E2E_REQUIRED").is_none(),
                "required Conan/Meson relocation test tool unavailable: {tool}"
            );
            eprintln!("skipping: {tool} unavailable");
            return;
        }
    }

    let f = Fixture::new();
    let old = f.0.join("old workspace");
    let new = f.0.join("new workspace");
    let home = f.0.join("conan-home");
    fs::create_dir_all(old.join("cpp")).unwrap();
    fs::write(
        old.join("conanfile.py"),
        r#"import shlex
from pathlib import Path
from conan import ConanFile
from conan.tools.meson import Meson, MesonToolchain

class Fixture(ConanFile):
    name = "wrapper_moved_fixture"
    version = "1.0"
    settings = "os", "arch", "compiler", "build_type"
    package_type = "application"
    exports_sources = "meson.build", "cpp/*"

    def layout(self):
        self.folders.source = "cpp"
        self.folders.build = "meson/cpp"
        self.folders.generators = "generators"

    def generate(self):
        MesonToolchain(self).generate()

    def build(self):
        meson = Meson(self)
        build = Path(self.build_folder)
        source = Path(self.source_folder)
        native = Path(self.generators_folder) / "conan_meson_native.ini"
        if (build / "meson-private/coredata.dat").is_file():
            self.run(shlex.join(["meson", "setup", "--reconfigure",
                                "--native-file", str(native), str(build), str(source),
                                "--prefix=/", "-Dbuildtype=release"]))
        else:
            meson.configure()
        meson.build()
        root = build.parent
        args = ["meson", "setup", str(root), str(source.parent)]
        if (root / "meson-private/coredata.dat").is_file():
            args.append("--reconfigure")
        self.run(shlex.join(args))

    def package(self):
        Meson(self).install(cli_args=["--no-rebuild"])
"#,
    )
    .unwrap();
    fs::write(
        old.join("cpp/meson.build"),
        "project('moved-c', 'c')\nexecutable('probe', 'main.c', install: true)\n",
    )
    .unwrap();
    fs::write(old.join("cpp/main.c"), "int main(void) { return 0; }\n").unwrap();
    fs::write(
        old.join("meson.build"),
        "project('moved-tests')\nprobe = find_program(meson.current_build_dir() / 'cpp/probe')\ntest('probe', probe)\n",
    )
    .unwrap();

    let run = |project: &std::path::Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(project)
            .env("CONAN_HOME", &home)
            .args(["--environment", "native", "--install", "--json"])
            .args(args)
            .output()
            .unwrap()
    };
    let first = run(&old, &[]);
    assert!(first.status.success(), "{first:?}");
    let target = "build/install-release";
    let stale = "build/install-release/meson/cpp";
    assert!(old.join(stale).join("probe").is_file());
    assert!(
        old.join(target)
            .join("generators/conan_meson_native.ini")
            .is_file()
    );
    fs::write(old.join(stale).join("old-build-sentinel"), "old output").unwrap();
    // The non-release output profile is outside the selected target.
    fs::create_dir_all(old.join("build/meson")).unwrap();
    fs::write(old.join("build/meson/preserve"), "other profile").unwrap();

    fs::rename(&old, &new).unwrap();
    // A direct reconfigure fails exactly as in the original report.
    // The repaired Pixi prefix is intentionally not needed to detect Meson.
    let direct = Command::new("conan")
        .current_dir(&new)
        .env("CONAN_HOME", &home)
        .args([
            "build",
            ".",
            "--output-folder",
            target,
            "--build=missing",
            "-s:h",
            "build_type=Release",
        ])
        .output()
        .unwrap();
    assert!(!direct.status.success(), "{direct:?}");
    let diagnostic = format!(
        "{}\n{}",
        String::from_utf8_lossy(&direct.stdout),
        String::from_utf8_lossy(&direct.stderr)
    );
    assert!(
        diagnostic.contains("conan_meson_native.ini") && diagnostic.contains(old.to_str().unwrap()),
        "{diagnostic}"
    );

    let repaired = run(&new, &[]);
    assert!(repaired.status.success(), "{repaired:?}");
    let json: serde_json::Value = serde_json::from_slice(&repaired.stdout).unwrap();
    let report: RunReport = serde_json::from_value(json.clone()).unwrap();
    assert!(report.succeeded());
    for stage in [Stage::Build, Stage::Test, Stage::Install] {
        assert_eq!(
            report
                .stages
                .iter()
                .find(|r| r.stage == stage)
                .unwrap()
                .status,
            StageStatus::Succeeded
        );
    }
    assert!(
        json["debug"]
            .as_str()
            .unwrap()
            .contains("Meson: Removed relocated build directory")
    );
    assert!(!new.join(stale).join("old-build-sentinel").exists());
    assert!(new.join(stale).join("probe").is_file());
    assert_eq!(
        fs::read_to_string(new.join("build/meson/preserve")).unwrap(),
        "other profile"
    );
    let info: serde_json::Value = serde_json::from_slice(
        &fs::read(new.join(stale).join("meson-info/meson-info.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        info["directories"]["build"],
        new.join(stale).to_str().unwrap()
    );

    // Force a real reconfigure, not just a cache hit, on the now healthy tree.
    fs::write(new.join(stale).join("healthy-sentinel"), "preserve").unwrap();
    let next = run(&new, &["--force"]);
    assert!(next.status.success(), "{next:?}");
    let json: serde_json::Value = serde_json::from_slice(&next.stdout).unwrap();
    assert!(
        !json["debug"]
            .as_str()
            .unwrap_or("")
            .contains("Removed relocated build directory")
    );
    assert!(new.join(stale).join("healthy-sentinel").is_file());
}
