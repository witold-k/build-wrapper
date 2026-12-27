// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use build_wrapper::VcSystem;
#[cfg(unix)]
use build_wrapper::{RunReport, Stage, StageStatus};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(unix)]
use std::{
    path::Path,
    process::{Command, Output},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("build-wrapper-vc-{}-{n}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn has_progress(text: &str, message: &str) -> bool {
    text.lines().any(|line| {
        let Some((timestamp, body)) = line
            .strip_prefix("## [BLT] ")
            .and_then(|line| line.split_once(' '))
        else {
            return false;
        };
        let Some((seconds, millis)) = timestamp.split_once('.') else {
            return false;
        };
        seconds.len() >= 3
            && millis.len() == 1
            && seconds.bytes().all(|b| b.is_ascii_digit())
            && millis.bytes().all(|b| b.is_ascii_digit())
            && body == message
    })
}

#[test]
fn detects_all_repository_types_and_uses_nearest_ancestor() {
    for (marker, system, alias) in [
        (".git", VcSystem::Git, "git"),
        (".svn", VcSystem::Svn, "svn"),
        (".hg", VcSystem::Mercurial, "hg"),
        (".bzr", VcSystem::Bazaar, "bzr"),
        (".pijul", VcSystem::Pijul, "pijul"),
    ] {
        let project = Project::new();
        let child = project.0.join("nested/project");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir(project.0.join(marker)).unwrap();
        assert_eq!(VcSystem::detect(&child), Some(system));
        assert_eq!(VcSystem::parse(alias), Some(system));
    }

    let project = Project::new();
    fs::create_dir(project.0.join(".svn")).unwrap();
    let nested = project.0.join("worktree");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join(".git"), "gitdir: ../somewhere").unwrap();
    assert_eq!(VcSystem::detect(&nested), Some(VcSystem::Git));
    assert_eq!(VcSystem::detect(&project.0), Some(VcSystem::Svn));
}

#[test]
fn native_update_commands_preserve_vc_specific_semantics() {
    let project = Project::new();
    for (system, program, args) in [
        (VcSystem::Git, "git", vec!["pull", "--prune"]),
        (VcSystem::Svn, "svn", vec!["update"]),
        (VcSystem::Mercurial, "hg", vec!["pull", "--update"]),
        (VcSystem::Bazaar, "bzr", vec!["pull"]),
        (VcSystem::Pijul, "pijul", vec!["pull", "--all"]),
    ] {
        let cmd = system.update_command(&project.0, None).unwrap();
        assert_eq!(cmd.program, program);
        assert_eq!(cmd.args, args);
        assert!(system.update_command(&project.0, Some("--force")).is_err());
        assert!(system.update_command(&project.0, Some("")).is_err());
    }
    for system in [VcSystem::Mercurial, VcSystem::Bazaar, VcSystem::Pijul] {
        let command = system
            .update_command(&project.0, Some("remote location"))
            .unwrap();
        assert_eq!(command.args.last().unwrap(), "remote location");
    }
    assert!(
        VcSystem::Svn
            .update_command(&project.0, Some("origin"))
            .is_err()
    );
}

#[cfg(unix)]
fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

#[cfg(unix)]
fn wrapper(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["--environment", "native"])
        .args(args)
        .output()
        .unwrap()
}

