// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Output paths, build evidence and dependency/installation snapshots.

use super::{Fallible, ValidationCache};
use super::backends::cargo::cargo_output_tree;
use super::backends::conan::{conan_inventory, conan_storage, native_source_revision};
use super::environment::{Env, home};
use super::installation::installation;
use super::inventory::{optional_tree, tree};
use super::receipt::Snapshot;
use crate::hash::Fingerprint as Hash;
use crate::BuildSystem;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

// A configured external target can contain `..` before its directory is
// first created (Cargo reports such paths verbatim). Resolve the longest
// existing ancestor, including symlinks, then append only normal components.
pub(super) fn normalize_output(path: &Path) -> Fallible<PathBuf> {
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


impl ValidationCache<'_> {
    pub(super) fn outputs(&self) -> Vec<PathBuf> {
        vec![self.target.clone()]
    }
    pub(super) fn snapshot_with_inputs(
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
            native_source_revision(&self.runner.project_dir, &mut output)?;
        }
        self.diagnostics.timing(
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
                self.diagnostics.timing(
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
        self.diagnostics.timing(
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
        self.diagnostics.timing(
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
}
