// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Receipt schema, executable identity, atomic persistence, locking and invalidation.

use super::{CACHE_DIR, Fallible};
use super::backends::bitbake::bitbake_output;
use super::outputs::normalize_output;
use crate::hash::{Fingerprint as Hash, SampleCache, full_file_hash, hex_digest};
use crate::{BuildSystem, Stage, StageStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

const STATE: &str = "state.json";
pub(super) const SCHEMA: u32 = 9;
pub(super) const SAMPLES: &str = "samples-v1.json";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Snapshot {
    pub(super) input: String,
    pub(super) output: String,
    pub(super) installed: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Receipt {
    pub(super) schema: u32,
    #[serde(default)]
    pub(super) wrapper: String,
    pub(super) snapshot: Snapshot,
    // Files newly produced by a successful in-source Make build, and
    // explicitly ignored by Git. They are validated as output evidence.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) make_outputs: BTreeSet<PathBuf>,
    pub(super) stages: Vec<(Stage, StageStatus)>,
}


pub(super) struct WrapperIdentity {
    path: PathBuf,
    pub(super) digest: String,
}

pub(super) fn wrapper_identity() -> Fallible<&'static WrapperIdentity> {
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
pub(super) fn receipt_wrapper(candidate: Option<&Path>) -> Fallible<String> {
    let running = wrapper_identity()?;
    if let Some(path) = candidate
        && fs::symlink_metadata(path)?.is_file()
        && path.canonicalize()? == running.path
    {
        return Ok(hex_digest(&full_file_hash(path)?));
    }
    Ok(running.digest.clone())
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

pub(super) fn open_cache(project: &Path, target: &Path) -> Fallible<(PathBuf, File)> {
    if project.starts_with(target) {
        return Err("cache output overlaps project sources".into());
    }
    fs::create_dir_all(target)?;
    ensure_real_dir(&target.join(CACHE_DIR))?;
    open_cache_dir(&cache_dir(project, target))
}

pub(super) fn load_samples(state: &Path) -> SampleCache {
    let path = state.with_file_name(SAMPLES);
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return SampleCache::default();
    }
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(super) fn atomic_write(path: &Path, bytes: &[u8]) -> Fallible<()> {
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
pub(super) fn remove_legacy_cache(project: &Path) -> Fallible<()> {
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
