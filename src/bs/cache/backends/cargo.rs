// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Cargo dependency graph, output tree and installation registry evidence.

use super::super::{CACHE_DIR, Fallible, timing};
use super::super::environment::{Env, cargo_home, env_path, probe};
use super::super::inventory::tree;
use crate::ExecutionEnvironment;
use crate::hash::Fingerprint as Hash;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Deserialize)]
struct CargoMetadata {
    workspace_root: PathBuf,
    packages: Vec<CargoPackage>,
}
#[derive(Deserialize)]
struct CargoPackage {
    manifest_path: PathBuf,
    source: Option<String>,
}

/// Select the current package (or the virtual workspace's default members)
/// and all dependencies exposed by Cargo's resolved graph. Return None if
/// metadata lacks enough information; callers then conservatively scan all.
fn cargo_selection(metadata: &serde_json::Value, project: &Path) -> Option<BTreeSet<String>> {
    let packages = metadata["packages"].as_array()?;
    let nodes = metadata["resolve"]["nodes"].as_array()?;
    let mut pending = Vec::new();
    let manifest = project.join("Cargo.toml");
    for package in packages {
        if package["manifest_path"]
            .as_str()
            .is_some_and(|p| Path::new(p) == manifest)
        {
            pending.push(package["id"].as_str()?.to_owned());
        }
    }
    // At a workspace root, Cargo build/test select default members, even
    // when the root has its own package. Install may additionally use that
    // root package, so conservatively take their union.
    if Path::new(metadata["workspace_root"].as_str()?) == project {
        for member in metadata["workspace_default_members"].as_array()? {
            pending.push(member.as_str()?.to_owned());
        }
    }
    if pending.is_empty() {
        return None;
    }
    let by_id: BTreeMap<_, _> = nodes
        .iter()
        .map(|node| Some((node["id"].as_str()?, node)))
        .collect::<Option<_>>()?;
    let package_ids: BTreeSet<_> = packages
        .iter()
        .map(|p| p["id"].as_str())
        .collect::<Option<_>>()?;
    let mut selected = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !selected.insert(id.clone()) {
            continue;
        }
        if !package_ids.contains(id.as_str()) {
            return None;
        }
        for dep in by_id.get(id.as_str())?["dependencies"].as_array()? {
            pending.push(dep.as_str()?.to_owned());
        }
    }
    Some(selected)
}

// Use a union rather than attempting to replicate Cargo's config merge
// precedence. Extra platforms may conservatively disable caching, but never
// omit a dependency of the actual configured build.
fn cargo_platforms(
    project: &Path,
    environment: &ExecutionEnvironment,
    values: &Env,
) -> Fallible<BTreeSet<String>> {
    let rustc = values.get("RUSTC").map_or("rustc", String::as_str);
    let version = String::from_utf8(probe(environment, project, rustc, &["-vV"])?)?;
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .ok_or("Rust compiler host target unavailable")?;
    let mut platforms = BTreeSet::from([host.to_owned()]);
    if let Some(targets) = values.get("CARGO_BUILD_TARGET") {
        platforms.extend(targets.split_whitespace().map(str::to_owned));
    }
    let dirs = project
        .ancestors()
        .map(|p| p.join(".cargo"))
        .chain(std::iter::once(cargo_home(values)?));
    for dir in dirs {
        let file = if dir.join("config").is_file() {
            dir.join("config")
        } else {
            dir.join("config.toml")
        };
        if !file.is_file() {
            continue;
        }
        let config: toml::Value = toml::from_str(&fs::read_to_string(file)?)?;
        if config.get("include").is_some()
            || config.get("build").and_then(|b| b.get("rustc")).is_some()
        {
            return Err("Cargo configuration includes a custom compiler or config include; cannot filter targets safely".into());
        }
        if let Some(target) = config.get("build").and_then(|b| b.get("target")) {
            if let Some(target) = target.as_str() {
                platforms.insert(target.to_owned());
            } else if let Some(targets) = target.as_array() {
                for target in targets {
                    platforms.insert(
                        target
                            .as_str()
                            .ok_or("invalid Cargo build target")?
                            .to_owned(),
                    );
                }
            } else {
                return Err("invalid Cargo build target".into());
            }
        }
    }
    // Custom JSON target specs are not necessarily equivalent to a tuple;
    // do not claim a filtered result is complete for them.
    if platforms.iter().any(|target| {
        target.is_empty()
            || !target
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    }) {
        return Err("custom Cargo target cannot be filtered safely".into());
    }
    Ok(platforms)
}

