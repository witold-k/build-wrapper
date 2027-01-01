// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Native installed artifact validation.

use super::Fallible;
use super::backends::cargo::cargo_installation;
use super::environment::{Env, env_path};
use super::inventory::optional_tree;
use crate::BuildSystem;
use crate::hash::{Fingerprint as Hash, SampleCache};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn installation(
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
