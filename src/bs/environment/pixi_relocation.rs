// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Recover only generated, relocated workspace-local Pixi environments.
//!
//! Pixi writes the absolute conda-meta directory into pixi_env_prefix and
//! checks it for every declared environment before launching a command.
//! Its interactive recovery removes the old prefix; a noninteractive
//! invocation fails with EnvironmentDirMoved. Reproduce that narrowly
//! scoped recovery before executing Pixi, rather than retrying commands.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const META: &str = "conda-meta";
const PREFIX_FILE: &str = "pixi_env_prefix";

fn local_dir(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.is_dir() && !meta.file_type().is_symlink()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("cannot inspect {}: {err}", path.display())),
    }
}

/// Return the verified stale prefixes removed under the selected manifest.
///
/// Do not follow symlinked/detached environments, interpret arbitrary marker
/// text as a removal target, or repair missing/malformed markers. Only an
/// absolute former workspace-local conda-meta path for this environment is
/// sufficient evidence. Never remove the *old* path recorded in the marker.
pub(super) fn recover(manifest: &Path) -> Result<Vec<PathBuf>, String> {
    let root = manifest
        .parent()
        .ok_or("Pixi manifest has no parent directory")?
        .canonicalize()
        .map_err(|err| format!("cannot resolve Pixi workspace: {err}"))?;
    let pixi = root.join(".pixi");
    let envs = pixi.join("envs");
    if !local_dir(&pixi)? || !local_dir(&envs)? {
        return Ok(Vec::new());
    }

    // Pixi checks all declared environments, not just the one selected by
    // --environment, so examine every installed local environment. Healthy
    // or unrecognized directories are left intact.
    let mut stale = Vec::new();
    for entry in
        fs::read_dir(&envs).map_err(|err| format!("cannot read {}: {err}", envs.display()))?
    {
        let entry = entry.map_err(|err| format!("cannot inspect {}: {err}", envs.display()))?;
        let prefix = entry.path();
        if !local_dir(&prefix)? {
            continue;
        }
        let metadata = prefix.join(META);
        if !local_dir(&metadata)? {
            continue;
        }
        let marker = metadata.join(PREFIX_FILE);
        let marker_metadata = match fs::symlink_metadata(&marker) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("cannot inspect {}: {err}", marker.display())),
        };
        // Pixi writes a small, regular UTF-8 path file. Do not follow links
        // or read arbitrary large or non-UTF-8 files.
        if !marker_metadata.is_file() || marker_metadata.len() > 32768 {
            continue;
        }
        let recorded = match fs::read_to_string(&marker) {
            Ok(text) => text,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => {
                continue;
            }
            Err(err) => return Err(format!("cannot read {}: {err}", marker.display())),
        };
        let old = Path::new(&recorded);
        let expected_suffix = Path::new(".pixi")
            .join("envs")
            .join(entry.file_name())
            .join(META);
        // Windows canonical paths may use a verbatim prefix while Pixi
        // records a normal drive path. Do not remove equivalent paths.
        let already_current = old == metadata
            || (cfg!(windows) && old.canonicalize().ok().as_ref() == Some(&metadata));
        if old.is_absolute() && old.ends_with(&expected_suffix) && !already_current {
            stale.push((prefix, marker, recorded));
        }
    }
    stale.sort();

    let mut removed = Vec::new();
    for (prefix, marker, recorded) in stale {
        // Recheck the evidence immediately before removal to avoid acting
        // on a prefix that was already refreshed after the initial scan.
        if !local_dir(&pixi)?
            || !local_dir(&envs)?
            || !local_dir(&prefix)?
            || !local_dir(&prefix.join(META))?
            || !fs::symlink_metadata(&marker).is_ok_and(|meta| meta.is_file())
            || fs::read_to_string(&marker).as_deref().ok() != Some(recorded.as_str())
        {
            continue;
        }
        // Never follow a redirected workspace path. remove_dir_all does not
        // follow symlinks inside the directory being removed.
        if prefix.canonicalize().ok().as_ref() != Some(&prefix) {
            continue;
        }
        match fs::remove_dir_all(&prefix) {
            Ok(()) => removed.push(prefix),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!(
                    "cannot remove relocated Pixi environment {}: {err}",
                    prefix.display()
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

    struct Workspace(PathBuf);
    impl Workspace {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "build-wrapper relocation {}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            let path = path.canonicalize().unwrap();
            fs::write(path.join("pixi.toml"), "[workspace]\nname = 'fixture'\n").unwrap();
            fs::write(path.join("pixi.lock"), "preserve-lock").unwrap();
            Self(path)
        }

        fn prefix(&self, name: &str) -> PathBuf {
            self.0.join(".pixi/envs").join(name)
        }

        fn installed(&self, name: &str, old: Option<&Path>) -> PathBuf {
            let prefix = self.prefix(name);
            let meta = prefix.join(META);
            fs::create_dir_all(&meta).unwrap();
            fs::write(prefix.join("generated"), "package").unwrap();
            if let Some(old) = old {
                fs::write(meta.join(PREFIX_FILE), old.to_str().unwrap()).unwrap();
            }
            prefix
        }

        fn recover(&self) -> Vec<PathBuf> {
            recover(&self.0.join("pixi.toml")).unwrap()
        }
    }
    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_moved_workspace_local_prefixes_are_removed() {
        let old = Workspace::new();
        let current = Workspace::new();
        let former = old.prefix("default").join(META);
        old.installed("default", Some(&former));
        let default = current.installed("default", Some(&former));
        let dev = current.installed("dev", Some(&old.prefix("dev").join(META)));
        let healthy = current.installed("healthy", Some(&current.prefix("healthy").join(META)));
        let unmarked = current.installed("unmarked", None);
        let malformed = current.installed("malformed", Some(Path::new("not an absolute path")));
        let unrelated = current.installed("unrelated", Some(&old.0));
        assert_eq!(current.recover(), [default.clone(), dev.clone()]);
        assert!(!default.exists());
        assert!(!dev.exists());
        assert!(healthy.exists() && unmarked.exists() && malformed.exists() && unrelated.exists());
        assert!(old.prefix("default").join("generated").is_file());
        assert_eq!(
            fs::read_to_string(current.0.join("pixi.lock")).unwrap(),
            "preserve-lock"
        );
        assert!(current.0.join("pixi.toml").is_file());
        assert!(current.recover().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn redirects_and_symlinked_markers_are_never_followed() {
        use std::os::unix::fs::symlink;
        let outside = Workspace::new();
        let current = Workspace::new();
        let former = outside.prefix("default").join(META);
        outside.installed("default", Some(&current.prefix("default").join(META)));
        fs::create_dir_all(current.0.join(".pixi")).unwrap();
        symlink(outside.0.join(".pixi/envs"), current.0.join(".pixi/envs")).unwrap();
        assert!(current.recover().is_empty());
        assert!(former.join(PREFIX_FILE).is_file());

        fs::remove_file(current.0.join(".pixi/envs")).unwrap();
        fs::create_dir(current.0.join(".pixi/envs")).unwrap();
        symlink(outside.prefix("default"), current.prefix("default")).unwrap();
        let other = current.installed("other", None);
        let outside_marker = outside.0.join("other-marker");
        fs::write(
            &outside_marker,
            outside.prefix("other").join(META).to_str().unwrap(),
        )
        .unwrap();
        symlink(outside_marker, other.join(META).join(PREFIX_FILE)).unwrap();
        assert!(current.recover().is_empty());
        assert!(outside.prefix("default").join("generated").is_file());
        assert!(other.join("generated").is_file());
    }
}