pub(in crate::bs::cache) fn cargo_inputs(
    hash: &mut Hash,
    project: &Path,
    environment: &ExecutionEnvironment,
    roots: &mut BTreeSet<PathBuf>,
    values: &Env,
    diagnostics: bool,
) -> Fallible<()> {
    let started = Instant::now();
    // Offline: a cache probe must not update remote dependencies. Full
    // metadata discovers workspace and local path dependencies outside cwd.
    let args = ["metadata", "--offline", "--format-version=1"];
    let bytes = match probe(environment, project, "cargo", &args) {
        Ok(bytes) => bytes,
        Err(_) => {
            timing(
                diagnostics,
                started,
                format_args!(
                    "Cargo all-platform metadata unavailable; retrying configured targets"
                ),
            );
            // Cargo normally resolves all platforms, including dependencies
            // never downloaded by a successful native build. Retry offline
            // with the host and every configured build target instead.
            let platforms = cargo_platforms(project, environment, values)?;
            let mut filtered = args.to_vec();
            for platform in &platforms {
                filtered.extend(["--filter-platform", platform.as_str()]);
            }
            match probe(environment, project, "cargo", &filtered) {
                Ok(bytes) => bytes,
                Err(offline_error) => {
                    // A successful build does not necessarily populate every
                    // Cargo metadata input (e.g. a missing index entry or a
                    // dependency source required only for resolution). Allow
                    // Cargo to acquire those inputs, but never let this cache
                    // repair change an existing dependency resolution.
                    // Cargo's configured offline mode still applies.
                    timing(
                        diagnostics,
                        started,
                        format_args!(
                            "Cargo filtered metadata unavailable offline; retrying with --locked"
                        ),
                    );
                    let mut locked = filtered.clone();
                    locked[1] = "--locked";
                    let repaired =
                        probe(environment, project, "cargo", &locked).map_err(|err| {
                            format!("{offline_error}; locked metadata retry failed: {err}")
                        })?;
                    // The repair may have filled the local cache. Prefer the
                    // same offline graph that the next invocation will use,
                    // including all-platform metadata if now available. If
                    // both probes still fail, the verified locked graph is
                    // sufficient, not a guessed or partial dependency list.
                    probe(environment, project, "cargo", &args)
                        .or_else(|_| probe(environment, project, "cargo", &filtered))
                        .unwrap_or(repaired)
                }
            }
        }
    };
    timing(diagnostics, started, format_args!("Cargo metadata"));
    let started = Instant::now();
    let raw: serde_json::Value = serde_json::from_slice(&bytes)?;
    let selection = cargo_selection(&raw, project);
    let mut scoped = raw;
    let total = scoped["packages"].as_array().map_or(0, Vec::len);
    if let Some(selected) = &selection {
        let keep = |value: &serde_json::Value| {
            value["id"].as_str().is_some_and(|id| selected.contains(id))
        };
        scoped["packages"]
            .as_array_mut()
            .ok_or("invalid Cargo package list")?
            .retain(keep);
        scoped["resolve"]["nodes"]
            .as_array_mut()
            .ok_or("invalid Cargo graph")?
            .retain(keep);
    }
    let scoped_bytes = serde_json::to_vec(&scoped)?;
    let metadata: CargoMetadata = serde_json::from_value(scoped)?;
    if metadata.packages.is_empty() {
        return Err("no Cargo package inventory".into());
    }
    hash.bytes(&scoped_bytes);
    let selected = metadata.packages.len();
    let mut files = 0;
    hash.optional(&metadata.workspace_root.join("Cargo.toml"), true)?;
    hash.optional(&metadata.workspace_root.join("Cargo.lock"), true)?;
    for package in metadata.packages {
        if package.source.is_none() {
            roots.insert(
                package
                    .manifest_path
                    .parent()
                    .ok_or("invalid Cargo package")?
                    .canonicalize()?,
            );
        } else {
            let root = package
                .manifest_path
                .parent()
                .ok_or("invalid Cargo package")?;
            files += tree(hash, root, &[], false)?;
        }
    }
    timing(
        diagnostics,
        started,
        format_args!("Cargo dependencies: {selected}/{total} packages, {files} external files"),
    );
    Ok(())
}

