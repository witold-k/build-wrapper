// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Select a remote branch by tip committer date using host Git.
use crate::process::OutputMode;
use crate::{CommandSpec, Stage, StageResult, StageStatus, process, vc_system::git_revision};
use std::path::Path;
use std::sync::mpsc;
use std::time::Instant;
use threadpool::ThreadPool;

struct Latest<'a> {
    project: &'a Path,
    mode: OutputMode,
    result: StageResult,
}

impl Latest<'_> {
    fn git(&self, args: &[&str]) -> Result<std::process::Output, String> {
        process::execute(
            &CommandSpec::new("git").args(args.iter().copied()),
            self.project,
        )
        .map_err(|err| format!("cannot run git {args:?}: {err}"))
    }

    fn query(&self, args: &[&str]) -> Result<String, String> {
        let output = self.git(args)?;
        if !output.status.success() {
            return Err(format!(
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim_end()
            ));
        }
        String::from_utf8(output.stdout)
            .map(|s| s.trim_end_matches(['\r', '\n']).to_owned())
            .map_err(|_| format!("git {args:?} returned non-UTF-8 output"))
    }

    fn config(&self, key: &str) -> Result<Option<String>, String> {
        let output = self.git(&["config", "--get", key])?;
        match output.status.code() {
            Some(0) => String::from_utf8(output.stdout)
                .map(|s| Some(s.trim_end_matches(['\r', '\n']).to_owned()))
                .map_err(|_| format!("invalid UTF-8 in Git config {key}")),
            Some(1) => Ok(None),
            _ => Err(format!(
                "cannot read Git config {key}: {}",
                String::from_utf8_lossy(&output.stderr)
            )),
        }
    }

    fn tracking(&self, branch: &str) -> Result<(Option<String>, Option<String>), String> {
        Ok((
            self.config(&format!("branch.{branch}.remote"))?,
            self.config(&format!("branch.{branch}.merge"))?,
        ))
    }

    fn local_exists(&self, branch: &str) -> Result<bool, String> {
        let reference = format!("refs/heads/{branch}");
        let output = self.git(&["show-ref", "--verify", "--quiet", &reference])?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(format!(
                "cannot check local branch {branch}: {}",
                String::from_utf8_lossy(&output.stderr)
            )),
        }
    }

    fn step(&mut self, args: &[&str]) -> Result<(), String> {
        let cmd = CommandSpec::new("git").args(args.iter().copied());
        let stage =
            process::execute_stage_with_output(Stage::Latest, &cmd, self.project, self.mode);
        self.record_step(stage, args)
    }

    fn record_step(&mut self, stage: StageResult, args: &[&str]) -> Result<(), String> {
        self.result.command = stage.command;
        self.result.exit_code = stage.exit_code;
        self.result.stdout.push_str(&stage.stdout);
        self.result.stderr.push_str(&stage.stderr);
        if stage.status != StageStatus::Succeeded {
            return Err(stage
                .error
                .unwrap_or_else(|| format!("git {args:?} failed (exit {:?})", stage.exit_code)));
        }
        Ok(())
    }

    fn note(&mut self, text: &str) {
        if self.mode.is_live() {
            eprint!("{text}");
        }
        if !self.result.stderr.is_empty() && !self.result.stderr.ends_with('\n') {
            self.result.stderr.push('\n');
        }
        self.result.stderr.push_str(text);
    }

    fn ensure_clean(&self) -> Result<(), String> {
        if !self
            .query(&[
                "status",
                "--porcelain=v1",
                "--untracked-files=no",
                "--ignore-submodules=none",
            ])?
            .is_empty()
        {
            return Err(
                "--latest requires a clean tracked working tree; commit or stash changes first"
                    .into(),
            );
        }
        Ok(())
    }

    fn fetch_remotes(&mut self, remotes: &[&str]) -> Result<(), String> {
        // Shallow history is shared by every remote; do not mutate it from
        // concurrent fetches. Other fetches update disjoint ref namespaces.
        let parallel =
            remotes.len() > 1 && self.query(&["rev-parse", "--is-shallow-repository"])? == "false";
        if !parallel {
            for remote in remotes {
                let stage = fetch_remote(self.project, self.mode, remote, false);
                self.record_step(stage, &["fetch", remote])?;
            }
            return Ok(());
        }

        let pool = ThreadPool::new(remotes.len().min(4))
            .map_err(|error| format!("cannot create Git fetch thread pool: {error}"))?;
        let (sender, receiver) = mpsc::channel();
        for (index, &remote) in remotes.iter().enumerate() {
            let project = self.project.to_owned();
            let remote = remote.to_owned();
            let mode = self.mode;
            let sender = sender.clone();
            pool.execute(move || {
                let stage = fetch_remote(&project, mode, &remote, true);
                let _ = sender.send((index, stage));
            })
            .map_err(|error| format!("cannot queue Git fetch: {error}"))?;
        }
        // The channel is unbounded, so workers can send while join waits.
        // Wait for all remotes before selecting from the fresh inventory.
        drop(sender);
        pool.join()
            .map_err(|error| format!("Git fetch thread pool failed: {error}"))?;
        let mut results: Vec<_> = receiver.into_iter().collect();
        if results.len() != remotes.len() {
            return Err("Git fetch thread pool returned incomplete results".into());
        }
        // Keep captured reports deterministic and preserve the first failing
        // command even if another remote succeeded.
        results.sort_unstable_by_key(|(index, _)| *index);
        let mut failure = None;
        for (index, stage) in results {
            if let Err(error) = self.record_step(stage, &["fetch", remotes[index]]) {
                failure.get_or_insert((error, self.result.command.clone(), self.result.exit_code));
            }
        }
        if let Some((error, command, exit_code)) = failure {
            self.result.command = command;
            self.result.exit_code = exit_code;
            return Err(error);
        }
        Ok(())
    }

    fn select(&mut self) -> Result<(), String> {
        self.ensure_clean()?;
        let current = self.query(&["branch", "--show-current"])?;
        if current.is_empty() {
            return Err(
                "--latest requires a local branch; detached HEAD is not switched automatically"
                    .into(),
            );
        }
        let current_tracking = self.tracking(&current)?;
        let remotes_output = self.query(&["remote"])?;
        let remotes: Vec<_> = remotes_output.lines().collect();
        if remotes.is_empty() {
            return Err("--latest requires at least one configured Git remote".into());
        }
        // Overlapping remote namespaces cannot be pruned independently.
        for remote in &remotes {
            if remotes.iter().any(|other| {
                other
                    .strip_prefix(remote)
                    .is_some_and(|suffix| suffix.starts_with('/'))
            }) {
                return Err(
                    "overlapping Git remote names cannot be safely fetched with --latest".into(),
                );
            }
        }
        self.fetch_remotes(&remotes)?;
        let mut candidates = Vec::new();
        for remote in remotes {
            let prefix = format!("refs/remotes/{remote}/");
            let refs = self.query(&[
                "for-each-ref",
                "--format=%(refname)%09%(objectname)%09%(committerdate:unix)%09%(symref)",
                &prefix,
            ])?;
            for line in refs.lines() {
                let fields: Vec<_> = line.split('\t').collect();
                if fields.len() != 4 {
                    return Err(format!("invalid Git branch inventory: {line}"));
                }
                let [reference, commit, timestamp, symbolic] = fields.as_slice() else {
                    unreachable!()
                };
                // In particular, remote HEAD is an alias, not a branch.
                if !symbolic.is_empty() {
                    continue;
                }
                let branch = reference
                    .strip_prefix(&prefix)
                    .ok_or("unexpected Git remote ref")?;
                let timestamp = timestamp
                    .parse::<i64>()
                    .map_err(|_| format!("invalid committer date for {reference}"))?;
                candidates.push(Candidate {
                    remote,
                    branch: branch.to_owned(),
                    reference: (*reference).to_owned(),
                    commit: (*commit).to_owned(),
                    timestamp,
                });
            }
        }
        let candidate = candidates
            .into_iter()
            .max_by(|a, b| {
                let priority = |c: &Candidate| {
                    (
                        c.timestamp,
                        c.matches_tracking(&current_tracking),
                        c.branch == current,
                        c.remote == "origin",
                    )
                };
                priority(a)
                    .cmp(&priority(b))
                    .then_with(|| b.reference.cmp(&a.reference))
            })
            .ok_or("no remote Git branches found")?;

        self.note(&crate::progress::line(format_args!(
            "Latest remote branch: {}/{}",
            candidate.remote, candidate.branch
        )));
        self.ensure_clean()?;
        if self.query(&["branch", "--show-current"])? != current {
            return Err("Git branch changed during --latest; retry".into());
        }
        let mut local = if candidate.matches_tracking(&current_tracking) {
            current.clone()
        } else {
            candidate.branch.clone()
        };
        let mut exists = self.local_exists(&local)?;
        let mut tracking = self.tracking(&local)?;
        // A branch of the same name may track another remote. Keep that
        // branch intact and use a distinct name for this remote.
        if exists && tracking != (None, None) && !candidate.matches_tracking(&tracking) {
            local = format!("latest/{}/{}", candidate.remote, candidate.branch);
            exists = self.local_exists(&local)?;
            tracking = self.tracking(&local)?;
        }
        if exists && tracking != (None, None) && !candidate.matches_tracking(&tracking) {
            return Err(format!(
                "local branch {local} tracks a different remote branch"
            ));
        }
        if exists {
            let reference = format!("refs/heads/{local}");
            let tip = self.query(&["rev-parse", "--verify", &reference])?;
            if tip != candidate.commit {
                let ancestor =
                    self.git(&["merge-base", "--is-ancestor", &reference, &candidate.commit])?;
                if !ancestor.status.success() {
                    return Err(format!(
                        "local branch {local} is ahead of or diverged from {}; refusing to discard commits",
                        candidate.reference
                    ));
                }
            }
            if local != current {
                self.step(&[
                    "switch",
                    "--no-guess",
                    "--no-overwrite-ignore",
                    "--",
                    &local,
                ])?;
            }
            // No merge commit or rebase is allowed. Use the selected SHA,
            // not a ref that another fetch could advance during the switch.
            if tip != candidate.commit {
                self.step(&[
                    "merge",
                    "--ff-only",
                    "--no-overwrite-ignore",
                    &candidate.commit,
                ])?;
            } else if local == current {
                self.note(&crate::progress::line(format_args!(
                    "Already at selected commit"
                )));
            }
        } else {
            self.step(&[
                "switch",
                "--no-guess",
                "--no-overwrite-ignore",
                "--no-track",
                "-c",
                &local,
                &candidate.commit,
            ])?;
        }
        // Set tracking explicitly so a branch fetched outside a narrow
        // configured fetch refspec can still have its remote and merge ref.
        if !candidate.matches_tracking(&tracking) {
            self.step(&[
                "config",
                "--local",
                &format!("branch.{local}.remote"),
                candidate.remote,
            ])?;
            self.step(&[
                "config",
                "--local",
                &format!("branch.{local}.merge"),
                &format!("refs/heads/{}", candidate.branch),
            ])?;
        }
        let head = self.query(&["rev-parse", "--verify", "HEAD"])?;
        if head != candidate.commit {
            return Err("Git HEAD does not match the selected remote branch tip".into());
        }
        Ok(())
    }
}

