// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Select a remote branch by tip committer date using host Git.
use super::vc_system::git_revision;
use crate::process::OutputMode;
use crate::{CommandSpec, Stage, StageResult, StageStatus, process};
use std::collections::HashSet;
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

    fn head_commit(&self) -> Result<Option<String>, String> {
        let output = self.git(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
        match output.status.code() {
            Some(0) => String::from_utf8(output.stdout)
                .map(|s| Some(s.trim_end_matches(['\r', '\n']).to_owned()))
                .map_err(|_| "Git HEAD returned non-UTF-8 output".into()),
            // A newly initialized repository can have an unborn branch.
            Some(1) => Ok(None),
            _ => Err(format!(
                "cannot resolve Git HEAD: {}",
                String::from_utf8_lossy(&output.stderr)
            )),
        }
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

    fn fetch_remotes(
        &mut self,
        remotes: &[&str],
        mut completed: impl FnMut(&mut Self, usize, StageResult),
    ) -> Result<(), String> {
        // Shallow history is shared by every remote; do not mutate it from
        // concurrent fetches. Other fetches update disjoint ref namespaces.
        let parallel =
            remotes.len() > 1 && self.query(&["rev-parse", "--is-shallow-repository"])? == "false";
        if !parallel {
            for (index, remote) in remotes.iter().enumerate() {
                let stage = fetch_remote(self.project, self.mode, remote, false);
                completed(self, index, stage);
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
        // Consume results in completion order, BEFORE joining the workers.
        // Only this thread ever switches branches or touches the working tree.
        drop(sender);
        let mut count = 0;
        for (index, stage) in receiver {
            count += 1;
            completed(self, index, stage);
        }
        pool.join()
            .map_err(|error| format!("Git fetch thread pool failed: {error}"))?;
        if count != remotes.len() {
            return Err("Git fetch thread pool returned incomplete results".into());
        }
        Ok(())
    }

    fn inventory<'a>(&self, remote: &'a str) -> Result<Vec<Candidate<'a>>, String> {
        let prefix = format!("refs/remotes/{remote}/");
        let refs = self.query(&[
            "for-each-ref",
            "--format=%(refname)%09%(objectname)%09%(committerdate:unix)%09%(symref)",
            &prefix,
        ])?;
        let mut candidates = Vec::new();
        for line in refs.lines() {
            let fields: Vec<_> = line.split('\t').collect();
            let [reference, commit, timestamp, symbolic] = fields.as_slice() else {
                return Err(format!("invalid Git branch inventory: {line}"));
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
        Ok(candidates)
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
        let commit = self.head_commit()?;
        let timestamp = match &commit {
            Some(head) => self
                .query(&["show", "-s", "--format=%ct", head])?
                .parse()
                .map_err(|_| "invalid committer date for HEAD")?,
            None => i64::MIN,
        };
        let initial = Checkout {
            tracking: self.tracking(&current)?,
            branch: current,
            commit,
            timestamp,
        };
        let mut checkout = initial.clone();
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
        let mut candidates = Vec::new();
        let mut fetch_failure: Option<(usize, Failure)> = None;
        let mut selection_failure = None;
        let mut deferred = HashSet::new();
        self.fetch_remotes(&remotes, |latest, index, stage| {
            let remote = remotes[index];
            if let Err(error) = latest.record_step(stage, &["fetch", remote]) {
                if fetch_failure
                    .as_ref()
                    .is_none_or(|(first, ..)| index < *first)
                {
                    fetch_failure = Some((index, Failure::capture(error, &latest.result)));
                }
                return;
            }
            match latest.inventory(remote) {
                Ok(branches) => candidates.extend(branches),
                Err(error) => {
                    selection_failure
                        .get_or_insert_with(|| Failure::capture(error, &latest.result));
                    return;
                }
            }
            if selection_failure.is_some() {
                return;
            }
            // Try strictly newer candidates in best-first order. If a local
            // safety check rejects the best known one, another safe candidate
            // may still improve the checkout while remote fetches continue.
            loop {
                let eligible = candidates.iter().filter(|candidate| {
                    candidate.timestamp > checkout.timestamp
                        && !deferred.contains(&candidate.reference)
                });
                let Some(candidate) = newest(eligible, &initial) else {
                    break;
                };
                if let Err(error) = latest.ensure_checkout(&checkout) {
                    selection_failure = Some(Failure::capture(error, &latest.result));
                    break;
                }
                let plan = match latest.plan_candidate(candidate, &initial) {
                    Ok(plan) => plan,
                    Err(error) => {
                        latest.note(&crate::cli::progress::line(format_args!(
                            "Provisional branch {}/{} deferred: {error}",
                            candidate.remote, candidate.branch
                        )));
                        deferred.insert(candidate.reference.clone());
                        continue;
                    }
                };
                latest.note(&crate::cli::progress::line(format_args!(
                    "Provisional remote branch: {}/{}",
                    candidate.remote, candidate.branch
                )));
                match latest.apply_candidate(candidate, plan, &checkout) {
                    Ok(selected) => {
                        checkout = selected;
                        latest.note(&crate::cli::progress::line(format_args!(
                            "Provisional checkout: {}, Commit: {}",
                            checkout.branch, candidate.commit
                        )));
                        break;
                    }
                    Err(error) => {
                        // A rejected switch that left the checkout untouched
                        // need not prevent another safe provisional selection.
                        if latest.ensure_checkout(&checkout).is_ok() {
                            latest.note(&crate::cli::progress::line(format_args!(
                                "Provisional checkout deferred: {error}"
                            )));
                            deferred.insert(candidate.reference.clone());
                        } else {
                            selection_failure = Some(Failure::capture(error, &latest.result));
                            break;
                        }
                    }
                }
            }
        })?;
        // Report failure rather than building from an incomplete inventory.
        // Successful provisional checkouts intentionally remain in place.
        if let Some((_, failure)) = fetch_failure {
            return Err(failure.restore(&mut self.result));
        }
        if let Some(failure) = selection_failure {
            return Err(failure.restore(&mut self.result));
        }
        // Use the ORIGINAL checkout for deterministic tie-breaking, not the
        // provisional branch chosen according to network completion order.
        let candidate =
            newest(candidates.iter(), &initial).ok_or("no remote Git branches found")?;
        self.note(&crate::cli::progress::line(format_args!(
            "Latest remote branch: {}/{}",
            candidate.remote, candidate.branch
        )));
        self.ensure_checkout(&checkout)?;
        let plan = self.plan_candidate(candidate, &initial)?;
        self.apply_candidate(candidate, plan, &checkout)?;
        Ok(())
    }

    fn ensure_checkout(&self, checkout: &Checkout) -> Result<(), String> {
        self.ensure_clean()?;
        if self.query(&["branch", "--show-current"])? != checkout.branch
            || self.head_commit()? != checkout.commit
        {
            return Err("Git branch or HEAD changed during --latest; retry".into());
        }
        Ok(())
    }

    fn plan_candidate(
        &self,
        candidate: &Candidate<'_>,
        initial: &Checkout,
    ) -> Result<SwitchPlan, String> {
        let mut local = if candidate.matches_tracking(&initial.tracking) {
            initial.branch.clone()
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
        let tip = if exists {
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
            Some(tip)
        } else {
            None
        };
        Ok(SwitchPlan {
            local,
            tip,
            tracking,
        })
    }

    fn apply_candidate(
        &mut self,
        candidate: &Candidate<'_>,
        plan: SwitchPlan,
        checkout: &Checkout,
    ) -> Result<Checkout, String> {
        let SwitchPlan {
            local,
            tip,
            tracking,
        } = plan;
        if let Some(tip) = tip {
            if local != checkout.branch {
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
            } else if local == checkout.branch {
                self.note(&crate::cli::progress::line(format_args!(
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
        Ok(Checkout {
            branch: local,
            tracking: (
                Some(candidate.remote.to_owned()),
                Some(format!("refs/heads/{}", candidate.branch)),
            ),
            commit: Some(head),
            timestamp: candidate.timestamp,
        })
    }
}

#[derive(Clone)]
struct Checkout {
    branch: String,
    tracking: (Option<String>, Option<String>),
    commit: Option<String>,
    timestamp: i64,
}

struct Failure {
    error: String,
    command: Option<CommandSpec>,
    exit_code: Option<i32>,
}

impl Failure {
    fn capture(error: String, result: &StageResult) -> Self {
        Self {
            error,
            command: result.command.clone(),
            exit_code: result.exit_code,
        }
    }

    fn restore(self, result: &mut StageResult) -> String {
        result.command = self.command;
        result.exit_code = self.exit_code;
        self.error
    }
}

struct SwitchPlan {
    local: String,
    tip: Option<String>,
    tracking: (Option<String>, Option<String>),
}

fn newest<'a, 'r>(
    candidates: impl Iterator<Item = &'a Candidate<'r>>,
    initial: &Checkout,
) -> Option<&'a Candidate<'r>> {
    candidates.max_by(|a, b| {
        let priority = |c: &Candidate| {
            (
                c.timestamp,
                c.matches_tracking(&initial.tracking),
                c.branch == initial.branch,
                c.remote == "origin",
            )
        };
        priority(a)
            .cmp(&priority(b))
            .then_with(|| b.reference.cmp(&a.reference))
    })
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
    let start = crate::cli::progress::line(format_args!("Fetching remote: {remote}"));
    if mode.is_live() {
        eprint!("{start}");
    }
    let mut stage = process::execute_stage_with_output(Stage::Latest, &command, project, mode);
    let status = if stage.succeeded() {
        "Succeeded"
    } else {
        "Failed"
    };
    let end = crate::cli::progress::line(format_args!(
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
    crate::cli::progress::init();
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
            crate::cli::progress::line(format_args!("Branch: {branch}, Commit: {commit}"))
        }
        Err(err) => crate::cli::progress::line(format_args!("Git revision unavailable: {err}")),
    };
    latest.note(&revision);
    latest.result.duration_ms = start.elapsed().as_millis();
    latest.result
}
