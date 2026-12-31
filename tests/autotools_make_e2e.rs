// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(unix)]

use build_wrapper::{RunReport, Stage, StageStatus};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "pb-autotools-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let project = root.join("source");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        Self { root, project }
    }

    fn file(&self, name: &str, content: &str) {
        fs::write(self.project.join(name), content).unwrap();
    }

    fn run(&self, args: &[&str]) -> RunReport {
        let mut path = vec![self.root.join("bin")];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&self.project)
            .env("PATH", std::env::join_paths(path).unwrap())
            .args(["--environment", "native", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn status(report: &RunReport, stage: Stage) -> StageStatus {
    report
        .stages
        .iter()
        .find(|r| r.stage == stage)
        .unwrap()
        .status
}

fn has_tools(tools: &[&str]) -> bool {
    let absent: Vec<_> = tools
        .iter()
        .filter(|tool| Command::new(tool).arg("--version").output().is_err())
        .collect();
    if !absent.is_empty() {
        assert!(
            std::env::var_os("BUILD_WRAPPER_E2E_REQUIRED").is_none(),
            "missing required tools: {absent:?}"
        );
        eprintln!("SKIP: missing tools {absent:?}");
    }
    absent.is_empty()
}

const CONFIGURE: &str = r#"#!/bin/sh
set -eu
src=$(dirname "$0")
prefix=/usr/local
for arg in "$@"; do
    case "$arg" in --prefix=*) prefix=${arg#--prefix=};; esac
done
printf 'src := %s\nprefix := %s\n' "$src" "$prefix" > Makefile
cat >> Makefile <<'MAKE'
all: probe
probe: $(src)/main.c
	$(CC) $(src)/main.c -o probe
check: probe
	./probe
install: probe
	mkdir -p "$(DESTDIR)$(prefix)/bin"
	cp probe "$(DESTDIR)$(prefix)/bin/probe"
clean:
	rm -f probe
MAKE
touch config.status
"#;

#[test]
fn configure_build_test_install_cache_and_clean() {
    if !has_tools(&["make", "cc"]) {
        return;
    }
    let f = Fixture::new();
    f.file("configure", CONFIGURE);
    f.file("main.c", "int main(void) { return 0; }\n");
    let args = [
        "--install",
        "--target",
        "out",
        "--configure-arg",
        "--prefix=/usr",
    ];
    let result = f.run(&args);
    for stage in [Stage::Setup, Stage::Build, Stage::Test, Stage::Install] {
        assert_eq!(status(&result, stage), StageStatus::Succeeded);
    }
    let installed = f.project.join("out/stage/usr/bin/probe");
    assert!(installed.is_file());
    assert!(!f.project.join("Makefile").exists());
    assert_eq!(status(&f.run(&args), Stage::Build), StageStatus::UpToDate);
    fs::remove_file(&installed).unwrap();
    assert_eq!(status(&f.run(&args), Stage::Build), StageStatus::Succeeded);
    assert!(installed.is_file());
    f.file("main.c", "int main(void) { return 0; }\n/* changed */\n");
    assert_eq!(status(&f.run(&args), Stage::Build), StageStatus::Succeeded);
    assert_eq!(status(&f.run(&args), Stage::Build), StageStatus::UpToDate);
    assert_eq!(
        status(&f.run(&["--test", "--target", "out"]), Stage::Test),
        StageStatus::Succeeded
    );
    assert_eq!(
        status(&f.run(&["--clean", "--target", "out"]), Stage::Clean),
        StageStatus::Succeeded
    );
    assert!(!f.project.join("out").exists());
    assert!(f.project.join("configure").is_file());
}

#[test]
fn autoreconf_bootstrap_is_cached_and_reexecutes_for_changed_input() {
    if !has_tools(&["make", "cc"]) {
        return;
    }
    let f = Fixture::new();
    f.file("configure.ac", "AC_INIT([probe], [1.0])\n");
    f.file("configure.fixture", CONFIGURE);
    f.file("main.c", "int main(void) { return 0; }\n");
    let autoreconf = f.root.join("bin/autoreconf");
    fs::write(
        &autoreconf,
        "#!/bin/sh\nset -e\ncp configure.fixture configure\n",
    )
    .unwrap();
    fs::set_permissions(&autoreconf, fs::Permissions::from_mode(0o755)).unwrap();
    let result = f.run(&[]);
    assert_eq!(status(&result, Stage::Prepare), StageStatus::Succeeded);
    assert_eq!(status(&result, Stage::Build), StageStatus::Succeeded);
    assert_eq!(status(&f.run(&[]), Stage::Build), StageStatus::UpToDate);
    // Ensure the edit is newer even on coarse timestamp filesystems.
    std::thread::sleep(std::time::Duration::from_secs(1));
    f.file("configure.ac", "AC_INIT([probe], [1.1])\n");
    let result = f.run(&[]);
    assert_eq!(status(&result, Stage::Prepare), StageStatus::Succeeded);
    assert_eq!(status(&result, Stage::Build), StageStatus::Succeeded);
    assert_eq!(status(&f.run(&[]), Stage::Build), StageStatus::UpToDate);
}

#[test]
fn native_make_check_install_and_cache() {
    if !has_tools(&["make", "cc"]) {
        return;
    }
    let f = Fixture::new();
    f.file("main.c", "int main(void) { return 0; }\n");
    f.file(
        "GNUmakefile",
        r#"prefix ?= /usr/local
all: build/probe
build/probe: main.c
	mkdir -p build
	$(CC) $(CFLAGS) main.c -o $@
check: build/probe
	./build/probe
install: build/probe
	mkdir -p "$(DESTDIR)$(prefix)/bin"
	cp build/probe "$(DESTDIR)$(prefix)/bin/probe"
clean:
	rm -rf build
"#,
    );
    let args = ["--install", "--configure-arg", "prefix=/usr"];
    let result = f.run(&args);
    for stage in [Stage::Build, Stage::Test, Stage::Install] {
        assert_eq!(status(&result, stage), StageStatus::Succeeded);
    }
    let installed = f.project.join("build/stage/usr/bin/probe");
    assert!(installed.is_file());
    assert_eq!(status(&f.run(&args), Stage::Build), StageStatus::UpToDate);
    fs::remove_file(installed).unwrap();
    assert_eq!(status(&f.run(&args), Stage::Build), StageStatus::Succeeded);
    assert_eq!(status(&f.run(&args), Stage::Build), StageStatus::UpToDate);
    assert_eq!(
        status(&f.run(&["--test"]), Stage::Test),
        StageStatus::Succeeded
    );
}

#[test]
fn real_gnu_autotools_from_configure_ac() {
    if !has_tools(&["make", "cc", "m4", "autoconf", "automake", "autoreconf"]) {
        return;
    }
    let f = Fixture::new();
    f.file("configure.ac", "AC_INIT([probe], [1.0])\nAM_INIT_AUTOMAKE([foreign])\nAC_PROG_CC\nAC_CONFIG_FILES([Makefile])\nAC_OUTPUT\n");
    f.file(
        "Makefile.am",
        "bin_PROGRAMS = probe\nprobe_SOURCES = main.c\nTESTS = probe\n",
    );
    f.file("main.c", "int main(void) { return 0; }\n");
    let result = f.run(&["--install"]);
    for stage in [
        Stage::Prepare,
        Stage::Setup,
        Stage::Build,
        Stage::Test,
        Stage::Install,
    ] {
        assert_eq!(status(&result, stage), StageStatus::Succeeded);
    }
    assert!(f.project.join("build/stage/usr/local/bin/probe").is_file());
    assert_eq!(
        status(&f.run(&["--install"]), Stage::Build),
        StageStatus::UpToDate
    );
}

#[test]
fn newly_created_git_ignored_make_outputs_are_cached_on_first_build() {
    if !has_tools(&["git", "make", "cc"]) {
        return;
    }
    let f = Fixture::new();
    f.file("main.c", "int main(void) { return 0; }\n");
    f.file(".gitignore", "/probe\n/local.conf\n");
    f.file("local.conf", "local configuration\n");
    f.file("Makefile", "all: probe\nprobe: main.c local.conf\n\t$(CC) main.c -o probe\ncheck: probe\n\t./probe\nclean:\n\trm -f probe\n");
    for args in [
        vec!["init", "-b", "fixture"],
        vec!["add", "main.c", ".gitignore", "Makefile"],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-m",
            "fixture",
        ],
    ] {
        let result = Command::new("git")
            .current_dir(&f.project)
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }
    assert_eq!(status(&f.run(&[]), Stage::Build), StageStatus::Succeeded);
    assert_eq!(status(&f.run(&[]), Stage::Build), StageStatus::UpToDate);
    fs::remove_file(f.project.join("probe")).unwrap();
    assert_eq!(status(&f.run(&[]), Stage::Build), StageStatus::Succeeded);
    assert_eq!(status(&f.run(&[]), Stage::Build), StageStatus::UpToDate);
    f.file("local.conf", "changed ignored configuration\n");
    assert_eq!(status(&f.run(&[]), Stage::Build), StageStatus::Succeeded);
    assert_eq!(status(&f.run(&[]), Stage::Build), StageStatus::UpToDate);
    f.file("main.c", "int main(void) { return 0; }\n/* changed */\n");
    assert_eq!(status(&f.run(&[]), Stage::Build), StageStatus::Succeeded);
    assert_eq!(status(&f.run(&[]), Stage::Build), StageStatus::UpToDate);
}