fn fetch_remote(project: &Path, mode: OutputMode, remote: &str, parallel: bool) -> StageResult {
    let refspec = format!("+refs/heads/*:refs/remotes/{remote}/*");
    // Explicit refspecs also cover narrow fetch configurations and remotes
    // marked skipFetchAll. Never fetch/prune tags or other mappings.
    let mut args = vec![
        "fetch",
        "--atomic",
        "--prune",
        "--no-tags",
        "--no-prune-tags",
        "--no-recurse-submodules",
        "--refmap=",
    ];
    if parallel {
        // No shared FETCH_HEAD, maintenance or commit-graph writers while
        // independent remote ref transactions are running.
        args.extend([
            "--no-write-fetch-head",
            "--no-auto-maintenance",
            "--no-write-commit-graph",
        ]);
    }
    args.extend(["--", remote, &refspec]);
    let command = CommandSpec::new("git").args(args);
    let start = crate::progress::line(format_args!("Fetching remote: {remote}"));
    if mode.is_live() {
        eprint!("{start}");
    }
    let mut stage = process::execute_stage_with_output(Stage::Latest, &command, project, mode);
    let status = if stage.succeeded() {
        "Succeeded"
    } else {
        "Failed"
    };
    let end = crate::progress::line(format_args!(
        "Fetch {remote}: {status} ({} ms)",
        stage.duration_ms
    ));
    if mode.is_live() {
        eprint!("{end}");
    }
    stage.stderr.insert_str(0, &start);
    if !stage.stderr.ends_with('\n') {
        stage.stderr.push('\n');
    }
    stage.stderr.push_str(&end);
    stage
}