fn cargo_install_root(project: &Path, values: &Env) -> Fallible<PathBuf> {
    if let Some(root) = env_path(values, "CARGO_INSTALL_ROOT") {
        return Ok(project.join(root));
    }
    let cargo_home = cargo_home(values)?;
    let mut configs: Vec<_> = project.ancestors().map(|p| p.join(".cargo")).collect();
    configs.push(cargo_home.clone());
    for dir in configs {
        // Cargo prefers extensionless config when both exist.
        for file in [dir.join("config"), dir.join("config.toml")] {
            if !file.is_file() {
                continue;
            }
            let table: toml::Value = toml::from_str(&fs::read_to_string(file)?)?;
            if let Some(root) = table
                .get("install")
                .and_then(|i| i.get("root"))
                .and_then(toml::Value::as_str)
            {
                let root = PathBuf::from(root);
                if !root.is_absolute() {
                    return Err("relative Cargo install root cannot be certified".into());
                }
                return Ok(root);
            }
            break;
        }
    }
    Ok(cargo_home)
}

/// Built-in Cargo commands use the dev/test (debug) and release profiles.
/// Keep both native trees and any cross-target trees with those profiles:
/// host build scripts and dependencies may also be present. Root files and
/// symlinks remain evidence. Other real top-level directories can contain
/// arbitrary user data, not Cargo build artifacts; do not walk them.
///
/// Fall back to the full inventory when no conventional layout is evident.
/// Never follow directory symlinks while discovering profile trees, and let
/// the strict inventory reject links from retained trees into excluded data.
pub(in crate::bs::cache) fn cargo_output_tree(hash: &mut Hash, root: &Path) -> Fallible<usize> {
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err("expected a real Cargo output directory".into());
    }
    let profiles = ["debug", "release"];
    let mut excluded = Vec::new();
    let mut conventional = false;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if matches!(name.to_str(), Some("debug" | "release")) {
            conventional = true;
            continue;
        }
        // These are already excluded by inventory_tree. Do not probe them.
        if matches!(
            name.to_str(),
            Some(".git" | ".hg" | ".svn" | ".bzr" | ".pijul" | CACHE_DIR | ".pixi")
        ) {
            excluded.push(path);
            continue;
        }
        let mut cross_target = false;
        for profile in profiles {
            // Existence (even of a symlink) is enough to retain a potential
            // profile. The inventory, not this discovery, validates it.
            match fs::symlink_metadata(path.join(profile)) {
                Ok(_) => {
                    cross_target = true;
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        if cross_target {
            conventional = true;
        } else {
            excluded.push(path);
        }
    }
    if conventional {
        tree(hash, root, &excluded, false)
    } else {
        tree(hash, root, &[], false)
    }
}

fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut input = text.as_bytes().iter().copied();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let hi = (input.next()? as char).to_digit(16)?;
            let lo = (input.next()? as char).to_digit(16)?;
            bytes.push((hi * 16 + lo) as u8);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

pub(in crate::bs::cache) fn cargo_installation(hash: &mut Hash, project: &Path, values: &Env) -> Fallible<Option<PathBuf>> {
    let root = cargo_install_root(project, values)?;
    let registry = root.join(".crates2.json");
    // Match the exact path-installed package, not merely an unrelated
    // executable of the same name elsewhere in the installation root.
    let metadata: serde_json::Value = serde_json::from_slice(&fs::read(&registry)?)?;
    let records = metadata["installs"]
        .as_object()
        .ok_or("invalid Cargo installation registry")?;
    let project = project.canonicalize()?;
    let mut matched = 0;
    let mut self_binary = None;
    let wrapper_bin = format!("build-wrapper{}", env::consts::EXE_SUFFIX);
    for (id, value) in records {
        let Some((package, url)) = id.split_once(" (path+file://") else {
            continue;
        };
        let Some(url) = url.strip_suffix(')') else {
            continue;
        };
        let Some(path) = percent_decode(url) else {
            continue;
        };
        #[cfg(windows)]
        let path = path.strip_prefix('/').unwrap_or(&path);
        if Path::new(&path).canonicalize().ok().as_deref() != Some(&project) {
            continue;
        }
        hash.bytes(id.as_bytes());
        hash.bytes(&serde_json::to_vec(value)?);
        let bins = value["bins"]
            .as_array()
            .ok_or("invalid Cargo installed binary list")?;
        for bin in bins {
            let name = bin.as_str().ok_or("invalid Cargo binary name")?;
            if !matches!(
                Path::new(name).components().collect::<Vec<_>>().as_slice(),
                [std::path::Component::Normal(_)]
            ) {
                return Err("invalid Cargo binary name".into());
            }
            let binary = root.join("bin").join(name);
            hash.file(&binary, true)?;
            if package.split_whitespace().next() == Some("build-wrapper") && name == wrapper_bin {
                self_binary = Some(binary);
            }
            matched += 1;
        }
    }
    if matched == 0 {
        return Err("no matching installed Cargo binaries".into());
    }
    Ok(self_binary)
}
