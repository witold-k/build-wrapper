// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(unix)]

use build_wrapper::{RunReport, Stage, StageStatus};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn git_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid");
    command
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = git_command(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn commit(dir: &Path, content: &str, timestamp: &str) -> String {
    fs::write(dir.join("payload"), content).unwrap();
    git(dir, &["add", "."]);
    let output = git_command(dir)
        .env("GIT_AUTHOR_DATE", timestamp)
        .env("GIT_COMMITTER_DATE", timestamp)
        .args(["commit", "-m", content])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    git(dir, &["rev-parse", "HEAD"])
}

struct Repos {
    root: PathBuf,
    origin: PathBuf,
    other: PathBuf,
    checkout: PathBuf,
}

impl Repos {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "build-wrapper-latest-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let origin = root.join("origin");
        let other = root.join("other");
        let checkout = root.join("checkout");
        fs::create_dir(&origin).unwrap();
        git(&origin, &["init", "-b", "main"]);
        fs::write(origin.join("Makefile"), "all:\n\t@cat payload\n").unwrap();
        commit(&origin, "base", "2020-01-01T00:00:00Z");
        git(&root, &["clone", "origin", "other"]);
        git(&root, &["clone", "origin", "checkout"]);
        git(
            &checkout,
            &["remote", "add", "other", other.to_str().unwrap()],
        );
        Self {
            root,
            origin,
            other,
            checkout,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&self.checkout)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(["--latest", "--environment", "native", "--json"])
            .args(args)
            .output()
            .unwrap()
    }

    fn head(&self) -> String {
        git(&self.checkout, &["rev-parse", "HEAD"])
    }
    fn branch(&self) -> String {
        git(&self.checkout, &["branch", "--show-current"])
    }
}

impl Drop for Repos {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn report(output: Output, success: bool) -> RunReport {
    assert_eq!(
        output.status.code(),
        Some(if success { 0 } else { 1 }),
        "{output:?}"
    );
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.stages[0].stage, Stage::Latest);
    assert_eq!(report.succeeded(), success);
    if !success {
        assert!(
            report.stages[1..]
                .iter()
                .all(|s| s.status == StageStatus::NotRun)
        );
    }
    report
}

#[test]
fn latest_fetches_every_remote_and_branch_prunes_and_builds_selected_tip() {
    let r = Repos::new();
    git(&r.origin, &["switch", "-c", "stale"]);
    commit(&r.origin, "stale", "2025-01-01T00:00:00Z");
    git(&r.checkout, &["fetch", "origin"]);
    git(&r.origin, &["switch", "main"]);
    git(&r.origin, &["branch", "-D", "stale"]);
    commit(&r.origin, "origin-new", "2021-01-01T00:00:00Z");
    // Neither the remote's normal fetch refspec nor fetch --all would
    // discover this new branch.
    git(
        &r.checkout,
        &[
            "config",
            "remote.other.fetch",
            "+refs/heads/main:refs/remotes/other/main",
        ],
    );
    git(
        &r.checkout,
        &["config", "remote.other.skipFetchAll", "true"],
    );
    git(&r.other, &["switch", "-c", "feature/newest"]);
    let expected = commit(&r.other, "winner", "2022-01-01T00:00:00Z");
    let result = report(r.run(&[]), true);
    assert_eq!(r.branch(), "feature/newest");
    assert_eq!(r.head(), expected);
    assert_eq!(result.stages[2].stdout, "winner");
    assert!(
        result.stages[0]
            .stderr
            .contains("Latest remote branch: other/feature/newest")
    );
    assert!(
        result.stages[0]
            .stderr
            .contains(&format!("Branch: feature/newest, Commit: {expected}"))
    );
    assert_eq!(
        git(&r.checkout, &["config", "branch.feature/newest.remote"]),
        "other"
    );
    assert_eq!(
        git(&r.checkout, &["config", "branch.feature/newest.merge"]),
        "refs/heads/feature/newest"
    );
    assert!(git(&r.checkout, &["branch", "-r", "--list", "origin/stale"]).is_empty());

    // Already-fetched branches still participate. Next run fast-forwards
    // an existing local branch when the selected remote branch advances.
    report(r.run(&[]), true);
    let next = commit(&r.other, "next", "2023-01-01T00:00:00Z");
    report(r.run(&[]), true);
    assert_eq!(r.head(), next);
}

