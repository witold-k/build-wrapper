// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! CLI validation receipts. A receipt is only a shortcut for the same
//! successful pipeline with matching inputs, output inventory and installation.
use crate::hash::{Fingerprint as Hash, SampleCache, full_file_hash, hex_digest};
use crate::{
    BltRunner, BuildSystem, CommandSpec, ExecutionEnvironment, RunReport, Stage, StageResult,
    StageStatus, process,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

const CACHE_DIR: &str = ".build-wrapper-cache";
const STATE: &str = "state.json";
const SCHEMA: u32 = 9;
const SAMPLES: &str = "samples-v1.json";

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

// Keep JSON stdout untouched; only emit phases when the CLI requested
// diagnostics explicitly.
fn timing(enabled: bool, start: Instant, message: std::fmt::Arguments<'_>) {
    if enabled {
        crate::progress::emit(format_args!(
            "Cache: {message} ({} ms)",
            start.elapsed().as_millis()
        ));
    }
}

/// Deterministic sorted traversal. Directory times are not useful for
/// freshness; file identity, permissions, size and timestamps are.
fn tree(hash: &mut Hash, root: &Path, excluded: &[PathBuf], content: bool) -> Fallible<usize> {
    inventory_tree(hash, root, excluded, content, false)
}

// Conan stores symlinks in exported recipes and packages. A dangling link is
// an observable inventory state, not a reason to reject the whole cache.
// Native Conan source trees can also contain optional links (e.g. Justfile).
// Other source and build output trees retain the existing strict behavior.
fn inventory_tree(
    hash: &mut Hash,
    root: &Path,
    excluded: &[PathBuf],
    content: bool,
    allow_dangling_links: bool,
) -> Fallible<usize> {
    let mut pending = vec![root.to_path_buf()];
    let mut count = 0;
    while let Some(path) = pending.pop() {
        if excluded.iter().any(|e| path.starts_with(e)) {
            continue;
        }
        if path != root
            && path.file_name().is_some_and(|name| {
                matches!(
                    name.to_str(),
                    Some(".git" | ".hg" | ".svn" | ".bzr" | ".pijul" | CACHE_DIR | ".pixi")
                )
            })
        {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)
            .map_err(|err| format!("cannot inspect {}: {err}", path.display()))?;
        if metadata.is_dir() {
            if !content {
                hash.path(&path);
                hash.bytes(b"directory");
            }
            let mut entries = fs::read_dir(&path)
                .and_then(|entries| {
                    entries
                        .map(|e| e.map(|e| e.path()))
                        .collect::<io::Result<Vec<_>>>()
                })
                .map_err(|err| format!("cannot enumerate {}: {err}", path.display()))?;
            entries.sort_unstable_by(|a, b| b.cmp(a));
            pending.extend(entries);
        } else {
            let resolved = if metadata.is_symlink() {
                match path.canonicalize() {
                    Ok(target) => Some(target),
                    Err(err) if allow_dangling_links && err.kind() == io::ErrorKind::NotFound => {
                        hash.path(&path);
                        hash.bytes(b"dangling symlink");
                        hash.path(&fs::read_link(&path).map_err(|err| {
                            format!("cannot read link {}: {err}", path.display())
                        })?);
                        count += 1;
                        continue;
                    }
                    Err(err) => {
                        return Err(
                            format!("cannot resolve symlink {}: {err}", path.display()).into()
                        );
                    }
                }
            } else {
                None
            };
            if let Some(resolved) = resolved.filter(|target| target.is_dir()) {
                if !resolved.starts_with(root) || excluded.iter().any(|e| resolved.starts_with(e)) {
                    return Err(format!("untracked directory symlink {}", path.display()).into());
                }
                hash.path(&path);
                hash.path(&fs::read_link(&path)?);
                hash.path(&resolved);
            } else {
                hash.file_with_metadata(&path, &metadata, content)
                    .map_err(|err| format!("cannot fingerprint {}: {err}", path.display()))?;
            }
            count += 1;
        }
    }
    Ok(count)
}

struct WrapperIdentity {
    path: PathBuf,
    digest: String,
}

fn wrapper_identity() -> Fallible<&'static WrapperIdentity> {
    use std::sync::OnceLock;
    static ID: OnceLock<Option<WrapperIdentity>> = OnceLock::new();
    ID.get_or_init(|| {
        // Capture both path and content before a self-install can replace
        // the executable. On Linux current_exe may then point at a deleted inode.
        let path = env::current_exe().ok()?.canonicalize().ok()?;
        let digest = hex_digest(&full_file_hash(&path).ok()?);
        Some(WrapperIdentity { path, digest })
    })
    .as_ref()
    .ok_or_else(|| "wrapper identity unavailable".into())
}

