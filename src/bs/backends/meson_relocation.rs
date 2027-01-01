// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Meson stores absolute paths in its configuration, even when Conan owns
//! the build. Recover positively identified, moved project-local output trees
//! before setup/reconfigure or the first validation-cache lookup.

use crate::BuildSystem;
use serde::Deserialize;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

#[derive(Deserialize)]
struct MesonInfo {
    directories: Directories,
}

#[derive(Deserialize)]
struct Directories {
    source: PathBuf,
    build: PathBuf,
    info: PathBuf,
}

fn real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// Restrict automatic recovery to local, non-symlinked output trees beneath
/// the current canonical project directory. Explicit external/isolated
/// targets and paths with traversal components are not automatically removed.
fn local_output(project: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(project) else {
        return false;
    };
    if relative.as_os_str().is_empty() {
        return false;
    }
    let mut current = project.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return false;
        };
        current.push(name);
        if !real_dir(&current) {
            return false;
        }
    }
    true
}

fn relocated(project: &Path, dir: &Path) -> bool {
    if !local_output(project, dir)
        || !real_dir(&dir.join("meson-private"))
        || !regular_file(&dir.join("meson-private/coredata.dat"))
        || !real_dir(&dir.join("meson-info"))
    {
        return false;
    }
    let marker = dir.join("meson-info/meson-info.json");
    // Meson's public introspection JSON is sufficient; do not deserialize
    // coredata.dat (Python pickle) or run a command against the stale tree.
    if !fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024) {
        return false;
    }
    let Ok(contents) = fs::read(&marker) else {
        return false;
    };
    let Ok(MesonInfo { directories: old }) = serde_json::from_slice(&contents) else {
        return false;
    };
    if !old.build.is_absolute()
        || !old.source.is_absolute()
        || old.info != old.build.join("meson-info")
        || old.build == dir
        || old.build.canonicalize().ok().as_deref() == Some(dir)
    {
        return false;
    }

    // Prove that the recorded source AND build paths match the layout of
    // this project at another root. Missing, malformed, unrelated or
    // legitimately external build metadata must not trigger deletion.
    let relative = dir.strip_prefix(project).expect("checked local output");
    if !old.build.ends_with(relative) {
        return false;
    }
    let Some(old_project) = old.build.ancestors().nth(relative.components().count()) else {
        return false;
    };
    if !old_project.is_absolute() || old_project == project {
        return false;
    }
    let Ok(source_relative) = old.source.strip_prefix(old_project) else {
        return false;
    };
    if source_relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return false;
    }
    let source = project.join(source_relative);
    source.join("meson.build").is_file()
        && source.canonicalize().is_ok_and(|p| p.starts_with(project))
}

/// Discover nested Meson configurations in the selected Conan output's
/// conventional meson/ hierarchy. Stop at a stale parent (its children
/// will be recreated with it), and avoid traversing compiler output trees.
fn collect(project: &Path, dir: &Path, depth: usize, stale: &mut Vec<PathBuf>) {
    if !local_output(project, dir) {
        return;
    }
    if relocated(project, dir) {
        stale.push(dir.to_path_buf());
        return;
    }
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.')
            || matches!(
                name.as_ref(),
                "target" | "meson-private" | "meson-info" | "meson-logs" | "subprojects"
            )
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        collect(project, &entry.path(), depth - 1, stale);
    }
}

/// Native relocation recovery is only useful for a build that may configure.
pub(crate) fn recover_before_build(
    project: &Path,
    system: BuildSystem,
    target: &Path,
    configure_only: bool,
    setup_mode: crate::SetupMode,
) -> Result<Vec<PathBuf>, String> {
    if (configure_only && system != BuildSystem::Meson)
        || (system == BuildSystem::Meson && setup_mode == crate::SetupMode::Never)
    {
        return Ok(Vec::new());
    }
    recover(project, system, target)
}

