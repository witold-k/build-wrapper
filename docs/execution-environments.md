# Execution environments

[Back to README](../README.md) · [Architecture](architecture.md)

## Pixi execution environment

Pixi is an environment provider, not a build system. A project with both
`meson.build` and `pixi.toml`, for example, still uses the Meson profile,
but every configured build pipeline stage runs under Pixi. The optional VC update runs on the host first. You can run `build-wrapper`
directly from the project directory without first activating Pixi.

The optional `--pixi-manifest FILE` selects a manifest explicitly, including one outside the project tree, and makes recursive projects use that manifest. It conflicts with `--environment native`.

The CLI looks in the project directory and its ancestors for the nearest
`pixi.toml` or `pyproject.toml` containing a Pixi configuration under
`tool.pixi`. A regular Python manifest alone does not enable Pixi.
Nested projects inherit the nearest workspace but retain their own working
directories and target paths. The original build-system precedence and setup
markers are unchanged.

```sh
build-wrapper                          # auto-detect build system and Pixi
build-wrapper --system meson
build-wrapper --pixi-env dev           # named Pixi environment
build-wrapper --pixi-manifest /data/pixi/development/pixi.toml # shared Pixi workspace
build-wrapper --environment pixi       # require a detected Pixi manifest
build-wrapper --environment native     # do not invoke Pixi
build-wrapper -r                       # resolve environment per project
```

By default the wrapper uses `$HOME/.pixi/bin/pixi` (the standard user
installation), even when that directory is not on PATH. Set `PIXI_BIN`
explicitly to override it, for example:

```sh
PIXI_BIN=/opt/pixi/bin/pixi build-wrapper
PIXI_BIN=pixi build-wrapper              # explicitly search PATH
```

An invalid override is not silently replaced by the default. The wrapper uses
`pixi run --manifest-path <manifest> --executable -- <program> <args...>`
(tested with Pixi 0.87.0; requires support for `--executable`). Executable
mode avoids accidentally invoking a same-named Pixi task and preserves literal
command arguments. Pixi manages activation, dependency installation and
lockfile updates; no separate shell activation is needed. A missing Pixi
executable or failed Pixi invocation fails the stage instead of falling back
to the native environment. The `--environment native` option explicitly
opts out of wrapping and uses the caller's current environment.

When a workspace has been moved, Pixi's saved installation prefixes are no
longer valid. Before any Pixi-wrapped metadata probe (including Conan's
`ProfileCheck` and Cargo metadata), the CLI checks
`.pixi/envs/*/conda-meta/pixi_env_prefix` for positively identified relocated
local environments. Only the moved generated directories are removed; the
next normal `pixi run` recreates them from the manifest and lockfile. Healthy
environments, symlinks/detached paths, the manifest, lockfile and source files
are not removed. Pixi checks all installed declared environments, so all
verified stale local prefixes are repaired, not just the selected name.
An affected build's validation receipt is invalidated. No extra Pixi command
is run for an unchanged workspace, and other Pixi or build failures are not
retried automatically. Use `--environment native` to skip this recovery.
Do not move a workspace or install its Pixi environments concurrently with
this recovery.

This applies to custom command profiles, configure-only mode, and recursive
builds as well. The Rust API exposes `ExecutionEnvironment::resolve` and
`ExecutionEnvironment::wrap` for callers that want the same wrapping behavior.
Library callers can explicitly call
`ExecutionEnvironment::recover_relocated_prefixes` before their first probe;
existing direct use of `BltRunner` stays unchanged.

Moved Meson configurations are repaired independently of Pixi. Before
normal builds or Meson configuration, the CLI checks the selected local
output tree's `meson-info/meson-info.json` and `meson-private/coredata.dat`.
For Conan it also checks the conventional nested `meson/` hierarchy (up to four levels deep),
including `build/install-release/meson` when installing a release. If both
recorded source and build paths identify the same project layout at another
root, the stale generated directory is removed and recreated by the normal
build. This prevents a Conan recipe's `meson setup --reconfigure` from
loading an old absolute native-file path. The affected validation receipt is
invalidated. A stale parent build directory is regenerated together with
its nested outputs. Healthy independent configurations, other output
profiles, source and Git-tracked directories, and symlinked/external targets
are not automatically removed. A verified project nested inside a shared
`.cargo/target` directory can recover its own relocated build without granting
cleanup access to the Cargo directory, its caches, or sibling projects.
Ordinary explicit clean retains its existing protected-path checks.
Test-only runs and native Meson builds with
`--no-setup` do not perform this cleanup. No general retry or cleanup of unrelated build
failures is attempted.

## Docker and Podman execution environments

Choose either an **existing local image** or an **existing running
container**. The wrapper uses the installed engine's native CLI, not an
engine SDK:

```sh
build-wrapper --environment podman --image localhost/crosstool-ng-buildsystem:1
build-wrapper --environment docker --image my-build-image:latest
build-wrapper --environment podman --image my-build-image:latest --map-source -i,v /tmp:/tmp
```

With `--image IMAGE`, the wrapper creates and starts a temporary container
from that image (`--pull=never`), automatically bind-mounts the canonical
project directory at the same absolute path, and executes as the host's
numeric UID and primary GID. Podman uses `--userns=keep-id`; Docker requires
a local rootful engine with compatible UID/GID mapping. This mode implies
`--map-source` (it can also be supplied explicitly). One container is used
for all commands in a project pipeline, including metadata and dependency
preparation. Recursive builds create one temporary container per project.
The container is removed at scope exit, including ordinary startup,
validation and build failures, along with its anonymous volumes. Named
volumes and bind-mounted files are not removed. The image is never removed.
If the engine cannot remove a temporary container, a warning names the
container and the engine error (stderr in live mode, top-level `debug` in
JSON mode, even without `--debug`). The original build/configuration result
and exit code are preserved.
A forced process termination (including Ctrl-C that terminates the wrapper)
can bypass normal cleanup; list leftover containers with
`podman ps -a --filter label=io.github.witold-k.build-wrapper=temporary`
(or `docker ps -a`) and remove a selected leftover with the engine CLI.

