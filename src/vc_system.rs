// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Version control is independent of the build system and toolchain environment.
use crate::{CommandSpec, Stage, StageResult, StageStatus, process};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VcSystem {
    Git,
    Svn,
    Mercurial,
    Bazaar,
    Pijul,
}

impl VcSystem {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "git" => Some(Self::Git),
            "svn" | "subversion" => Some(Self::Svn),
            "hg" | "mercurial" => Some(Self::Mercurial),
            "bzr" | "bazaar" => Some(Self::Bazaar),
            "pijul" => Some(Self::Pijul),
            _ => None,
        }
    }

    /// The nearest repository wins. Git worktrees and submodules can have a
    /// .git file rather than a directory. At equal depth prefer Git, SVN,
    /// Mercurial, Bazaar, then Pijul; callers can override detection explicitly.
    pub fn detect(project: &Path) -> Option<Self> {
        // Canonicalize relative paths as they may be inside a repository root.
        let project = project.canonicalize().ok()?;
        for dir in project.ancestors() {
            let git = dir.join(".git");
            if git.is_dir() || git.is_file() {
                return Some(Self::Git);
            }
            for (marker, system) in [
                (".svn", Self::Svn),
                (".hg", Self::Mercurial),
                (".bzr", Self::Bazaar),
                (".pijul", Self::Pijul),
            ] {
                if dir.join(marker).is_dir() {
                    return Some(system);
                }
            }
        }
        None
    }

    /// Native update command for the working copy. No switching, resetting,
    /// or automatic conflict resolution. A Git remote override explicitly
    /// selects the checked-out branch on that remote, not its default branch.
    pub fn update_command(
        self,
        project: &Path,
        remote: Option<&str>,
    ) -> Result<CommandSpec, String> {
        if let Some(remote) = remote
            && (remote.trim().is_empty() || remote.starts_with('-'))
        {
            return Err(
                "invalid update remote: expected a nonempty remote name or location".into(),
            );
        }
        let mut command = match self {
            Self::Git => CommandSpec::new("git").args(["pull"]),
            Self::Svn => {
                if remote.is_some() {
                    return Err(
                        "svn update uses the working copy URL; a remote override is not supported"
                            .into(),
                    );
                }
                CommandSpec::new("svn").args(["update"])
            }
            Self::Mercurial => CommandSpec::new("hg").args(["pull", "--update"]),
            Self::Bazaar => CommandSpec::new("bzr").args(["pull"]),
            Self::Pijul => CommandSpec::new("pijul").args(["pull", "--all"]),
        };
        if let Some(remote) = remote {
            command.args.push(remote.to_owned());
            if self == Self::Git {
                // Use the full ref so a tag of the same name cannot be pulled.
                let head = process::execute(
                    &CommandSpec::new("git").args(["symbolic-ref", "--quiet", "HEAD"]),
                    project,
                )
                .map_err(|error| format!("cannot determine current Git branch: {error}"))?;
                if !head.status.success() {
                    return Err(format!(
                        "cannot determine current Git branch (detached HEAD or invalid repository): {}",
                        String::from_utf8_lossy(&head.stderr).trim_end()
                    ));
                }
                let reference = String::from_utf8(head.stdout)
                    .map_err(|_| "current Git branch is not valid UTF-8".to_owned())?;
                let reference = reference.trim_end_matches(['\r', '\n']);
                if !reference.starts_with("refs/heads/") || reference == "refs/heads/" {
                    return Err("HEAD does not reference a local Git branch".into());
                }
                command.args.push(reference.to_owned());
            }
        }
        Ok(command)
    }

    /// Update using the host VC executable, optionally inheriting the caller's
    /// streams. This must precede build-system/Pixi discovery: source manifests
    /// may change. The result uses the same stage schema as the build pipeline.
    pub fn update(self, project: &Path, remote: Option<&str>, live: bool) -> StageResult {
        let start = Instant::now();
        let mut result = match self.update_command(project, remote) {
            Ok(command) => process::execute_stage(Stage::Update, &command, project, live),
            Err(error) => StageResult {
                stage: Stage::Update,
                status: StageStatus::Failed,
                command: None,
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                duration_ms: 0,
                error: Some(error),
            },
        };
        result.duration_ms = start.elapsed().as_millis();
        result
    }
}