/// Remove verified stale configurations only, using the same protection
/// against tracked files/source directories as an explicit clean. Never
/// remove the old paths from Meson's metadata.
pub(crate) fn recover(
    project: &Path,
    system: BuildSystem,
    target: &Path,
) -> Result<Vec<PathBuf>, String> {
    if !matches!(system, BuildSystem::Meson | BuildSystem::Conan) {
        return Ok(Vec::new());
    }
    let target = project.join(target);
    if !local_output(project, &target) {
        return Ok(Vec::new());
    }
    let mut stale = Vec::new();
    if relocated(project, &target) {
        stale.push(target);
    } else if system == BuildSystem::Conan {
        // Conan recipes such as shmemqueue and libsimpleimageio own Meson
        // configurations below meson/, including meson/cpp and java/native-jni.
        // Do not touch sibling output profiles, e.g. build/install-release.
        collect(project, &target.join("meson"), 4, &mut stale);
    }
    stale.sort();
    // Validate all candidates before the first removal. This also rejects
    // source trees and Git-tracked files, even if metadata claims relocation.
    for dir in &stale {
        crate::bs::clean::validate_relocated_target(project, dir)?;
    }
    let mut removed = Vec::new();
    for dir in stale {
        if !relocated(project, &dir) {
            continue;
        }
        crate::bs::clean::validate_relocated_target(project, &dir)?;
        match fs::remove_dir_all(&dir) {
            Ok(()) => removed.push(dir),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!(
                    "cannot remove relocated Meson build {}: {err}",
                    dir.display()
                ));
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "build-wrapper-meson-relocated-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            let path = path.canonicalize().unwrap();
            fs::create_dir(path.join("cpp")).unwrap();
            fs::write(path.join("meson.build"), "project('fixture')").unwrap();
            fs::write(path.join("cpp/meson.build"), "project('fixture')").unwrap();
            Self(path)
        }

        fn config(&self, relative: &str, recorded_root: &Path) -> PathBuf {
            let dir = self.0.join(relative);
            fs::create_dir_all(dir.join("meson-private")).unwrap();
            fs::create_dir_all(dir.join("meson-info")).unwrap();
            fs::write(dir.join("meson-private/coredata.dat"), "generated").unwrap();
            let build = recorded_root.join(relative);
            fs::write(
                dir.join("meson-info/meson-info.json"),
                serde_json::json!({"directories":{
                    "source": recorded_root.join("cpp"),
                    "build": build,
                    "info": build.join("meson-info"),
                }})
                .to_string(),
            )
            .unwrap();
            dir
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_a_verified_nested_build_in_the_selected_profile_is_removed() {
        let old = Fixture::new();
        let current = Fixture::new();
        let healthy = current.config("build/install-release/meson", &current.0);
        let stale = current.config("build/install-release/meson/cpp", &old.0);
        let other_profile = current.config("build/meson", &old.0);
        let unrelated = current.config("build/install-release/meson/unrelated", &old.0);
        fs::write(
            unrelated.join("meson-info/meson-info.json"),
            r#"{"directories":{"source":"/unrelated/source","build":"/invalid","info":"/invalid"}}"#,
        )
        .unwrap();
        let old_copy = old.config("build/install-release/meson/cpp", &old.0);
        let unmarked = current.0.join("build/install-release/meson/unmarked");
        fs::create_dir_all(&unmarked).unwrap();

        let repair = || {
            recover(
                &current.0,
                BuildSystem::Conan,
                Path::new("build/install-release"),
            )
        };
        assert_eq!(repair().unwrap().as_slice(), std::slice::from_ref(&stale));
        assert!(!stale.exists());
        assert!(
            healthy.exists() && other_profile.exists() && unrelated.exists() && unmarked.exists()
        );
        assert!(old_copy.exists() && current.0.join("cpp/meson.build").exists());
        assert!(repair().unwrap().is_empty());
    }

    #[test]
    fn moved_project_inside_shared_cargo_target_recovers_only_its_output() {
        let old = Fixture::new();
        let host = Fixture::new();
        let cargo = host.0.join(".cargo");
        let project_path = cargo.join("target/build-wrapper-e2e/project");
        fs::create_dir_all(project_path.join("cpp")).unwrap();
        fs::write(project_path.join("meson.build"), "project('fixture')").unwrap();
        fs::write(project_path.join("cpp/meson.build"), "project('fixture')").unwrap();
        let current = Fixture(project_path);
        let stale = current.config("build", &old.0);
        let sibling = cargo.join("target/build-wrapper-e2e/sibling");
        let registry = cargo.join("registry/src/project");
        fs::create_dir_all(&sibling).unwrap();
        fs::create_dir_all(registry.join("build")).unwrap();
        fs::write(sibling.join("keep"), "sibling").unwrap();
        fs::write(registry.join("build/keep"), "registry").unwrap();

        // The exception must not apply to ordinary explicit cleanup.
        assert!(crate::bs::clean::validate_target(&current.0, &stale).is_err());
        let validate =
            |path: &Path| crate::bs::clean::validate_relocated_target(&current.0, path);
        assert!(validate(&stale).is_ok());
        for protected in [
            cargo.clone(),
            cargo.join("target"),
            sibling.clone(),
            registry.join("build"),
            current.0.join("../sibling"),
            current.0.join(".cargo/target/build"),
            current.0.join(".git/build"),
            current.0.join(".pixi/envs/build"),
            current.0.clone(),
        ] {
            assert!(
                validate(&protected).is_err(),
                "accepted {}",
                protected.display()
            );
        }
        assert!(
            crate::bs::clean::validate_relocated_target(&registry, &registry.join("build"))
                .is_err()
        );
        assert_eq!(
            recover(&current.0, BuildSystem::Meson, Path::new("build")).unwrap(),
            vec![stale.clone()]
        );
        assert!(!stale.exists());
        assert!(current.0.join("meson.build").is_file());
        assert!(sibling.join("keep").is_file());
        assert!(registry.join("build/keep").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_output_and_tracked_files_are_protected() {
        use std::os::unix::fs::symlink;
        use std::process::Command;

        let old = Fixture::new();
        let current = Fixture::new();
        let external = old.config("build", &old.0);
        symlink(&external, current.0.join("build")).unwrap();
        assert!(
            recover(&current.0, BuildSystem::Meson, Path::new("build"))
                .unwrap()
                .is_empty()
        );
        assert!(external.exists());
        fs::remove_file(current.0.join("build")).unwrap();

        let stale = current.config("build", &old.0);
        fs::write(stale.join("tracked.txt"), "preserve").unwrap();
        if !Command::new("git")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return;
        }
        for args in [&["init", "-q"][..], &["add", "build/tracked.txt"][..]] {
            let output = Command::new("git")
                .current_dir(&current.0)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        let error = recover(&current.0, BuildSystem::Meson, Path::new("build")).unwrap_err();
        assert!(error.contains("Git-tracked files"), "{error}");
        assert!(stale.join("tracked.txt").is_file());
    }
}