/// Only a successful path install of this wrapper into the exact location
/// it was launched from may hand its receipt to the replacement executable.
fn receipt_wrapper(candidate: Option<&Path>) -> Fallible<String> {
    let running = wrapper_identity()?;
    if let Some(path) = candidate
        && fs::symlink_metadata(path)?.is_file()
        && path.canonicalize()? == running.path
    {
        return Ok(hex_digest(&full_file_hash(path)?));
    }
    Ok(running.digest.clone())
}

fn optional_tree(hash: &mut Hash, root: &Path, content: bool) -> Fallible<usize> {
    match fs::symlink_metadata(root) {
        Ok(meta) if meta.is_dir() => tree(hash, root, &[], content),
        Ok(_) => Err("expected a real directory".into()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            hash.path(root);
            hash.bytes(b"absent");
            Ok(0)
        }
        Err(err) => Err(err.into()),
    }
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
fn cargo_output_tree(hash: &mut Hash, root: &Path) -> Fallible<usize> {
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

fn probe(
    environment: &ExecutionEnvironment,
    project: &Path,
    program: &str,
    args: &[&str],
) -> Fallible<Vec<u8>> {
    let cmd = environment.wrap_command(CommandSpec::new(program).args(args.iter().copied()))?;
    let output = process::execute(&cmd, project)?;
    if !output.status.success() {
        // Preserve the actual Cargo metadata failure rather than hiding the
        // cause behind exit 101. Bound diagnostics and keep them local to the
        // validation report (the receipt contains only fingerprints).
        let reason = if program == "cargo" && args.first() == Some(&"metadata") {
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(1024)
                .collect::<String>()
        } else {
            String::new()
        };
        let detail = if reason.is_empty() {
            String::new()
        } else {
            format!(": {reason}")
        };
        return Err(format!(
            "{program} {} probe failed ({}){detail}",
            args.join(" "),
            output.status
        )
        .into());
    }
    Ok(output.stdout)
}

type Env = BTreeMap<String, String>;

fn effective_env(environment: &ExecutionEnvironment, project: &Path) -> Fallible<Env> {
    match environment {
        ExecutionEnvironment::Native => env::vars_os()
            .map(|(key, value)| {
                Ok((
                    key.into_string().map_err(|_| "non-UTF8 environment key")?,
                    value
                        .into_string()
                        .map_err(|_| "non-UTF8 environment value")?,
                ))
            })
            .collect(),
        ExecutionEnvironment::Pixi { manifest, .. } => {
            // An unmaterialized environment is not evidence of a stable toolchain.
            if !manifest.with_file_name("pixi.lock").is_file() {
                return Err("Pixi lockfile absent".into());
            }
            let bytes = probe(environment, project, "env", &["-0"])?;
            let text = String::from_utf8(bytes)?;
            text.split_terminator('\0')
                .map(|var| {
                    let (key, value) = var.split_once('=').ok_or("invalid environment probe")?;
                    Ok((key.to_owned(), value.to_owned()))
                })
                .collect()
        }
    }
}

fn env_path(values: &Env, key: &str) -> Option<PathBuf> {
    values.get(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn home(values: &Env) -> Fallible<PathBuf> {
    env_path(values, "HOME")
        .or_else(|| env_path(values, "USERPROFILE"))
        .ok_or_else(|| "home directory unavailable".into())
}

fn cargo_home(values: &Env) -> Fallible<PathBuf> {
    Ok(env_path(values, "CARGO_HOME").unwrap_or(home(values)?.join(".cargo")))
}

fn conan_home(values: &Env) -> Fallible<PathBuf> {
    Ok(env_path(values, "CONAN_HOME").unwrap_or(home(values)?.join(".conan2")))
}

fn program_path(program: &str, project: &Path, values: &Env) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.components().count() > 1 || path.is_absolute() {
        let path = project.join(path);
        return path.is_file().then_some(path);
    }
    env::split_paths(values.get("PATH")?).find_map(|dir| {
        let path = project.join(dir).join(program);
        if path.is_file() {
            return Some(path);
        }
        #[cfg(windows)]
        {
            let path = path.with_extension("exe");
            if path.is_file() {
                return Some(path);
            }
        }
        None
    })
}

fn tool_fingerprint(
    hash: &mut Hash,
    project: &Path,
    values: &Env,
    system: BuildSystem,
    environment: &ExecutionEnvironment,
) -> Fallible<()> {
    let programs: &[&str] = match system {
        BuildSystem::Cargo => &[
            "cargo",
            "rustc",
            "cargo-clippy",
            "clippy-driver",
            "cc",
            "ld",
        ],
        BuildSystem::Cmake => &["cmake", "ctest", "ninja", "cc", "c++", "ld"],
        BuildSystem::Meson => &["meson", "ninja", "conan", "cc", "c++", "ld", "python3"],
        BuildSystem::Conan => &[
            "conan", "cmake", "meson", "ninja", "cc", "c++", "ld", "python3",
        ],
        BuildSystem::Maven => &["mvn", "java", "javac"],
        BuildSystem::Make => &["make", "cc", "c++", "ld"],
        BuildSystem::Autotools => &["sh", "make", "autoreconf", "autoconf", "automake", "aclocal", "libtoolize", "m4", "cc", "c++", "ld", "pkg-config"],
        BuildSystem::Just => &["just", "make", "cc", "c++", "rustc", "cargo", "python3"],
        BuildSystem::Lake => &["lake", "lean", "cc", "ld"],
        BuildSystem::Bitbake => &["bitbake", "bitbake-layers", "python3"],
    };
    for program in programs {
        hash.bytes(program.as_bytes());
        if let Some(path) = program_path(program, project, values) {
            // Sample content as well as file metadata, including large tools.
            hash.file(&path, true)?;
        } else {
            hash.bytes(b"not found");
        }
    }
    // Rustup and elan proxies can select a different compiler without the
    // launcher itself changing. Query the actual selected toolchain.
    if system == BuildSystem::Cargo
        && program_path("cargo", project, values).is_some_and(|p| {
            p.canonicalize()
                .ok()
                .and_then(|p| p.file_stem().map(|s| s == "rustup"))
                .unwrap_or(false)
        })
        && program_path("rustc", project, values).is_some_and(|p| {
            p.canonicalize()
                .ok()
                .and_then(|p| p.file_stem().map(|s| s == "rustup"))
                .unwrap_or(false)
        })
    {
        hash.bytes(&probe(environment, project, "rustc", &["-Vv"])?);
        hash.bytes(&probe(environment, project, "cargo", &["-V"])?);
    }
    if system == BuildSystem::Lake
        && program_path("lean", project, values).is_some_and(|p| {
            p.canonicalize()
                .ok()
                .and_then(|p| p.file_stem().map(|s| s == "elan"))
                .unwrap_or(false)
        })
    {
        hash.bytes(&probe(environment, project, "lean", &["--version"])?);
    }
    Ok(())
}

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

fn cargo_inputs(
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

fn conan_storage(values: &Env) -> Fallible<PathBuf> {
    let home = conan_home(values)?;
    let config = home.join("global.conf");
    if config.is_file() {
        for line in fs::read_to_string(config)?.lines() {
            if let Some((key, value)) = line.split_once('=')
                && key.trim() == "core.cache:storage_path"
            {
                let path = PathBuf::from(value.trim());
                if !path.is_absolute() {
                    return Err("unresolved Conan storage path".into());
                }
                return Ok(path);
            }
        }
    }
    Ok(home.join("p"))
}

// Resolve the same local-only dependency graphs as the pipeline. Never
// enumerate the shared Conan storage or hash its global SQLite index.
#[derive(Deserialize)]
struct ConanScope {
    records: Vec<(String, String, PathBuf)>,
    installed: Option<PathBuf>,
}

fn conan_inventory(
    hash: &mut Hash,
    root: &Path,
    runner: &BltRunner,
    environment: &ExecutionEnvironment,
    values: &Env,
    system: BuildSystem,
) -> Fallible<(usize, usize)> {
    let mut commands = Vec::new();
    let stages = if system == BuildSystem::Conan {
        vec![&runner.commands.setup, &runner.commands.build, &runner.install]
    } else {
        vec![&runner.prepare]
    };
    for command in stages.into_iter().flatten() {
        let args = if command.program == "conan" {
            &command.args[..]
        } else if matches!(environment, ExecutionEnvironment::Pixi { .. }) {
            let separator = command.args.iter().position(|arg| arg == "--")
                .ok_or("unrecognized Conan command")?;
            if command.args.get(separator + 1).map(String::as_str) != Some("conan") {
                return Err("unrecognized Conan command".into());
            }
            &command.args[separator + 2..]
        } else {
            return Err("unrecognized Conan command".into());
        };
        if !command.env.is_empty() {
            return Err("custom Conan command environment".into());
        }
        commands.push(args);
    }
    if commands.is_empty() {
        return Err("missing Conan graph command".into());
    }
    // Pip/venv installations may use a different interpreter than PATH's
    // python3. Use the Conan entry point's Python shebang where available.
    let mut python = "python3".to_owned();
    if let Some(conan) = program_path("conan", &runner.project_dir, values) {
        use std::io::Read;
        let mut header = Vec::new();
        File::open(conan)?.take(1024).read_to_end(&mut header)?;
        if let Some(line) = header.split(|b| *b == b'\n').next()
            && let Ok(line) = std::str::from_utf8(line)
            && let Some(interpreter) = line.strip_prefix("#!")
            && let Some(path) = interpreter.split_whitespace().next()
            && Path::new(path).is_absolute()
            && Path::new(path).file_name().is_some_and(|name| name.to_string_lossy().starts_with("python"))
        {
            python = path.to_owned();
        }
    }
    let args = serde_json::to_string(&commands)?;
    let command = environment.wrap_command(CommandSpec::new(python).args([
        "-c", include_str!("conan_cache.py"), args.as_str(),
    ]))?;
    let result = process::execute(&command, &runner.project_dir)?;
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let reason = stderr.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("no diagnostic");
        return Err(format!("Conan graph probe failed ({}): {reason}", result.status).into());
    }
    let mut scope: ConanScope = serde_json::from_slice(&result.stdout)?;
    scope.records.sort_unstable();
    scope.records.dedup();
    let root = root.canonicalize()?;
    hash.path(&root);
    let mut files = 0;
    let mut installed_files = 0;
    let mut scanned = BTreeMap::new();
    let mut found_install = false;
    for (kind, reference, path) in scope.records {
        if reference.is_empty() || !path.is_absolute() || !path.starts_with(&root) {
            return Err("invalid Conan cache scope".into());
        }
        hash.bytes(kind.as_bytes());
        hash.bytes(reference.as_bytes());
        hash.path(&path);
        let count = if let Some(count) = scanned.get(&path) {
            *count
        } else {
            let count = match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() && path.canonicalize()?.starts_with(&root) => {
                    inventory_tree(hash, &path, &[], false, true)?
                }
                Err(err) if kind == "sources" && err.kind() == io::ErrorKind::NotFound => {
                    hash.bytes(b"absent");
                    0
                }
                _ => return Err(format!("missing or invalid scoped Conan directory {}", path.display()).into()),
            };
            files += count;
            scanned.insert(path.clone(), count);
            count
        };
        if kind == "package" && scope.installed.as_ref() == Some(&path) {
            found_install = true;
            installed_files = count;
        }
    }
    if system == BuildSystem::Conan && runner.install.is_some() && !found_install {
        return Err("missing exact exported Conan package".into());
    }
    Ok((files, installed_files))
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

fn cargo_installation(hash: &mut Hash, project: &Path, values: &Env) -> Fallible<Option<PathBuf>> {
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

fn installation(
    system: BuildSystem,
    project: &Path,
    target: &Path,
    values: &Env,
    samples: &RefCell<SampleCache>,
) -> Fallible<(String, Option<PathBuf>)> {
    let mut hash = Hash::with_samples(samples);
    let mut self_binary = None;
    match system {
        BuildSystem::Cargo => {
            self_binary = cargo_installation(&mut hash, project, values)?;
        }
        BuildSystem::Cmake | BuildSystem::Meson => {
            let manifest = if system == BuildSystem::Cmake {
                target.join("install_manifest.txt")
            } else {
                target.join("meson-logs/install-log.txt")
            };
            hash.file(&manifest, true)?;
            let mut files = 0;
            for line in fs::read_to_string(&manifest)?.lines() {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let path = PathBuf::from(line);
                if !path.is_absolute() {
                    return Err("non-absolute installation entry".into());
                }
                let path = if system == BuildSystem::Cmake {
                    if let Some(dest) = env_path(values, "DESTDIR") {
                        dest.join(path.strip_prefix(Path::new("/"))?)
                    } else {
                        path
                    }
                } else {
                    path
                };
                if path.is_dir() && !path.is_symlink() {
                    hash.path(&path);
                    hash.bytes(b"installed directory");
                } else {
                    hash.file(&path, true)?;
                    files += 1;
                }
            }
            if files == 0 {
                return Err("no installed files to validate".into());
            }
        }
        BuildSystem::Autotools | BuildSystem::Make => {
            // Native Make-style installations default to a build-local
            // DESTDIR. Validate the actual staged files, not a success stamp.
            let stage = target.join("stage");
            if optional_tree(&mut hash, &stage, true)? == 0 {
                return Err("no staged Make installation files to validate".into());
            }
        }
        _ => return Err("no supported installation profile".into()),
    }
    Ok((hash.finish(), self_binary))
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Snapshot {
    input: String,
    output: String,
    installed: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    schema: u32,
    #[serde(default)]
    wrapper: String,
    snapshot: Snapshot,
    // Files newly produced by a successful in-source Make build, and
    // explicitly ignored by Git. They are validated as output evidence.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    make_outputs: BTreeSet<PathBuf>,
    stages: Vec<(Stage, StageStatus)>,
}

#[derive(Default)]
struct InputDetails {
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

    fn changes(&self, after: &Self) -> String {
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

pub struct ValidationCache<'a> {
    runner: &'a BltRunner,
    system: BuildSystem,
    target: PathBuf,
    environment: &'a ExecutionEnvironment,
    state: PathBuf,
    samples: RefCell<SampleCache>,
    input_details: RefCell<Option<InputDetails>>,
    make_ignored_before: BTreeSet<PathBuf>,
    make_outputs: RefCell<BTreeSet<PathBuf>>,
    diagnostics: bool,
    _lock: File,
}

// A shared Cargo target may serve several source projects. Keep their locks
// and receipts distinct, while retaining the selected output directory as
// the only place where validation state is written.
fn cache_dir(project: &Path, target: &Path) -> PathBuf {
    let mut hash = Hash::default();
    hash.path(project);
    target.join(CACHE_DIR).join(hash.finish())
}

fn ensure_real_dir(dir: &Path) -> Fallible<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if !meta.is_dir() => {
            return Err(
                format!("cache directory is not a real directory: {}", dir.display()).into(),
            );
        }
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if let Err(err) = fs::create_dir(dir)
                && (err.kind() != io::ErrorKind::AlreadyExists
                    || !fs::symlink_metadata(dir)?.is_dir())
            {
                return Err(err.into());
            }
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

fn open_cache_dir(dir: &Path) -> Fallible<(PathBuf, File)> {
    ensure_real_dir(dir)?;
    let lock_path = dir.join("lock");
    if fs::symlink_metadata(&lock_path).is_ok_and(|m| !m.is_file()) {
        return Err("invalid cache lock".into());
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    lock.lock()?;
    Ok((dir.join(STATE), lock))
}

fn open_cache(project: &Path, target: &Path) -> Fallible<(PathBuf, File)> {
    if project.starts_with(target) {
        return Err("cache output overlaps project sources".into());
    }
    fs::create_dir_all(target)?;
    ensure_real_dir(&target.join(CACHE_DIR))?;
    open_cache_dir(&cache_dir(project, target))
}

fn load_samples(state: &Path) -> SampleCache {
    let path = state.with_file_name(SAMPLES);
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return SampleCache::default();
    }
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Fallible<()> {
    use std::io::Write;
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)?;
    let result = (|| -> Fallible<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn remove_state(state: &Path) -> Fallible<()> {
    for path in [state, &state.with_file_name(SAMPLES)] {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

// Remove the previous source-root cache format on upgrade, not arbitrary
// untracked source files. Never follow a symlink or recursively remove this
// directory: unknown entries belong to the user.
fn remove_legacy_cache(project: &Path) -> Fallible<()> {
    let dir = project.join(CACHE_DIR);
    match fs::symlink_metadata(&dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(format!("invalid legacy cache directory {}", dir.display()).into()),
        Err(err) => return Err(err.into()),
    }
    let (state, lock) = open_cache_dir(&dir)?;
    remove_state(&state)?;
    // Remove only recognizable temporary files left by interrupted writes.
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let generated = name.to_str().is_some_and(|name| {
            ["state.", "samples-v1."].iter().any(|prefix| {
                name.strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix(".tmp"))
                    .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
            })
        });
        if generated && entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    drop(lock);
    match fs::remove_file(dir.join("lock")) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    match fs::remove_dir(&dir) {
        Ok(()) => Ok(()),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound
            ) =>
        {
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

fn invalidate_dir(project: &Path, target: &Path) -> Fallible<()> {
    let parent = target.join(CACHE_DIR);
    let dir = cache_dir(project, target);
    for path in [&parent, &dir] {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(format!("invalid cache directory {}", path.display()).into()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        }
    }
    let (state, _lock) = open_cache_dir(&dir)?;
    remove_state(&state)
}

/// Invalidate the selected output, including external or isolated targets.
pub fn invalidate_target(project: &Path, system: BuildSystem, target: &Path) -> Fallible<()> {
    let target = if system == BuildSystem::Bitbake {
        bitbake_output(project)?
    } else {
        project.join(target)
    };
    invalidate_dir(project, &normalize_output(&target)?)
}

/// Invalidate conventional output locations and remove obsolete source-root state.
pub fn invalidate(project: &Path) -> Fallible<()> {
    remove_legacy_cache(project)?;
    for target in ["build", "build/install-release", "target", ".lake/build"] {
        invalidate_dir(project, &project.join(target))?;
    }
    Ok(())
}

fn bitbake_output(project: &Path) -> Fallible<PathBuf> {
    for name in ["conf/local.conf", "conf/bitbake.conf"] {
        let path = project.join(name);
        if !path.is_file() {
            continue;
        }
        for line in fs::read_to_string(path)?.lines().rev() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().trim_end_matches(['?', ':', '+', '.']).trim();
            if key != "TMPDIR" {
                continue;
            }
            let value = value
                .trim()
                .trim_matches('"')
                .replace("${TOPDIR}", &project.to_string_lossy());
            if value.is_empty() || value.contains("${") || value.contains('"') {
                return Err("dynamic BitBake TMPDIR cannot be fingerprinted".into());
            }
            return Ok(project.join(value));
        }
    }
    Ok(project.join("tmp"))
}

// A configured external target can contain `..` before its directory is
// first created (Cargo reports such paths verbatim). Resolve the longest
// existing ancestor, including symlinks, then append only normal components.
fn normalize_output(path: &Path) -> Fallible<PathBuf> {
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(resolved) => {
                let suffix = path.strip_prefix(ancestor)?;
                if suffix
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
                {
                    return Err("unresolved output path components".into());
                }
                return Ok(if suffix.as_os_str().is_empty() {
                    resolved
                } else {
                    resolved.join(suffix)
                });
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        }
    }
    Err("cannot locate output directory ancestor".into())
}

/// Git-ignored, untracked files are only *candidates* for Make outputs.
/// Pre-existing ignored files remain inputs unless a prior successful run
/// recorded their creation. This must not hide an ignored local configuration.
fn make_ignored_files(project: &Path, target: &Path) -> Fallible<BTreeSet<PathBuf>> {
    if !project.ancestors().any(|dir| dir.join(".git").exists()) {
        return Ok(BTreeSet::new());
    }
    let output = process::execute(
        &CommandSpec::new("git").args([
            "ls-files", "--others", "--ignored", "--exclude-standard", "-z", "--", ".",
        ]),
        project,
    )?;
    if !output.status.success() {
        return Err("cannot inventory ignored Make files".into());
    }
    let mut files = BTreeSet::new();
    for entry in output.stdout.split(|byte| *byte == 0).filter(|entry| !entry.is_empty()) {
        let path = PathBuf::from(std::str::from_utf8(entry)?);
        if path.components().any(|part| {
            !matches!(part, std::path::Component::Normal(name)
                if !matches!(name.to_str(), Some(".git" | ".pixi" | CACHE_DIR)))
        }) {
            continue;
        }
        let absolute = project.join(&path);
        if !absolute.starts_with(target)
            && fs::symlink_metadata(&absolute).is_ok_and(|meta| !meta.is_dir())
        {
            files.insert(path);
        }
    }
    Ok(files)
}

impl<'a> ValidationCache<'a> {
    pub fn new(
        runner: &'a BltRunner,
        system: BuildSystem,
        target: &Path,
        environment: &'a ExecutionEnvironment,
    ) -> Fallible<Self> {
        let target = if system == BuildSystem::Bitbake {
            bitbake_output(&runner.project_dir)?
        } else {
            runner.project_dir.join(target)
        };
        let target = normalize_output(&target)?;
        remove_legacy_cache(&runner.project_dir)?;
        let (state, lock) = open_cache(&runner.project_dir, &target)?;
        let make_ignored_before = if system == BuildSystem::Make {
            make_ignored_files(&runner.project_dir, &target)?
        } else {
            BTreeSet::new()
        };
        let make_outputs = if system == BuildSystem::Make
            && fs::symlink_metadata(&state).is_ok_and(|meta| meta.is_file())
        {
            fs::read(&state).ok()
                .and_then(|bytes| serde_json::from_slice::<Receipt>(&bytes).ok())
                .filter(|receipt| receipt.schema == SCHEMA)
                .map(|receipt| receipt.make_outputs.intersection(&make_ignored_before).cloned().collect())
                .unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        Ok(Self {
            runner,
            system,
            target,
            environment,
            samples: RefCell::new(load_samples(&state)),
            input_details: RefCell::new(None),
            make_ignored_before,
            make_outputs: RefCell::new(make_outputs),
            diagnostics: false,
            state,
            _lock: lock,
        })
    }
    pub fn with_diagnostics(mut self, enabled: bool) -> Self {
        self.diagnostics = enabled;
        self
    }
    pub fn clear(&self) -> Fallible<()> {
        match fs::remove_file(&self.state) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
    fn outputs(&self) -> Vec<PathBuf> {
        vec![self.target.clone()]
    }
    fn inputs(&self) -> Fallible<(String, Env)> {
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
    // projectsetup acquires its pinned source during the Conan build, so
    // fingerprint its Git metadata as output evidence, not pre-build input.
    // The ordinary tree inventory deliberately excludes .git; a commit with
    // identical files (including a submodule gitlink) must still invalidate
    // a receipt. The source folder is shared with release-install builds.
    fn native_conan_source_revision(&self, hash: &mut Hash) -> Fallible<()> {
        let source = self.runner.project_dir.join("build/projectsetup-source");
        if !source.join(".projectsetup-source-id").is_file() {
            return Ok(());
        }
        hash.file(&source.join(".projectsetup-source-id"), true)?;
        if source.join(".git").exists() {
            hash.bytes(b"projectsetup native Git source");
            for args in [
                &["rev-parse", "HEAD"][..],
                &["submodule", "status", "--recursive"][..],
            ] {
                let output =
                    process::execute(&CommandSpec::new("git").args(args.iter().copied()), &source)?;
                if !output.status.success() {
                    return Err("cannot identify projectsetup native Git source revision".into());
                }
                hash.bytes(&output.stdout);
            }
        }
        Ok(())
    }

    fn snapshot_with_inputs(
        &self,
        input: String,
        values: &Env,
    ) -> Fallible<(Snapshot, Option<PathBuf>)> {
        let started = Instant::now();
        let mut output = Hash::default();
        let mut count = 0;
        for path in self.outputs() {
            count += if self.system == BuildSystem::Cargo {
                cargo_output_tree(&mut output, &path)?
            } else {
                optional_tree(&mut output, &path, false)?
            };
        }
        for path in self.make_outputs.borrow().iter() {
            count += tree(&mut output, &self.runner.project_dir.join(path), &[], true)?;
        }
        if count == 0 {
            return Err("no output evidence".into());
        }
        if self.system == BuildSystem::Conan {
            self.native_conan_source_revision(&mut output)?;
        }
        timing(
            self.diagnostics,
            started,
            format_args!("Build outputs: {count} files"),
        );
        let started = Instant::now();
        // Verify local dependency cache inventory where the backend uses it.
        let mut dependency_files = 0;
        let mut conan_evidence = None;
        if self.system == BuildSystem::Conan
            || (self.system == BuildSystem::Meson && self.runner.prepare.is_some())
        {
            // Resolve and scan selected Conan packages once. Reuse the
            // same digest as the installation evidence.
            let mut dependency_hash = Hash::default();
            let storage = conan_storage(values)?;
            let inventory = conan_inventory(
                &mut dependency_hash,
                &storage,
                self.runner,
                self.environment,
                values,
                self.system,
            );
            if let Err(err) = &inventory {
                timing(
                    self.diagnostics,
                    started,
                    format_args!("Conan inventory failed at {}: {err}", storage.display()),
                );
            }
            let (files, package_files) = inventory?;
            dependency_files += files;
            let digest = dependency_hash.finish();
            output.bytes(digest.as_bytes());
            conan_evidence = Some((package_files, digest));
        }
        if self.system == BuildSystem::Maven {
            dependency_files +=
                optional_tree(&mut output, &home(values)?.join(".m2/repository"), false)?;
        }
        timing(
            self.diagnostics,
            started,
            format_args!("Backend dependency outputs: {dependency_files} files"),
        );
        let started = Instant::now();
        let installed = self
            .runner
            .install
            .as_ref()
            .map(|_| {
                if self.system == BuildSystem::Conan {
                    return match conan_evidence {
                        Some((files, digest)) if files > 0 => Ok((digest, None)),
                        _ => Err("no Conan cache packages".into()),
                    };
                }
                installation(
                    self.system,
                    &self.runner.project_dir,
                    &self.target,
                    values,
                    &self.samples,
                )
            })
            .transpose()?;
        timing(
            self.diagnostics,
            started,
            format_args!("Installation evidence"),
        );
        let (installed, self_binary) = match installed {
            Some((digest, candidate)) => (Some(digest), candidate),
            None => (None, None),
        };
        Ok((
            Snapshot {
                input,
                output: output.finish(),
                installed,
            },
            self_binary,
        ))
    }
    fn expected_stages(&self) -> Vec<Stage> {
        let mut stages = Vec::new();
        if self.runner.profile_check.is_some() {
            stages.extend([Stage::ProfileCheck, Stage::ProfileDetect]);
        }
        stages.extend(
            self.runner
                .recipe_exports
                .iter()
                .map(|_| Stage::RecipeExport),
        );
        if self.runner.prepare.is_some() {
            stages.push(Stage::Prepare);
        }
        stages.extend([Stage::Setup, Stage::Build, Stage::Lint, Stage::Test]);
        if self.runner.install.is_some() {
            stages.push(Stage::Install);
        }
        stages
    }

    pub fn hit(&self) -> Fallible<RunReport> {
        self.check().0
    }

    /// Return the pre-build input fingerprint if lookup already computed it,
    /// so a stale receipt does not require scanning all source files twice.
    pub fn check(&self) -> (Fallible<RunReport>, Option<String>) {
        let mut before = None;
        let result = self.check_inner(&mut before);
        (result, before)
    }

    fn check_inner(&self, before: &mut Option<String>) -> Fallible<RunReport> {
        let metadata = fs::symlink_metadata(&self.state).map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                "no previous validation receipt".to_owned()
            } else {
                format!("cannot read validation receipt: {err}")
            }
        })?;
        if !metadata.is_file() {
            return Err("validation receipt is not a regular file".into());
        }
        let receipt: Receipt = serde_json::from_slice(&fs::read(&self.state)?)?;
        if receipt.schema != SCHEMA {
            return Err("validation receipt schema changed".into());
        }
        if receipt
            .stages
            .iter()
            .map(|(stage, _)| *stage)
            .collect::<Vec<_>>()
            != self.expected_stages()
        {
            return Err("requested pipeline stages changed".into());
        }
        let build_status = if self.runner.install_builds && self.runner.commands.build.is_none() {
            StageStatus::Skipped
        } else {
            StageStatus::Succeeded
        };
        if !receipt.stages.contains(&(Stage::Build, build_status))
            || receipt
                .stages
                .iter()
                .any(|(_, status)| !matches!(status, StageStatus::Succeeded | StageStatus::Skipped))
            || (self.runner.install.is_some()
                && !receipt
                    .stages
                    .contains(&(Stage::Install, StageStatus::Succeeded)))
        {
            return Err("prior validation was incomplete".into());
        }
        let (input, values) = self.inputs()?;
        *before = Some(input.clone());
        if receipt.snapshot.input != input {
            return Err("source, configuration, environment or toolchain changed".into());
        }
        if receipt.wrapper != wrapper_identity()?.digest {
            return Err("wrapper executable changed".into());
        }
        let (snapshot, _) = self.snapshot_with_inputs(input, &values)?;
        if receipt.snapshot.output != snapshot.output {
            return Err("build outputs or dependency inventory changed".into());
        }
        if receipt.snapshot.installed != snapshot.installed {
            return Err("installed artifacts changed".into());
        }
        Ok(RunReport {
            stages: receipt
                .stages
                .into_iter()
                .map(|(stage, status)| StageResult {
                    stage,
                    status: if status == StageStatus::Succeeded {
                        StageStatus::UpToDate
                    } else {
                        StageStatus::Skipped
                    },
                    command: None,
                    exit_code: None,
                    stdout: String::new(),
                    stderr: String::new(),
                    diagnostics: Vec::new(),
                    duration_ms: 0,
                    error: None,
                })
                .collect(),
        })
    }
    pub fn input_before(&self) -> Fallible<String> {
        self.inputs().map(|(input, _)| input)
    }

    /// Profile detection and Conan's local configuration initialization are
    /// preparation, not compilation. Materialize them before the baseline.
    pub(crate) fn input_after_conan_bootstrap(&self) -> Fallible<String> {
        probe(self.environment, &self.runner.project_dir, "conan",
              &["remote", "list", "--format=json"])?;
        self.input_before()
    }
    pub fn save(&self, before: Option<&str>, report: &RunReport) -> Fallible<()> {
        if !report.succeeded() {
            return Ok(());
        }
        let previous = self.input_details.borrow_mut().take();
        if self.system == BuildSystem::Make {
            let ignored_after = make_ignored_files(&self.runner.project_dir, &self.target)?;
            let mut outputs = self.make_outputs.borrow_mut();
            outputs.retain(|path| ignored_after.contains(path));
            outputs.extend(ignored_after.difference(&self.make_ignored_before).cloned());
        }
        let (input, values) = self.inputs()?;
        // Never record a result for a different set of source/config inputs
        // than those observed before the build. Reject changed inputs before
        // scanning any output inventories, which cannot make this run cacheable.
        if before != Some(input.as_str()) {
            if let (Some(previous), Some(after)) = (previous, self.input_details.borrow().as_ref()) {
                return Err(format!("inputs changed during execution: {}", previous.changes(after)).into());
            }
            return Err("inputs changed during execution".into());
        }
        let (snapshot, self_binary) = self.snapshot_with_inputs(input, &values)?;
        let self_binary = self_binary.filter(|_| {
            self.system == BuildSystem::Cargo
                && self.runner.install_builds
                && report.stages.iter().any(|stage| {
                    stage.stage == Stage::Install && stage.status == StageStatus::Succeeded
                })
        });
        let wrapper = receipt_wrapper(self_binary.as_deref())?;
        if self.diagnostics && wrapper != wrapper_identity()?.digest {
            crate::progress::emit(format_args!(
                "Cache: Certified self-install replacement executable"
            ));
        }
        let receipt = Receipt {
            schema: SCHEMA,
            wrapper,
            snapshot,
            make_outputs: self.make_outputs.borrow().clone(),
            stages: report
                .stages
                .iter()
                .map(|stage| (stage.stage, stage.status))
                .collect(),
        };
        let started = Instant::now();
        {
            let mut samples = self.samples.borrow_mut();
            samples.prune();
            // The memo is optional; a write failure must not discard a valid receipt.
            if let Err(err) = serde_json::to_vec(&*samples)
                .map_err(Into::into)
                .and_then(|bytes| atomic_write(&self.state.with_file_name(SAMPLES), &bytes))
                && self.diagnostics
            {
                crate::progress::emit(format_args!("Cache: Sample memo not saved: {err}"));
            }
        }
        timing(self.diagnostics, started, format_args!("Sample memo saved"));
        atomic_write(&self.state, &serde_json::to_vec(&receipt)?)
            .map_err(|err| format!("cannot write receipt {}: {err}", self.state.display()).into())
    }
}
