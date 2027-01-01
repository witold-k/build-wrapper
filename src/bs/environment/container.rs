// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Execute in local containers using only the engine CLI.
use crate::{CommandSpec, process};
use serde::Deserialize;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerEngine {
    Docker,
    Podman,
}

impl ContainerEngine {
    pub fn program(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Mount {
    #[serde(rename = "Type")]
    kind: String,
    #[serde(default)]
    source: PathBuf,
    destination: PathBuf,
    #[serde(rename = "RW", default)]
    writable: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Inspect {
    id: String,
    state: State,
    mounts: Vec<Mount>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct State {
    running: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerEnvironment {
    engine: ContainerEngine,
    id: String,
    name: String,
    project: PathBuf,
    mounts: Vec<Mount>,
    // Optional explicit host UID/GID, verified in the container.
    user: Option<String>,
    // Shared by environment clones; only image-created containers are owned.
    _owned: Option<Arc<OwnedContainer>>,
}

#[derive(Debug, PartialEq, Eq)]
struct OwnedContainer {
    engine: ContainerEngine,
    id: String,
    project: PathBuf,
}

impl Drop for OwnedContainer {
    fn drop(&mut self) {
        let command = CommandSpec::new(self.engine.program()).args([
            "rm", "--force", "--volumes", "--", &self.id,
        ]);
        if let Err(error) = query(&command, &self.project) {
            crate::progress::emit(format_args!("cannot remove temporary container {}: {error}", self.id));
        }
    }
}

/// Keep lifecycle, image selection and identity mapping under wrapper control.
pub(crate) fn managed_option(flag: &str) -> bool {
    matches!(flag, "-u" | "-w" | "-d" | "-a" | "-q" |
        "--user" | "--userns" | "--uidmap" | "--gidmap" | "--subuidname" | "--subgidname" |
        "--workdir" | "--entrypoint" | "--pull" | "--rm" | "--restart" |
        "--cidfile" | "--replace" | "--detach" | "--attach" | "--quiet" | "--pod" |
        "--pod-id-file" | "--rootfs" | "--name")
}

pub(crate) fn valid_creation_flag(flag: &str) -> bool {
    if let Some(name) = flag.strip_prefix("--") {
        !name.is_empty() && !name.starts_with('-')
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    } else if let Some(name) = flag.strip_prefix('-') {
        name.len() == 1 && name.bytes().all(|b| b.is_ascii_alphanumeric())
    } else {
        false
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn host_user(project: &Path) -> Result<String, String> {
    let uid = numeric_id(&CommandSpec::new("id").args(["-u"]), project)?;
    let gid = numeric_id(&CommandSpec::new("id").args(["-g"]), project)?;
    Ok(format!("{uid}:{gid}"))
}

fn query(command: &CommandSpec, project: &Path) -> Result<String, String> {
    let output = process::execute(command, project)
        .map_err(|err| format!("cannot run {}: {err}", command.program))?;
    if !output.status.success() {
        return Err(format!(
            "{} {} failed ({}): {}",
            command.program,
            command.args.first().map_or("", String::as_str),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim_end()
        ));
    }
    String::from_utf8(output.stdout).map_err(|_| "non-UTF-8 container query output".into())
}

fn numeric_id(command: &CommandSpec, project: &Path) -> Result<u32, String> {
    query(command, project)?
        .trim()
        .parse()
        .map_err(|_| "invalid numeric user/group ID".into())
}

impl ContainerEnvironment {
    /// Start one temporary container per pipeline, not one per command.
    /// Create first to acquire an ID before start, so start failures clean up too.
    pub fn start(
        engine: ContainerEngine,
        image: &str,
        project: &Path,
        args: &[String],
    ) -> Result<Self, String> {
        if !cfg!(target_os = "linux") {
            return Err("container execution currently requires a local Linux host".into());
        }
        if image.is_empty() || image.starts_with('-') || image.chars().any(char::is_whitespace) {
            return Err("invalid container image name or ID".into());
        }
        let project = project.canonicalize()
            .map_err(|err| format!("cannot resolve container project: {err}"))?;
        let path = project.to_str().ok_or("container path is not UTF-8")?;
        if path.contains(':') {
            return Err("automatic container mounts do not support ':' in the project path".into());
        }
        let user = host_user(&project)?;
        let mut command = CommandSpec::new(engine.program()).args([
            "create", "--pull=never", "--label", "io.github.witold-k.build-wrapper=temporary",
            "--user", &user, "--volume", &format!("{path}:{path}"),
            "--workdir", path, "--entrypoint", "sleep",
        ]);
        if engine == ContainerEngine::Podman {
            command.args.push("--userns=keep-id".into());
        }
        // Each extra option is a single argv token, optionally with =VALUE.
        // Never allow positional tokens to replace the selected image or command.
        for arg in args {
            let flag = arg.split('=').next().unwrap_or("");
            if !valid_creation_flag(flag) || managed_option(flag) {
                return Err(format!("invalid or managed container creation option: {flag}"));
            }
            command.args.push(arg.clone());
        }
        command.args.extend(["--".into(), image.into(), "infinity".into()]);
        let id = query(&command, &project)?.trim().to_owned();
        if !valid_id(&id) {
            return Err("invalid container ID returned by create".into());
        }
        let owned = Arc::new(OwnedContainer { engine, id: id.clone(), project: project.clone() });
        query(&CommandSpec::new(engine.program()).args(["start", "--", &id]), &project)?;
        let mut environment = Self::connect(engine, &id, &project, true)?;
        if environment.id != id {
            return Err("created container ID differs from inspection".into());
        }
        environment.name = format!("{image}, {}", &id[..12]);
        environment._owned = Some(owned);
        Ok(environment)
    }

    pub fn connect(
        engine: ContainerEngine,
        name: &str,
        project: &Path,
        map_source: bool,
    ) -> Result<Self, String> {
        if !cfg!(target_os = "linux") {
            return Err("container execution currently requires a local Linux host".into());
        }
        if name.is_empty()
            || name.starts_with('-')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err("invalid container name or ID".into());
        }
        let project = project
            .canonicalize()
            .map_err(|err| format!("cannot resolve container project: {err}"))?;
        let command = CommandSpec::new(engine.program()).args(["container", "inspect", name]);
        let output = query(&command, &project)?;
        let mut inspected: Vec<Inspect> = serde_json::from_str(&output)
            .map_err(|err| format!("invalid container inspection: {err}"))?;
        if inspected.len() != 1 {
            return Err("container inspection must identify exactly one container".into());
        }
        let info = inspected.remove(0);
        if !info.state.running {
            return Err(format!("container {name} is not running"));
        }
        // Pin the ID rather than allowing a name to silently select a replacement.
        if !valid_id(&info.id) {
            return Err("invalid container ID returned by inspect".into());
        }
        let user = if map_source {
            Some(host_user(&project)?)
        } else {
            None
        };
        let environment = Self {
            engine,
            id: info.id,
            name: name.into(),
            project,
            mounts: info.mounts,
            user,
            _owned: None,
        };
        environment.validate_path(&environment.project)?;
        if let Some(user) = &environment.user {
            let id = |arg| {
                numeric_id(
                    &environment.wrap_unchecked(CommandSpec::new("id").args([arg]))?,
                    &environment.project,
                )
            };
            if format!("{}:{}", id("-u")?, id("-g")?) != *user {
                return Err("container does not execute with the host UID:GID; configure its user namespace".into());
            }
        }
        Ok(environment)
    }

    /// The most specific mount determines the view. A volume or read-only
    /// mount must not shadow a writable, host-identical bind mount.
    fn identical_mount(&self, mount: &Mount) -> bool {
        mount.kind == "bind"
            && mount.writable
            && mount
                .source
                .canonicalize()
                .is_ok_and(|source| source == mount.destination)
    }

    /// Verify the actual filesystem identity as well as inspect's mount paths.
    /// For an uncreated output, verify its nearest existing host ancestor.
    pub(crate) fn validate_path(&self, path: &Path) -> Result<(), String> {
        let path = self.project.join(path);
        let invalid = || {
            format!(
                "container requires a writable 1:1 bind mount for {}; create the mount before starting the container",
                path.display()
            )
        };
        let mut existing = path.as_path();
        let resolved = loop {
            match existing.canonicalize() {
                Ok(resolved) => break resolved,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    existing = existing.parent().ok_or_else(invalid)?;
                }
                Err(err) => return Err(format!("cannot resolve {}: {err}", path.display())),
            }
        };
        let suffix = path.strip_prefix(existing).map_err(|_| invalid())?;
        if suffix
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(invalid());
        }
        let normalized = resolved.join(suffix);
        let mount = self
            .mounts
            .iter()
            .filter(|m| normalized.starts_with(&m.destination))
            .max_by_key(|m| m.destination.components().count())
            .ok_or_else(invalid)?;
        if !self.identical_mount(mount) || !resolved.starts_with(&mount.destination) {
            return Err(invalid());
        }
        // Avoid host-side inspection or deletion of files hidden by a
        // different nested mount. Users can mount sibling directories.
        if self
            .mounts
            .iter()
            .any(|m| m.destination.starts_with(&normalized) && !self.identical_mount(m))
        {
            return Err(format!(
                "non-identical or read-only nested mount under {}",
                path.display()
            ));
        }
        self.verify_stat(existing)?;
        Ok(())
    }

    pub(crate) fn validate_removal(&self, path: &Path) -> Result<(), String> {
        self.validate_path(path)?;
        if self.mounts.iter().any(|m| m.destination.starts_with(path)) {
            return Err(format!(
                "cannot remove a container mount or its parent: {}; mount the parent of the build directory instead",
                path.display()
            ));
        }
        Ok(())
    }

    #[cfg(unix)]
    fn verify_stat(&self, path: &Path) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path)
            .map_err(|err| format!("cannot inspect {}: {err}", path.display()))?;
        let path_arg = path.to_str().ok_or("container path is not UTF-8")?;
        let command = self.wrap_unchecked(CommandSpec::new("stat").args([
            "-L",
            "-c",
            "%d:%i:%u:%g:%a",
            "--",
            path_arg,
        ]))?;
        let actual = query(&command, &self.project)?;
        let expected = format!("{}:{}", meta.dev(), meta.ino());
        let ownership = format!("{}:{}:{:o}", meta.uid(), meta.gid(), meta.mode() & 0o7777);
        let fields: Vec<_> = actual.trim().split(':').collect();
        if fields.len() != 5 || format!("{}:{}", fields[0], fields[1]) != expected {
            return Err(format!(
                "{} is not the same local filesystem object inside the container",
                path.display()
            ));
        }
        if self.user.is_some() && format!("{}:{}:{}", fields[2], fields[3], fields[4]) != ownership
        {
            return Err(format!(
                "ownership or mode differs inside the container for {}; configure host UID/GID mapping (e.g. Podman --userns=keep-id)",
                path.display()
            ));
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn verify_stat(&self, _path: &Path) -> Result<(), String> {
        Err("container execution currently requires a local Linux host".into())
    }

    fn wrap_unchecked(&self, mut command: CommandSpec) -> Result<CommandSpec, String> {
        if command.program.is_empty() {
            return Ok(command);
        }
        let cwd = command
            .cwd
            .as_ref()
            .map_or_else(|| self.project.clone(), |cwd| self.project.join(cwd));
        let cwd = cwd
            .to_str()
            .ok_or("container working directory is not UTF-8")?;
        let mut args = vec![
            "exec".into(),
            "--interactive".into(),
            "--workdir".into(),
            cwd.into(),
        ];
        if let Some(user) = &self.user {
            args.extend(["--user".into(), user.clone()]);
        }
        // Only per-command variables go into the container, not the host
        // environment and not the container client's own environment.
        for (key, value) in std::mem::take(&mut command.env) {
            if key.is_empty() || key.contains('=') || key.contains('\0') || value.contains('\0') {
                return Err("invalid container command environment variable".into());
            }
            args.extend(["--env".into(), format!("{key}={value}")]);
        }
        args.extend(["--".into(), self.id.clone()]);
        args.push(std::mem::replace(
            &mut command.program,
            self.engine.program().into(),
        ));
        args.append(&mut command.args);
        command.args = args;
        // Keep host cwd and conditional metadata for runner checks/diagnostics.
        Ok(command)
    }

    pub(super) fn wrap_command(&self, command: CommandSpec) -> Result<CommandSpec, String> {
        if let Some(cwd) = &command.cwd {
            self.validate_path(cwd)?;
        }
        self.wrap_unchecked(command)
    }
}

impl std::fmt::Display for ContainerEnvironment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.engine.program(), self.name)?;
        if let Some(user) = &self.user {
            write!(f, " [1:1, {user}]")?;
        }
        Ok(())
    }
}

pub(super) fn native_program_index(command: &CommandSpec) -> Option<usize> {
    let args = &command.args;
    if matches!(Path::new(&command.program).file_name().and_then(|name| name.to_str()), Some("docker" | "podman"))
        && args.first().is_some_and(|arg| arg == "exec")
        && args.get(1).is_some_and(|arg| arg == "--interactive")
        && args.get(2).is_some_and(|arg| arg == "--workdir")
    {
        // Separator, pinned container ID, then native executable.
        return args.iter().position(|arg| arg == "--").map(|index| index + 2);
    }
    None
}
