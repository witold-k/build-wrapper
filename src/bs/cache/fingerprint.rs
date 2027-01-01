// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Input fingerprints and diagnostic differences.

use super::{Fallible, ValidationCache, timing};
use super::backends::cargo::cargo_inputs;
use super::environment::{Env, cargo_home, conan_home, effective_env, env_path, home, program_path, tool_fingerprint};
use super::inventory::{inventory_tree, optional_tree};
use super::receipt::wrapper_identity;
use crate::hash::Fingerprint as Hash;
use crate::{BuildSystem, CommandSpec, ExecutionEnvironment, process};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Default)]
pub(super) struct InputDetails {
    checkpoints: Vec<(&'static str, String)>,
    environment: BTreeMap<String, String>,
    files: BTreeMap<PathBuf, Vec<u8>>,
}

impl InputDetails {
    fn checkpoint(&mut self, enabled: bool, label: &'static str, hash: &Hash) {
        if enabled {
            self.checkpoints.push((label, hash.checkpoint()));
        }
    }

    pub(super) fn changes(&self, after: &Self) -> String {
        let phase = self.checkpoints.iter().zip(&after.checkpoints)
            .find_map(|((label, a), (_, b))| (a != b).then_some(*label))
            .unwrap_or("unknown input");
        let mut changes = vec![format!("first differing section: {phase}")];
        let keys: BTreeSet<_> = self.environment.keys().chain(after.environment.keys()).collect();
        let vars: Vec<_> = keys.into_iter()
            .filter(|key| self.environment.get(*key) != after.environment.get(*key))
            .map(String::as_str).collect();
        if !vars.is_empty() {
            changes.push(format!("environment variables: {}", vars.join(", ")));
        }
        let paths: BTreeSet<_> = self.files.keys().chain(after.files.keys()).collect();
        let files: Vec<_> = paths.into_iter()
            .filter(|path| self.files.get(*path) != after.files.get(*path))
            .map(|path| path.display().to_string()).collect();
        if !files.is_empty() {
            changes.push(format!("file stamps or contents changed ({}): {}",
                files.len(), files.iter().take(8).cloned().collect::<Vec<_>>().join(", ")));
        }
        changes.join("; ")
    }
}


impl ValidationCache<'_> {
    pub(super) fn inputs(&self) -> Fallible<(String, Env)> {
        self.input_details.replace(None);
        self.samples.borrow_mut().begin_scan();
        let mut details = InputDetails::default();
        let project = &self.runner.project_dir;
        if self.system == BuildSystem::Cargo {
            let manifest: toml::Value =
                toml::from_str(&fs::read_to_string(project.join("Cargo.toml"))?)?;
            if manifest.get("package").is_none() && manifest.get("workspace").is_none() {
                return Err("Cargo manifest cannot be fingerprinted".into());
            }
        }
        let started = Instant::now();
        let values = effective_env(self.environment, project)?;
        timing(
            self.diagnostics,
            started,
            format_args!("Effective environment"),
        );
        let started = Instant::now();
        let mut hash = Hash::with_samples(&self.samples);
        hash.bytes(env!("CARGO_PKG_VERSION").as_bytes());
        // The executable digest is checked separately in the receipt.
        // Capture it now, while the running executable still exists.
        wrapper_identity()?;
        timing(self.diagnostics, started, format_args!("Wrapper identity"));
        let started = Instant::now();
        hash.bytes(
            format!(
                "{:?}:{:?}:{}:{}",
                self.system,
                self.runner.setup_mode,
                self.runner.run_setup,
                self.runner.install_builds
            )
            .as_bytes(),
        );
        hash.path(&self.target);
        let mut commands = self.runner.commands.clone();
        if self.system == BuildSystem::Meson
            && self.runner.install.is_some()
            && let Some(setup) = &mut commands.setup
        {
            setup.args.retain(|arg| arg != "--reconfigure");
        }
        hash.bytes(&serde_json::to_vec(&commands)?);
        hash.bytes(&serde_json::to_vec(&(
            &self.runner.prepare,
            &self.runner.profile_check,
            &self.runner.profile_detect,
            &self.runner.recipe_exports,
            &self.runner.install,
        ))?);
        for (key, value) in &values {
            if !matches!(
                key.as_str(),
                "PWD" | "OLDPWD" | "SHLVL" | "_" | "BUILD_WRAPPER_CACHE_DEBUG"
            ) {
                hash.bytes(key.as_bytes());
                hash.bytes(value.as_bytes());
                if self.diagnostics {
                    let mut digest = Hash::default();
                    digest.bytes(value.as_bytes());
                    details.environment.insert(key.clone(), digest.finish());
                }
            }
        }
        details.checkpoint(self.diagnostics, "commands and effective environment", &hash);
        // Fingerprint explicit toolchain/configuration files and compiler
        // overrides even when they live outside the project.
        for key in [
            "CC",
            "CXX",
            "RUSTC",
            "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
            "CMAKE_TOOLCHAIN_FILE",
            "JAVA_HOME",
        ] {
            if let Some(value) = values.get(key) {
                if let Some(path) = program_path(value, project, &values) {
                    hash.file(&path, true)?;
                } else if key == "JAVA_HOME" {
                    for program in ["java", "javac"] {
                        let path = PathBuf::from(value).join("bin").join(program);
                        hash.optional(&path, false)?;
                    }
                }
            }
        }
        let pipeline = [
            &commands.setup,
            &commands.build,
            &commands.lint,
            &commands.test,
            &self.runner.prepare,
            &self.runner.install,
        ];
        for command in pipeline
            .into_iter()
            .flatten()
            .chain(self.runner.recipe_exports.iter())
        {
            let cwd = command.cwd.as_ref().map(|path| project.join(path)).unwrap_or_else(|| project.to_path_buf());
            if let Some(path) = program_path(&command.program, &cwd, &values) {
                hash.file(&path, true)?;
            }
            for arg in &command.args {
                let value = arg.split_once('=').map_or(arg.as_str(), |(_, value)| value);
                let path = cwd.join(value);
                if path.is_file() && !path.starts_with(&self.target) {
                    hash.file(&path, true)?;
                }
            }
        }
        // Never persist raw environment or command data; only digests.
        tool_fingerprint(&mut hash, project, &values, self.system, self.environment)?;
        details.checkpoint(self.diagnostics, "toolchain executables", &hash);
        timing(
            self.diagnostics,
            started,
            format_args!("Toolchain and commands"),
        );
        let started = Instant::now();
        let mut roots = BTreeSet::new();
        roots.insert(project.clone());
        if let Some(root) = project.ancestors().find(|p| p.join(".git").exists()) {
            // Conan recipes are independent projects, even when placed deep
            // inside a larger checkout (e.g. a CIDE layer). Never promote an
            // enclosing repository to a Conan source root. Local recipe
            // exports are confined to the project by conan_bootstrap.
            let nested_conan = self.system == BuildSystem::Conan && root != project;
            if !nested_conan {
                roots.insert(root.to_path_buf());
            }
            // A branch switch with identical files can still influence builds.
            for args in [["rev-parse", "HEAD"], ["branch", "--show-current"]] {
                let output = process::execute(&CommandSpec::new("git").args(args), root)?;
                if !output.status.success() {
                    return Err("cannot identify Git source revision".into());
                }
                hash.bytes(&output.stdout);
            }
            let mut args = vec!["submodule", "status", "--recursive"];
            let mut inspect_submodules = true;
            if nested_conan {
                let path = project
                    .strip_prefix(root)?
                    .to_str()
                    .ok_or("non-UTF8 Conan project path")?;
                // git submodule status rejects an untracked pathspec. Check
                // for tracked gitlinks, then scope recursive status to the
                // project instead of consulting unrelated CIDE submodules.
                let tracked = process::execute(
                    &CommandSpec::new("git").args([
                        "--literal-pathspecs",
                        "ls-files",
                        "--stage",
                        "-z",
                        "--",
                        path,
                    ]),
                    root,
                )?;
                if !tracked.status.success() {
                    return Err("cannot identify Conan project Git submodules".into());
                }
                inspect_submodules = tracked
                    .stdout
                    .split(|byte| *byte == 0)
                    .any(|entry| entry.starts_with(b"160000 "));
                args.insert(0, "--literal-pathspecs");
                args.extend(["--", path]);
            }
            if inspect_submodules {
                let output = process::execute(&CommandSpec::new("git").args(args), root)?;
                if !output.status.success() {
                    return Err("cannot identify Git source revision".into());
                }
                hash.bytes(&output.stdout);
            }
        }
        details.checkpoint(self.diagnostics, "Git revision and submodules", &hash);
        timing(
            self.diagnostics,
            started,
            format_args!("Git revision and submodules"),
        );
        if self.system == BuildSystem::Cargo {
            let ch = cargo_home(&values)?;
            for file in ["config", "config.toml"] {
                hash.optional(&ch.join(file), true)?;
            }
            cargo_inputs(
                &mut hash,
                project,
                self.environment,
                &mut roots,
                &values,
                self.diagnostics,
            )?;
        }
        details.checkpoint(self.diagnostics, "Cargo dependency graph", &hash);
        let started = Instant::now();
        for ancestor in project.ancestors() {
            for file in [
                "Cargo.toml",
                "Cargo.lock",
                ".cargo/config",
                ".cargo/config.toml",
                "rust-toolchain",
                "rust-toolchain.toml",
                "pixi.toml",
                "pixi.lock",
                "pyproject.toml",
                "CMakePresets.json",
                "CMakeUserPresets.json",
                "conan.lock",
                "lean-toolchain",
                "lake-manifest.json",
            ] {
                hash.optional(&ancestor.join(file), true)?;
            }
        }
        details.checkpoint(self.diagnostics, "project and ancestor configuration", &hash);
        if let ExecutionEnvironment::Pixi { manifest, .. } = self.environment {
            hash.file(manifest, true)?;
            hash.file(&manifest.with_file_name("pixi.lock"), true)?;
            let prefix = env_path(&values, "CONDA_PREFIX").ok_or("Pixi environment not active")?;
            if hash.exact_configuration(|hash| optional_tree(hash, &prefix.join("conda-meta"), true))? == 0 {
                return Err("Pixi package inventory absent".into());
            }
        }
        details.checkpoint(self.diagnostics, "Pixi package inventory", &hash);
        if matches!(self.system, BuildSystem::Conan | BuildSystem::Meson) {
            let home = conan_home(&values)?;
            hash.exact_configuration(|hash| -> Fallible<()> {
                for file in [
                    "global.conf",
                    "settings.yml",
                    "settings_user.yml",
                    "remotes.json",
                ] {
                    hash.optional(&home.join(file), true)?;
                }
                optional_tree(hash, &home.join("profiles"), true)?;
                Ok(())
            })?;
            details.checkpoint(self.diagnostics, "Conan configuration and profiles", &hash);
            // Extensions are executable inputs, not merely declarative data.
            optional_tree(&mut hash, &home.join("extensions"), true)?;
            details.checkpoint(self.diagnostics, "Conan extensions", &hash);
        }
        if self.system == BuildSystem::Maven {
            let home = home(&values)?.join(".m2");
            hash.optional(&home.join("settings.xml"), true)?;
            hash.optional(&home.join("toolchains.xml"), true)?;
        }
        let mut excluded = self.outputs();
        excluded.extend(self.make_outputs.borrow().iter().map(|path| project.join(path)));
        if self.system == BuildSystem::Conan {
            // The default release build is nested inside the normal build
            // directory. Neither that sibling build nor Conan's standard
            // test_package output folders are source inputs.
            let build = project.join("build");
            if self.target.starts_with(&build) {
                excluded.push(build);
            }
            if project.join("test_package/conanfile.py").is_file() {
                excluded.push(project.join("test_package/build"));
                excluded.push(project.join("test_package/generators"));
            }
        }
        if self.system == BuildSystem::Bitbake {
            // Layer paths are provided by the initialized configuration. The
            // usual build caches are output, not source.
            for path in [
                "cache",
                "sstate-cache",
                "downloads",
                "bitbake.sock",
                "bitbake.lock",
                "bitbake-cookerdaemon.log",
                "bitbake-server.log",
            ] {
                excluded.push(project.join(path));
            }
            let text = fs::read_to_string(project.join("conf/bblayers.conf"))?;
            // Resolve simple literal layer paths; dynamic expressions are
            // not reliably enumerable without running BitBake itself.
            for part in text.split_whitespace() {
                let value = part.trim_matches(|c| matches!(c, '"' | '\'' | '\\'));
                if value.starts_with('/') || value.starts_with("../") || value.starts_with("./") {
                    let path = project.join(value);
                    if !path.is_dir() {
                        return Err("unresolved literal BitBake layer path".into());
                    }
                    roots.insert(path.canonicalize()?);
                } else if value.contains("${") && !value.contains("${TOPDIR}") {
                    return Err("dynamic BitBake layer path".into());
                } else if value.starts_with("${TOPDIR}") {
                    let path = value.replace("${TOPDIR}", &project.to_string_lossy());
                    if Path::new(&path).is_dir() {
                        roots.insert(PathBuf::from(path).canonicalize()?);
                    } else {
                        return Err("unresolved BitBake layer".into());
                    }
                }
            }
        }
        details.checkpoint(self.diagnostics, "configuration and environment inventories", &hash);
        timing(
            self.diagnostics,
            started,
            format_args!("Configuration and environment inventories"),
        );
        let started = Instant::now();
        let (reads_before, reused_before) = {
            let samples = self.samples.borrow();
            (samples.read, samples.reused)
        };
        let mut files = 0;
        // Scan each source root once even for nested workspace members.
        let roots: Vec<_> = roots.into_iter().collect();
        for root in &roots {
            if roots
                .iter()
                .any(|other| other != root && root.starts_with(other))
            {
                continue;
            }
            if excluded.iter().any(|output| root.starts_with(output)) {
                return Err("output overlaps source root".into());
            }
            let root_started = Instant::now();
            let count = inventory_tree(
                &mut hash,
                root,
                &excluded,
                true,
                self.system == BuildSystem::Conan,
            )?;
            files += count;
            if root != project {
                timing(
                    self.diagnostics,
                    root_started,
                    format_args!("Additional source root {}: {count} files", root.display()),
                );
            }
        }
        let samples = self.samples.borrow();
        timing(
            self.diagnostics,
            started,
            format_args!(
                "Sources: {files} files, {} sampled, {} reused",
                samples.read - reads_before,
                samples.reused - reused_before
            ),
        );
        if self.diagnostics {
            details.checkpoint(true, "source files", &hash);
            details.files = samples.diagnostic_files();
            self.input_details.replace(Some(details));
        }
        Ok((hash.finish(), values))
    }
}