#[test]
fn newest_same_name_from_other_remote_preserves_current_tracking_branch() {
    let r = Repos::new();
    let old = r.head();
    let expected = commit(&r.other, "other-main", "2022-01-01T00:00:00Z");
    report(r.run(&[]), true);
    assert_eq!(r.branch(), "latest/other/main");
    assert_eq!(r.head(), expected);
    assert_eq!(git(&r.checkout, &["rev-parse", "refs/heads/main"]), old);
    assert_eq!(
        git(&r.checkout, &["config", "branch.main.remote"]),
        "origin"
    );
    // Equal dates and tips prefer the current upstream, not origin.
    git(&r.origin, &["fetch", r.other.to_str().unwrap(), "main"]);
    git(&r.origin, &["merge", "--ff-only", "FETCH_HEAD"]);
    report(r.run(&[]), true);
    assert_eq!(r.branch(), "latest/other/main");
}

#[test]
fn refuses_dirty_ahead_and_failed_remote_without_building() {
    let r = Repos::new();
    let base = r.head();
    git(&r.origin, &["switch", "-c", "winner"]);
    let remote_tip = commit(&r.origin, "remote", "2022-01-01T00:00:00Z");
    fs::write(r.checkout.join("payload"), "uncommitted").unwrap();
    let failure = report(r.run(&[]), false);
    assert_eq!(r.head(), base);
    assert!(
        failure.stages[0]
            .error
            .as_ref()
            .unwrap()
            .contains("clean tracked")
    );
    assert_eq!(
        fs::read_to_string(r.checkout.join("payload")).unwrap(),
        "uncommitted"
    );
    git(&r.checkout, &["restore", "payload"]);
    git(
        &r.checkout,
        &[
            "remote",
            "set-url",
            "other",
            r.root.join("missing").to_str().unwrap(),
        ],
    );
    // A failed remote still prevents building, but a completed successful
    // fetch may already have selected a strictly newer branch.
    let failure = report(r.run(&[]), false);
    assert_eq!(r.head(), remote_tip);
    assert!(
        failure.stages[0]
            .stderr
            .contains("Provisional checkout: winner")
    );
    git(
        &r.checkout,
        &["remote", "set-url", "other", r.other.to_str().unwrap()],
    );
    report(r.run(&[]), true);
    let local = commit(&r.checkout, "local-only", "2023-01-01T00:00:00Z");
    let failure = report(r.run(&[]), false);
    assert!(
        failure.stages[0]
            .error
            .as_ref()
            .unwrap()
            .contains("ahead of or diverged")
    );
    assert_eq!(r.head(), local);
}

#[test]
fn preserves_untracked_files_and_rejects_checkout_overwriting_them() {
    let r = Repos::new();
    let base = r.head();
    git(&r.origin, &["switch", "-c", "winner"]);
    fs::write(r.origin.join("new-file"), "remote file").unwrap();
    commit(&r.origin, "remote", "2022-01-01T00:00:00Z");
    fs::write(r.checkout.join("new-file"), "local file").unwrap();
    report(r.run(&[]), false);
    assert_eq!(r.head(), base);
    assert_eq!(
        fs::read_to_string(r.checkout.join("new-file")).unwrap(),
        "local file"
    );
    fs::rename(r.checkout.join("new-file"), r.checkout.join("unrelated")).unwrap();
    report(r.run(&[]), true);
    assert_eq!(
        fs::read_to_string(r.checkout.join("unrelated")).unwrap(),
        "local file"
    );
}

