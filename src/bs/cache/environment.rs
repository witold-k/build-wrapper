// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Effective environment, native executable discovery and toolchain fingerprints.

use super::Fallible;
use crate::hash::Fingerprint as Hash;
use crate::{BuildSystem, CommandSpec, ExecutionEnvironment, process};
use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};

pub(super) fn probe(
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

pub(super) type Env = BTreeMap<String, String>;

pub(super) fn effective_env(environment: &ExecutionEnvironment, project: &Path) -> Fallible<Env> {
    match environment {
        ExecutionEnvironment::Container(_) => {
            Err("container environment cannot be fingerprinted on the host".into())
        }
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

pub(super) fn env_path(values: &Env, key: &str) -> Option<PathBuf> {
    values.get(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub(super) fn home(values: &Env) -> Fallible<PathBuf> {
    env_path(values, "HOME")
        .or_else(|| env_path(values, "USERPROFILE"))
        .ok_or_else(|| "home directory unavailable".into())
}

pub(super) fn cargo_home(values: &Env) -> Fallible<PathBuf> {
    Ok(env_path(values, "CARGO_HOME").unwrap_or(home(values)?.join(".cargo")))
}

pub(super) fn conan_home(values: &Env) -> Fallible<PathBuf> {
    Ok(env_path(values, "CONAN_HOME").unwrap_or(home(values)?.join(".conan2")))
}

pub(super) fn program_path(program: &str, project: &Path, values: &Env) -> Option<PathBuf> {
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

pub(super) fn tool_fingerprint(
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
        BuildSystem::Go => &["go"],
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