struct Candidate<'a> {
    remote: &'a str,
    branch: String,
    reference: String,
    commit: String,
    timestamp: i64,
}

impl Candidate<'_> {
    fn matches_tracking(&self, tracking: &(Option<String>, Option<String>)) -> bool {
        tracking.0.as_deref() == Some(self.remote)
            && tracking.1.as_deref() == Some(&format!("refs/heads/{}", self.branch))
    }
}

/// Fetch and select the newest remote branch, without losing local commits
/// or changes. Reports one stage and leaves building to the caller.
pub fn latest(project: &Path, live: bool) -> StageResult {
    latest_with_output(project, OutputMode::from_flags(!live, false))
}
pub fn latest_with_output(project: &Path, mode: OutputMode) -> StageResult {
    crate::progress::init();
    let start = Instant::now();
    let mut latest = Latest {
        project,
        mode,
        result: StageResult {
            stage: Stage::Latest,
            status: StageStatus::Succeeded,
            command: None,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            diagnostics: Vec::new(),
            duration_ms: 0,
            error: None,
        },
    };
    let root = latest.query(&["rev-parse", "--show-toplevel"]);
    let selected = match &root {
        Ok(root) => {
            latest.project = Path::new(root);
            latest.select()
        }
        Err(err) => Err(err.clone()),
    };
    if let Err(err) = selected {
        latest.result.status = StageStatus::Failed;
        latest.result.error = Some(err);
    }
    let revision = match git_revision(latest.project) {
        Ok((branch, commit)) => {
            crate::progress::line(format_args!("Branch: {branch}, Commit: {commit}"))
        }
        Err(err) => crate::progress::line(format_args!("Git revision unavailable: {err}")),
    };
    latest.note(&revision);
    latest.result.duration_ms = start.elapsed().as_millis();
    latest.result
}