#[cfg(unix)]
fn report(output: &Output) -> RunReport {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

#[cfg(unix)]
#[test]
fn git_updates_current_branch_from_default_and_explicit_remote_then_builds() {
    let temp = Project::new();
    let source = temp.0.join("source");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "-b", "main"]);
    fs::write(source.join("payload"), "main").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "-m", "main"]);
    git(&source, &["switch", "-c", "feature/update"]);
    fs::write(source.join("payload"), "old").unwrap();
    git(&source, &["commit", "-am", "feature"]);
    git(&source, &["branch", "obsolete-default"]);
    git(
        &temp.0,
        &["clone", "-b", "feature/update", "source", "checkout"],
    );
    let checkout = temp.0.join("checkout");
    git(
        &checkout,
        &["remote", "add", "github", source.to_str().unwrap()],
    );

    git(
        &checkout,
        &["branch", "obsolete-default", "origin/obsolete-default"],
    );
    git(&source, &["branch", "-D", "obsolete-default"]);

    // The Makefile did not exist before the update. Discovery must happen
    // after updating, otherwise no build system could be detected.
    fs::write(source.join("Makefile"), "all:\n\t@cat payload\n").unwrap();
    fs::write(source.join("payload"), "default-updated").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "-m", "default update"]);
    let output = wrapper(&checkout, &["--update", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let result = report(&output);
    assert_eq!(result.stages[0].stage, Stage::Update);
    assert_eq!(
        result.stages[0].command.as_ref().unwrap().args,
        ["pull", "--prune"]
    );
    assert!(
        git(
            &checkout,
            &["branch", "-r", "--list", "origin/obsolete-default"]
        )
        .is_empty()
    );
    assert!(!git(&checkout, &["branch", "--list", "obsolete-default"]).is_empty());
    let head = git(&source, &["rev-parse", "HEAD"]);
    assert!(has_progress(
        &result.stages[0].stderr,
        "Branch: feature/update"
    ));
    assert!(has_progress(
        &result.stages[0].stderr,
        &format!("Commit: {head}")
    ));
    assert_eq!(result.stages[2].stage, Stage::Build);
    assert_eq!(result.stages[2].stdout, "default-updated");
    assert!(result.succeeded());

    git(&source, &["branch", "obsolete-explicit"]);
    git(&checkout, &["fetch", "github"]);
    git(&source, &["branch", "-D", "obsolete-explicit"]);
    assert!(
        !git(
            &checkout,
            &["branch", "-r", "--list", "github/obsolete-explicit"]
        )
        .is_empty()
    );

    // The explicit remote's default branch remains main. Only the current
    // feature branch should be requested; no branch switch is allowed.
    git(&source, &["switch", "main"]);
    fs::write(source.join("payload"), "wrong-branch").unwrap();
    git(&source, &["commit", "-am", "advance main"]);
    git(&source, &["switch", "feature/update"]);
    fs::write(source.join("payload"), "explicit-updated").unwrap();
    git(&source, &["commit", "-am", "explicit remote update"]);
    let output = wrapper(&checkout, &["--update", "github", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let result = report(&output);
    assert_eq!(
        result.stages[0].command.as_ref().unwrap().args,
        ["pull", "--prune", "github", "refs/heads/feature/update"]
    );
    assert!(
        git(
            &checkout,
            &["branch", "-r", "--list", "github/obsolete-explicit"]
        )
        .is_empty()
    );
    assert_eq!(result.stages[2].stdout, "explicit-updated");
    assert_eq!(
        git(&checkout, &["branch", "--show-current"]),
        "feature/update"
    );
    assert_eq!(
        git(&checkout, &["rev-parse", "HEAD"]),
        git(&source, &["rev-parse", "HEAD"])
    );

    // Even an up-to-date checkout reports the full revision in live mode.
    let output = wrapper(&checkout, &["--update"]);
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let head = git(&checkout, &["rev-parse", "HEAD"]);
    assert!(has_progress(&stderr, "Branch: feature/update"));
    assert!(has_progress(&stderr, &format!("Commit: {head}")));

    // Pull in a Pixi manifest, then resolve the newly introduced environment.
    // The host Git command itself must not be wrapped in Pixi.
    use std::os::unix::fs::PermissionsExt;
    fs::write(source.join("pixi.toml"), "").unwrap();
    git(&source, &["add", "pixi.toml"]);
    git(&source, &["commit", "-m", "introduce Pixi"]);
    let pixi = temp.0.join("pixi");
    fs::write(&pixi, "#!/bin/sh\n[ \"$1\" = run ] && [ -f \"$3\" ] || exit 99\nshift 4\n[ \"$1\" = -- ] || exit 98\nshift\nexec \"$@\"\n").unwrap();
    fs::set_permissions(&pixi, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
        .current_dir(&checkout)
        .env("PIXI_BIN", &pixi)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["--update", "github", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let result = report(&output);
    assert_eq!(result.stages[0].command.as_ref().unwrap().program, "git");
    assert_eq!(
        result.stages[2].command.as_ref().unwrap().program,
        pixi.to_str().unwrap()
    );
    assert_eq!(result.stages[2].stdout, "explicit-updated");

    // The updater must not run a build after a failed pull.
    let output = wrapper(&checkout, &["--update", "missing-remote", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let failed = report(&output);
    assert_eq!(failed.stages[0].status, StageStatus::Failed);
    assert!(
        failed.stages[1..]
            .iter()
            .all(|stage| stage.status == StageStatus::NotRun)
    );

    // A configured remote's failed prune fetch must also stop the pipeline.
    let unavailable = temp.0.join("unavailable");
    git(
        &checkout,
        &["remote", "set-url", "github", unavailable.to_str().unwrap()],
    );
    let output = wrapper(&checkout, &["--update", "github", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let failed = report(&output);
    assert_eq!(failed.stages[0].status, StageStatus::Failed);
    assert_eq!(
        failed.stages[0].command.as_ref().unwrap().args,
        ["fetch", "--prune", "github"]
    );
    assert!(
        failed.stages[1..]
            .iter()
            .all(|stage| stage.status == StageStatus::NotRun)
    );
    git(
        &checkout,
        &["remote", "set-url", "github", source.to_str().unwrap()],
    );

    git(&checkout, &["switch", "--detach"]);
    let output = wrapper(&checkout, &["--update=github", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let failed = report(&output);
    assert!(
        failed.stages[0]
            .error
            .as_ref()
            .unwrap()
            .contains("detached HEAD")
    );
    assert!(
        failed.stages[1..]
            .iter()
            .all(|stage| stage.status == StageStatus::NotRun)
    );

    assert!(has_progress(
        &failed.stages[0].stderr,
        "Branch: (detached HEAD)"
    ));
    let head = git(&checkout, &["rev-parse", "HEAD"]);
    assert!(has_progress(
        &failed.stages[0].stderr,
        &format!("Commit: {head}")
    ));

    // No update stage in ordinary runs, keeping existing JSON positions.
    let output = wrapper(&checkout, &["--json"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(report(&output).stages[0].stage, Stage::Setup);
}

#[cfg(unix)]
#[test]
fn other_vc_profiles_execute_the_expected_commands_before_build() {
    use std::os::unix::fs::PermissionsExt;
    for (marker, executable, remote, expected) in [
        (".svn", "svn", None, "update"),
        (".hg", "hg", Some("upstream"), "pull --update upstream"),
        (".bzr", "bzr", Some("upstream"), "pull upstream"),
        (".pijul", "pijul", Some("upstream"), "pull --all upstream"),
    ] {
        let project = Project::new();
        fs::create_dir(project.0.join(marker)).unwrap();
        let bin = project.0.join("bin");
        fs::create_dir(&bin).unwrap();
        let vc = bin.join(executable);
        fs::write(&vc, "#!/bin/sh\nprintf '%s' \"$*\" > updated\nprintf 'update-out'\nprintf 'update-err' >&2\n").unwrap();
        fs::set_permissions(&vc, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            project.0.join("Makefile"),
            "all:\n\t@test -f updated\n\t@echo build\n",
        )
        .unwrap();
        let mut paths = vec![bin];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let mut command = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
        command
            .current_dir(&project.0)
            .env("PATH", std::env::join_paths(paths).unwrap())
            .args(["--environment", "native", "--update"]);
        if let Some(remote) = remote {
            command.arg(remote);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            fs::read_to_string(project.0.join("updated")).unwrap(),
            expected
        );
        assert_eq!(output.stdout, b"update-outbuild\n");
        assert!(String::from_utf8_lossy(&output.stderr).contains("update-err"));
        assert!(String::from_utf8_lossy(&output.stderr).contains("Update: Succeeded"));
    }
}
