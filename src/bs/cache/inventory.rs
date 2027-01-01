// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Sorted filesystem inventories used by input, output and installation fingerprints.

use super::{CACHE_DIR, Fallible};
use crate::hash::Fingerprint as Hash;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Deterministic sorted traversal. Directory times are not useful for
/// freshness; file identity, permissions, size and timestamps are.
pub(super) fn tree(hash: &mut Hash, root: &Path, excluded: &[PathBuf], content: bool) -> Fallible<usize> {
    inventory_tree(hash, root, excluded, content, false)
}

// Conan stores symlinks in exported recipes and packages. A dangling link is
// an observable inventory state, not a reason to reject the whole cache.
// Native Conan source trees can also contain optional links (e.g. Justfile).
// Other source and build output trees retain the existing strict behavior.
pub(super) fn inventory_tree(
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

pub(super) fn optional_tree(hash: &mut Hash, root: &Path, content: bool) -> Fallible<usize> {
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
