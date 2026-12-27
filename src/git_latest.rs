// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Select a remote branch by tip committer date using host Git.
use crate::process::OutputMode;
use crate::{CommandSpec, Stage, StageResult, StageStatus, process, vc_system::git_revision};
use std::path::Path;
use std::time::Instant;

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
        // Fetch every heads ref even for single-branch clones and remotes
        // marked skipFetchAll. Do not fetch/prune tags or other mappings.
        for remote in &remotes {
            let refspec = format!("+refs/heads/*:refs/remotes/{remote}/*");
            self.step(&[
                "fetch",
                "--atomic",
                "--prune",
                "--no-tags",
                "--no-prune-tags",
                "--no-recurse-submodules",
                "--refmap=",
                "--",
                remote,
                &refspec,
            ])?;
        }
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
            let ancestor =
                self.git(&["merge-base", "--is-ancestor", &reference, &candidate.commit])?;
            if !ancestor.status.success() {
                return Err(format!(
                    "local branch {local} is ahead of or diverged from {}; refusing to discard commits",
                    candidate.reference
                ));
            }
            self.step(&[
                "switch",
                "--no-guess",
                "--no-overwrite-ignore",
                "--",
                &local,
            ])?;
            // No merge commit or rebase is allowed. Use the selected SHA,
            // not a ref that another fetch could advance during the switch.
            self.step(&[
                "merge",
                "--ff-only",
                "--no-overwrite-ignore",
                &candidate.commit,
            ])?;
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
        Ok((branch, commit)) => format!(
            "{}{}",
            crate::progress::line(format_args!("Branch: {branch}")),
            crate::progress::line(format_args!("Commit: {commit}"))
        ),
        Err(err) => crate::progress::line(format_args!("Git revision unavailable: {err}")),
    };
    latest.note(&revision);
    latest.result.duration_ms = start.elapsed().as_millis();
    latest.result
}