#[test]
fn rejects_incompatible_options_and_non_git_projects() {
    let r = Repos::new();
    for flag in ["--update", "--clean", "--configure", "--recursive"] {
        assert_eq!(r.run(&[flag]).status.code(), Some(2));
    }
    let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
        .current_dir(&r.root)
        .arg("--latest")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn latest_fetches_remotes_concurrently_and_skips_redundant_switch_and_merge() {
    let r = Repos::new();
    let expected = r.head();
    // Both fetches must be able to prune stale packed refs in the same
    // repository without interfering with one another or FETCH_HEAD.
    for (remote, path) in [("origin", &r.origin), ("other", &r.other)] {
        git(path, &["branch", "stale"]);
        git(&r.checkout, &["fetch", remote]);
        git(path, &["branch", "-D", "stale"]);
    }
    git(&r.checkout, &["pack-refs", "--all"]);
    let fetch_head = fs::read(r.checkout.join(".git/FETCH_HEAD")).unwrap();
    // Each local upload-pack waits for the other to start. A sequential
    // fetch would time out; concurrent fetching needs no network or timing
    // threshold to distinguish it from the old behavior.
    for remote in ["origin", "other"] {
        let peer = if remote == "origin" {
            "other"
        } else {
            "origin"
        };
        let script = r.root.join(format!("upload-{remote}"));
        let ready = r.root.join(format!("ready-{remote}"));
        let peer_ready = r.root.join(format!("ready-{peer}"));
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ntouch '{}'\ni=0\nwhile [ ! -f '{}' ]; do\n  i=$((i + 1))\n  [ \"$i\" -lt 100 ] || exit 1\n  sleep 0.1\ndone\nexec git-upload-pack \"$@\"\n",
                ready.display(),
                peer_ready.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        git(
            &r.checkout,
            &[
                "config",
                &format!("remote.{remote}.uploadpack"),
                script.to_str().unwrap(),
            ],
        );
    }
    // Even switching the already checked-out branch runs post-checkout.
    let hook = r.checkout.join(".git/hooks/post-checkout");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let result = report(r.run(&[]), true);
    let latest = &result.stages[0];
    assert_eq!(r.head(), expected);
    assert_eq!(r.branch(), "main");
    assert!(latest.stderr.contains("Fetch origin: Succeeded ("));
    assert!(latest.stderr.contains("Fetch other: Succeeded ("));
    assert!(latest.stderr.contains("Already at selected commit"));
    assert_eq!(latest.command.as_ref().unwrap().args[0], "fetch");
    assert!(git(&r.checkout, &["branch", "-r", "--list", "*/stale"]).is_empty());
    assert_eq!(
        fs::read(r.checkout.join(".git/FETCH_HEAD")).unwrap(),
        fetch_head
    );
}

// A real local Git upload-pack is blocked until explicitly released; no
// sleep-based assumption about which remote completes first is required.
struct FetchGate {
    release: PathBuf,
    ready: PathBuf,
}
impl FetchGate {
    fn new(r: &Repos, remote: &str) -> Self {
        let release = r.root.join(format!("release-{remote}"));
        let ready = r.root.join(format!("ready-{remote}"));
        let script = r.root.join(format!("gate-{remote}"));
        fs::write(&script, format!("#!/bin/sh\ntouch '{}'\ni=0\nwhile [ ! -f '{}' ]; do\n i=$((i + 1))\n [ \"$i\" -lt 400 ] || exit 1\n sleep 0.1\ndone\nexec git-upload-pack \"$@\"\n", ready.display(), release.display())).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        git(
            &r.checkout,
            &[
                "config",
                &format!("remote.{remote}.uploadpack"),
                script.to_str().unwrap(),
            ],
        );
        Self { release, ready }
    }
    fn release(&self) {
        fs::write(&self.release, "").unwrap();
    }
}
impl Drop for FetchGate {
    fn drop(&mut self) {
        let _ = fs::write(&self.release, "");
    }
}

fn await_condition(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for provisional checkout"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn spawn_latest(r: &Repos) -> Child {
    Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
        .current_dir(&r.checkout)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["--latest", "--environment", "native", "--json"])
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn await_provisional(r: &Repos, gate: &FetchGate, branch: &str, tip: &str) {
    await_condition(|| {
        gate.ready.exists()
            && r.head() == tip
            && r.branch() == branch
            && git_command(&r.checkout)
                .args(["config", "--get", &format!("branch.{branch}.merge")])
                .output()
                .unwrap()
                .status
                .success()
    });
}

#[test]
fn switches_before_slow_remote_completes_then_selects_final_newest() {
    let r = Repos::new();
    git(&r.origin, &["switch", "-c", "fast"]);
    let fast = commit(&r.origin, "fast", "2022-01-01T00:00:00Z");
    git(&r.other, &["switch", "-c", "slow"]);
    let slow = commit(&r.other, "slow", "2023-01-01T00:00:00Z");
    let gate = FetchGate::new(&r, "other");
    let mut child = spawn_latest(&r);
    await_provisional(&r, &gate, "fast", &fast);
    assert!(child.try_wait().unwrap().is_none());
    assert_eq!(
        fs::read_to_string(r.checkout.join("payload")).unwrap(),
        "fast"
    );
    gate.release();
    let result = report(child.wait_with_output().unwrap(), true);
    assert_eq!(r.head(), slow);
    assert_eq!(r.branch(), "slow");
    assert_eq!(result.stages[2].stdout, "slow");
    let notes = &result.stages[0].stderr;
    assert!(
        notes.find("Provisional checkout: fast").unwrap()
            < notes.find("Fetch other: Succeeded").unwrap()
    );
    assert!(notes.contains("Latest remote branch: other/slow"));
}

#[test]
fn interrupt_keeps_provisional_checkout_without_waiting_for_other_remote() {
    let r = Repos::new();
    git(&r.origin, &["switch", "-c", "fast"]);
    let fast = commit(&r.origin, "fast", "2022-01-01T00:00:00Z");
    git(&r.other, &["switch", "-c", "slow"]);
    commit(&r.other, "slow", "2023-01-01T00:00:00Z");
    let gate = FetchGate::new(&r, "other");
    let mut child = spawn_latest(&r);
    await_provisional(&r, &gate, "fast", &fast);
    assert!(child.try_wait().unwrap().is_none());
    // Like a terminal Ctrl+C, signal the wrapper and its child Git processes.
    let status = Command::new("kill")
        .args(["-INT", "--", &format!("-{}", child.id())])
        .status()
        .unwrap();
    assert!(status.success());
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert_eq!(r.head(), fast);
    assert_eq!(r.branch(), "fast");
    assert_eq!(
        fs::read_to_string(r.checkout.join("payload")).unwrap(),
        "fast"
    );
    assert!(git(&r.checkout, &["status", "--porcelain"]).is_empty());
}

#[test]
fn final_tie_break_uses_original_upstream_not_provisional_branch() {
    let r = Repos::new();
    let winner = commit(&r.origin, "original-upstream", "2022-01-01T00:00:00Z");
    git(&r.other, &["switch", "-c", "fast"]);
    let fast = commit(&r.other, "fast", "2022-01-01T00:00:00Z");
    let gate = FetchGate::new(&r, "origin");
    let child = spawn_latest(&r);
    await_provisional(&r, &gate, "fast", &fast);
    gate.release();
    report(child.wait_with_output().unwrap(), true);
    assert_eq!(r.head(), winner);
    assert_eq!(r.branch(), "main");
}

#[test]
fn unsafe_provisional_candidate_does_not_block_safe_checkout_or_discard_commits() {
    let r = Repos::new();
    git(&r.origin, &["switch", "-c", "safe"]);
    let safe = commit(&r.origin, "safe", "2022-01-01T00:00:00Z");
    git(&r.origin, &["switch", "-c", "unsafe"]);
    commit(&r.origin, "remote-unsafe", "2023-01-01T00:00:00Z");
    git(&r.checkout, &["switch", "-c", "unsafe"]);
    let local = commit(&r.checkout, "local-only", "2024-01-01T00:00:00Z");
    git(&r.checkout, &["switch", "main"]);
    let gate = FetchGate::new(&r, "other");
    let child = spawn_latest(&r);
    await_provisional(&r, &gate, "safe", &safe);
    gate.release();
    let failure = report(child.wait_with_output().unwrap(), false);
    assert!(
        failure.stages[0]
            .error
            .as_ref()
            .unwrap()
            .contains("ahead of or diverged")
    );
    assert_eq!(r.head(), safe);
    assert_eq!(git(&r.checkout, &["rev-parse", "refs/heads/unsafe"]), local);
}

#[test]
fn can_select_a_branch_in_an_unborn_checkout() {
    let r = Repos::new();
    let expected = r.head();
    fs::remove_dir_all(&r.checkout).unwrap();
    fs::create_dir(&r.checkout).unwrap();
    git(&r.checkout, &["init", "-b", "main"]);
    git(
        &r.checkout,
        &["remote", "add", "origin", r.origin.to_str().unwrap()],
    );
    report(r.run(&[]), true);
    assert_eq!(r.head(), expected);
    assert_eq!(r.branch(), "main");
}