Pass additional container creation options as **individual arguments**;
the prefix is removed and an optional value is forwarded literally:

```sh
build-wrapper --environment podman --image my-build-image:latest \
  -i,v "/tmp:/tmp" --i,env "FOO=a value" --i,network=none
```

This passes `-v=/tmp:/tmp`, `--env=FOO=a value` and
`--network=none` to the engine. Use `-i,FLAG` for one short option and
`--i,FLAG` for a long option, with a following non-option value or an
inline `=VALUE` (required if the value starts with a dash). Repeat as
needed. The standalone `-i` still means `--isolated`, not a container
option. Creation options cannot override the managed image, lifecycle,
entrypoint, working directory or user namespace. Additional bind mounts
must satisfy the same host-path validation if they cover build outputs.

Alternatively, reuse a running container without managing its lifecycle:

```sh
build-wrapper --environment docker --container builder
build-wrapper --environment podman --container builder --map-source
build-wrapper --environment podman --container builder --map-source --install
```

The build system is still detected on the host. Configuration, metadata
probes, build, lint, test, install and native clean commands execute inside
the selected container, using the same build-system profiles. Custom commands
and recursive builds use the same adapter. Git/other VC updates and terminal
clipboard operations remain on the host. The engine is selected explicitly;
`--environment auto` still selects only Native or Pixi. Pixi-specific options
cannot be combined with a container environment.

The wrapper inspects the container and pins its ID for the invocation.
With `--container NAME`, it never starts, stops or removes that container.
With `--image IMAGE`, it owns only the temporary container it creates.
It does not build, pull or remove images, install toolchains, or manage
persistent volumes. It does not fall back to host execution when a
container command fails.

### Same absolute paths and host ownership

Host-side detection and artifact inspection require a shared filesystem.
For both engines the project and selected build directories must be writable
bind mounts at the **same canonical absolute paths** inside and outside the
container (a bind-mounted parent directory is sufficient). For example,
`/home/me/projs/myproject` must also be accessible inside the container at
`/home/me/projs/myproject`. Alternate container-only paths such as
`/workspace` are not supported here. The wrapper verifies the mount and
filesystem identity, including the nearest existing ancestor of a new output
directory. External targets and isolated output directories need their own
matching mounts if not covered by the project mount. For instance, for
an isolated build, create the host output parent and pass it through:

```sh
mkdir -p "$HOME/.products"
build-wrapper --isolated --environment podman --image my-build-image:latest \
  -i,v "$HOME/.products:$HOME/.products"
```

With `--map-source`, commands additionally run as the host's numeric UID and
primary GID. The wrapper verifies these IDs and the ownership and Unix mode
of the checked directories (or their existing ancestors); this is not a
recursive permissions audit. It does not change file ownership, create user
accounts manually, forward supplementary groups or change an existing user namespace.
ACLs, SELinux labels and other access controls remain the container
administrator's responsibility. Without the switch in existing-container mode, the container's
configured default user is used. Image mode always applies this verification.

The convention follows [devcontainer](https://github.com/witold-k/devcontainer):
same absolute workspace path and host identity. An already running container
cannot acquire new bind mounts or a different user namespace via `exec`;
prepare those when creating it. The image mode automates this; for manual
existing-container setup on a local Linux host, with a suitable build
image and a project directory as the current directory:

```sh
workspace="$(pwd -P)"
# Docker (a rootful engine without user-namespace remapping):
docker run -d --name builder --user "$(id -u):$(id -g)" \
  --mount "type=bind,src=$workspace,dst=$workspace" \
  --workdir "$workspace" --entrypoint sleep my-build-image infinity

# Or rootless Podman (choose an available container name):
podman run -d --name builder --userns=keep-id --user "$(id -u):$(id -g)" \
  --mount "type=bind,src=$workspace,dst=$workspace" \
  --workdir "$workspace" --entrypoint sleep my-build-image infinity
```

These are examples of **external container setup** for existing-container
mode. In image mode, the wrapper uses a temporary container with a
`sleep infinity` entrypoint; the image must provide `sleep`, native build
tools, `stat` (with `-L -c`) and `id`. Image entrypoint initialization is
not executed. Configure a writable container HOME as needed (for instance
`--i,env HOME=/tmp`). The wrapper does not mount the host HOME or forward its
environment wholesale. Only explicit per-command environment overrides are
passed to `exec`. The engine's own CLI settings still come from the host.
Local Linux engines are supported; remote engines and non-Linux hosts are
not supported by this adapter.

### Outputs, installation and validation

- The container's own build tools and caches manage incremental builds.
  The wrapper's validation receipt is bypassed in container mode because
  container toolchains and mutable dependency state are not fingerprinted.
  Before mutating a known output, any previous receipt is invalidated.
- Use separate build directories for incompatible toolchains/environments.
  Automatic Meson relocation recovery is disabled in container mode.
- `--install` runs in the container. Artifacts appear on the host only where
  the installation destination is shared (including existing staged installs).
- `--clean` checks the mapped output before removing it and refuses to remove
  a mount root or a directory containing a mount. Mount its parent instead.
  Explicit `--mrproper` retains its existing destructive host source cleanup
  semantics; the wrapper removes only a temporary container it started.
- Container isolation and reproducibility remain properties of the container
  configuration, toolchain and underlying build system.
