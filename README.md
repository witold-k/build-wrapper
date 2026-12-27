# build-wrapper

A deterministic **configure → build → lint → test** framework for Rust projects and other build systems, extracted from [aiagents](https://github.com/witold-k/aiagents).

`build-wrapper` provides both a **command-line executable** and a **Rust library**. It runs build tools, captures diagnostics and returns structured results. It does **not** depend on an LLM or attempt to repair source code.

## Features

- Detects **BitBake, Cargo, Conan 2, CMake, Meson, Maven, Just, Make and Lean 4 (Lake)** projects.
- Runs optional setup/configuration, required build, optional lint and optional tests.
- Supports release validation followed by installation for Cargo, CMake, Meson and Conan.
- Automatically runs commands inside a Pixi workspace when detected, independently of the build system.
- Stops at the first failed stage; records skipped and unexecuted stages.
- Optionally updates Git, Subversion, Mercurial, Bazaar or Pijul working copies before building.
- Copies the active tmux, Zellij, rmux or psmux pane and scrollback to the desktop clipboard with `--cb`.
- Supports **automatic**, **forced** and **disabled** configuration.
- Supports **manual configure-only execution**, forwarding arguments to the underlying build system.
- Exposes the same command profiles and execution results through the CLI and Rust API.
- Streams child stdin/stdout/stderr directly in the normal CLI; captures output for JSON and the library API.
- Allows custom commands through JSON, including per-command environment variables.
- Executes commands directly, without an implicit shell.

## Installation

Build from the repository:

```sh
cargo build --release
./target/release/build-wrapper --help
```

Alternatively, use the included `Justfile` (see [Development](#development)).

## Quick start

Run the detected build system in the current directory:

```sh
build-wrapper --project .
```

Choose a build system explicitly:

```sh
build-wrapper --project /path/to/project --system cmake
build-wrapper --project /path/to/project --system meson
build-wrapper --project /path/to/project --system cargo
build-wrapper --project /path/to/lean-project --system lean
```

In normal CLI mode, child processes inherit stdin, stdout and stderr directly.
Output is visible as the tool emits it, without buffering, reformatting or
replaying by the wrapper. Wrapper progress and status messages go to stderr,
so stdout contains only the tools' stdout. This also applies to configure-only
and recursive execution. Tools may still implement their own buffering.

Request structured output (captured stdout/stderr, no live tool output):

```sh
build-wrapper --project . --json
```

The default pipeline is:

```text
PREPARE (optional) → SETUP (optional) → BUILD (required) → LINT (optional) → TEST (optional)
```

A failure stops subsequent stages. Missing optional commands are reported as `skipped`; stages not reached because of a failure are `not_run`.

## Release build and installation

```sh
build-wrapper --install
```

This runs the full pipeline in release mode and adds an `install` stage
only after successful setup, build, lint and tests (where supported).
Cargo uses `cargo build --release`, `cargo clippy --release`,
`cargo test --release`, then `cargo install --path . --target-dir <target>`
(the install command defaults to release). CMake configures Release and
uses `cmake --install`; Meson configures `--buildtype=release` and uses
`meson install --no-rebuild`. CMake and Meson reconfigure the selected build
directory in release mode, including existing configurations. Use a separate
`--target` if you want to keep an existing debug configuration.

Conan forces the host setting `build_type=Release` for dependency resolution,
build and `conan export-pkg`. It publishes the validated package to the local
Conan cache (not a remote), using the same output folder and recipe options.
By default it uses `build/install-release` to avoid reusing a debug build.
An explicit `--target` must point to a release-compatible build directory.
Pass only configure arguments supported by all three Conan commands.
For example, run `anyb --install` in a library project before building
another project that requires that library.

Install commands use the same execution environment as the validation stages
and the native installation destination (or local Conan cache). Installation is not attempted after
a failure, and an installation failure is reported as a failed stage.
`--install` is supported for Cargo, CMake, Meson and Conan Python recipes; it cannot be
combined with `--configure`, `--recursive`, `--commands` or `--no-setup`.
It can be combined with `--update` and `--cb`.

## Copy multiplexer scrollback to the clipboard

Run `build-wrapper --cb` inside a supported terminal multiplexer to copy
the current pane **including full scrollback** to the desktop clipboard,
like `cptx -b` in [console-tools](https://github.com/witold-k/console-tools).

```sh
build-wrapper --cb
build-wrapper --cb --mux-system rmux
```

Used alone, this copies without building. Combined with other options (including
`--update`, `--recursive`, `--configure` or `--json`), it copies the pane
after execution, including on failure. Clipboard errors go to stderr and
preserve an existing nonzero exit code; otherwise they return exit code 2.
JSON stdout remains unchanged.

| Multiplexer | Detection | Capture command |
| --- | --- | --- |
| tmux | `TMUX` | `tmux capture-pane -p -S -` |
| Zellij | `ZELLIJ` / `ZELLIJ_SESSION_NAME` | `zellij action dump-screen --full` |
| rmux | `RMUX_SESSION`, `RMUX_PANE` or recognizable `TMUX` socket | `rmux capture-pane -p -S -` |
| psmux | `PSMUX_SESSION` (takes precedence over `TMUX`) | `psmux capture-pane -p -S -` |

If rmux only exports a tmux-compatible `TMUX` value that cannot be
distinguished from tmux, specify `--mux-system rmux`; no arbitrary running
multiplexer is guessed. In nested environments, explicit selection is
available. Capture uses the selected multiplexer’s native CLI, and
any missing executable, failed capture or non-UTF-8 pane text is an error.

For tmux-compatible multiplexers, a valid `TMUX_PANE` is passed as an explicit target to avoid capturing another client's focused pane.

Clipboard behavior follows console-tools: Wayland uses `wl-copy`; X11
tries `xclip` then `xsel`. With both displays available, a failed Wayland
backend can fall back to X11. With neither display variable, available
backends are probed in that order. On macOS, `pbcopy` is used; on Windows,
`powershell.exe` and `Set-Clipboard`. The complete text is sent once via
stdin; clipboard subprocess output is not captured because X11 clipboard
owners may fork and retain open descriptors.

## Version-control updates

Updates are opt-in. The wrapper detects the nearest working copy (including
Git worktrees/submodules with a `.git` file) independently of the build system.
Use `--update` before the normal pipeline, optionally specifying a remote:

```sh
build-wrapper --update
build-wrapper --update github
build-wrapper --project ./my-project --update origin --json
build-wrapper --update --vc-system git
```

| VC system | Marker | Default update | With explicit remote/location |
| --- | --- | --- | --- |
| Git | `.git` | `git pull --prune` | `git pull --prune REMOTE refs/heads/CURRENT_BRANCH` |
| Subversion | `.svn` | `svn update` | Not supported |
| Mercurial | `.hg` | `hg pull --update` | `hg pull --update REMOTE` |
| Bazaar | `.bzr` | `bzr pull` | `bzr pull LOCATION` |
| Pijul | `.pijul` | `pijul pull --all` | `pijul pull --all REMOTE` |

Git without an override uses the configured upstream. With an explicit
remote it requests the currently checked-out local branch by its full ref,
not the remote's default branch. Git updates prune stale remote-tracking refs.
When an explicit remote has configured fetch refspecs, the wrapper first
runs `git fetch --prune REMOTE` so stale refs outside the pulled branch
are also removed. Local branches are not deleted. Detached HEAD is rejected
when a remote is given. Git's normal merge/rebase configuration and each VC tool's normal
update behavior apply: the wrapper does not switch branches, force updates,
reset working copies or resolve conflicts on its own. SVN updates its
existing working-copy URL, so an explicit remote is rejected instead of
performing a switch. Remote names/locations are passed as single arguments.

The update runs in the selected project directory using the **host** VC
executable, before build-system detection or Pixi resolution, because the
updated files may change either configuration. The optional update stage
appears before setup in JSON results; without `--update` existing stage
positions are unchanged. If update fails, setup/build/lint/test are not run.
Normal CLI output remains live and the update is captured only in JSON mode.
For Git, the wrapper reports the checked-out branch and full HEAD commit after
the update attempt, including up-to-date checkouts and failed pulls when the
revision can be determined. These lines appear on stderr in live mode and in
the update stage's `stderr` field in JSON mode. Detached HEAD is identified
explicitly.

`--vc-system` is an optional detection override (`hg` and `bzr` are aliases
for `mercurial` and `bazaar`). At the same directory depth, detection prefers
Git, SVN, Mercurial, Bazaar, then Pijul. `--update` is not combined with
`--configure` or `--recursive`: it runs the single-project full pipeline.

## Build-system support

| System | Detection file | Configure/setup | Build | Lint | Test |
| --- | --- | --- | --- | --- | --- |
| BitBake | `conf/local.conf` and `conf/bblayers.conf` | Pre-initialized environment | `bitbake <recipe>` | — | Optional explicit task |
| Conan 2 | `conanfile.py` or `conanfile.txt` | `conan install` | `conan build` (Python recipe only) | — | Meson tests when a Meson build registers tests |
| Cargo | `Cargo.toml` | — | `cargo build` | `cargo clippy` | `cargo test` |
| CMake | `CMakeLists.txt` | `cmake -S … -B … -G Ninja` | `cmake --build` | — | `ctest` |
| Meson | `meson.build` | `meson setup` | `meson compile` | Optional `lint` target | `meson test --no-rebuild` |
| Lean 4 (Lake) | `lakefile.lean` or `lakefile.toml` | — | `lake build` | — | — |
| Maven | `pom.xml` | — | `mvn -DskipTests package` | — | `mvn test` |
| Just | `Justfile` | — | `just build` | — | — |
| Make | `Makefile` | — | `make` | — | — |

When multiple project files exist, detection prefers **BitBake → Cargo → Lake → Conan Python recipe → Meson → Conan text recipe → CMake → Maven → Just → Make**. A `conanfile.txt` alongside `meson.build` is treated as a Meson build with an additional Conan dependency-preparation stage. Use `--system` to override this order.

The default output directory is `build` for Conan, CMake, Meson and Make, and `target` for Just and Maven; Lean uses `.lake/build`. Cargo resolves its actual target directory using `cargo metadata --no-deps --format-version=1` and reads `target_directory` in Rust with serde_json. The query runs in the project directory and in the same execution environment as the build (including Pixi), honoring Cargo workspace roots, `CARGO_TARGET_DIR` and Cargo configuration. If metadata fails or is invalid the CLI reports the error instead of guessing a path. Explicit `--target DIR` and selected isolated directories take precedence and bypass the probe. Relative target overrides are resolved under the project directory. BitBake uses its initialized build directory instead.

## Meson lint and tests

For Meson builds, the Test stage uses the configured
`meson-info/intro-tests.json` inventory after compilation. A nonempty test
inventory runs `meson test`; an empty or absent inventory skips the stage.
An invalid inventory causes a failure rather than a misleading skip.
The Conan+Meson profile uses the same rule for its nested `meson` build directory.


After the build, the wrapper reads Meson's configured target introspection
(`meson-info/intro-targets.json`). If a target named `lint` exists it runs
`meson compile -C <build-dir> lint` in the lint stage; otherwise lint is
skipped. A missing or unreadable introspection file is an error, not a
silent skip. Define lint as a non-default `run_target('lint', ...)` without
dependencies on always-stale build targets. A failing lint stops the pipeline.
Tests run with `--no-rebuild --print-errorlogs`; the normal build must produce
the test prerequisites. Custom command profiles can override these defaults.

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

This applies to custom command profiles, configure-only mode, and recursive
builds as well. The Rust API exposes `ExecutionEnvironment::resolve` and
`ExecutionEnvironment::wrap` for callers that want the same behavior; existing
direct use of `BltRunner` stays unchanged.

## Conan 2 projects

For a Python recipe implementing a build method, the default stages are
`conan install . --output-folder <target> --build=missing` followed by
`conan build . --output-folder <target> --build=missing`. Conan itself may
resolve dependencies again during build. The caller must install Conan 2 and
provide any explicitly selected custom profiles. For the full built-in
pipeline, the wrapper checks for a default profile and detects it only
if missing (see below). Configure-only mode remains a direct invocation.

```sh
build-wrapper --system conan --target build
build-wrapper --system conan --configure-arg -pr:h --configure-arg cross \
  --configure-arg -pr:b --configure-arg default
build-wrapper --system conan --configure -- -s build_type=Debug
```

During a normal build, pass only arguments supported by both Conan install and
build, such as profiles, settings, options, or lockfile references; the wrapper
passes them to both commands to keep dependency resolution consistent. Setup
runs in auto mode each time (no universal configuration marker exists).
`--no-setup` skips the separate installation stage, but Conan's build command
can still install dependencies. No generic lint command is assumed. When a
Python Conan recipe also has `meson.build`, the separate Test stage runs
`meson test -C <target>/meson --no-rebuild --print-errorlogs` only if
`<target>/meson/meson-info/intro-tests.json` contains registered tests. Other
Conan recipes do not acquire a test command.

A text-only recipe specifies dependencies rather than how to compile the
project. Use `--configure` to install dependencies, or `--commands` to specify
an explicit installation and native build workflow. A normal built-in build
of a text-only recipe is rejected rather than reporting compilation success.
Conan recipe layouts may choose locations below or outside the output folder;
the wrapper does not promise complete build/cache isolation or change
`CONAN_HOME`. Existing lockfiles are left to Conan.

### Automatic profile initialization and local recipes

For full built-in Conan builds and Meson projects with text-only Conan
dependencies, the wrapper runs `conan profile list --format=json` and
`conan profile detect` only if the default profile is absent. Existing
profiles are preserved; `--force` is never used. Profile checks, detection
and all recipe exports run inside the same selected Pixi/native environment
as the build and respect Conan's effective cache and configuration.

A project may declare local recipe directories in its root
`build-wrapper.toml`:

```toml
[conan]
local_recipes = ["conan-recipes/xilinx"]
```

Directories must be inside the project and contain a `conanfile.py`.
The wrapper runs `conan export` for each entry, in declaration order,
on every full build so changed recipe revisions are registered. No specific
vendor or recipe name is built into the wrapper. A failed profile check,
profile detection or recipe export stops all subsequent stages; JSON reports
include `profile_check`, `profile_detect` (skipped if present) and one
`recipe_export` per declared recipe.

### Meson with text-only Conan dependencies

When `meson.build` and `conanfile.txt` coexist (without a
`conanfile.py`), the wrapper selects **Meson** and adds a mandatory
**Prepare** stage:

```text
conan install . --output-folder build --build=missing
meson setup build --native-file build/conan_meson_native.ini
meson compile -C build
meson test -C build --no-rebuild --print-errorlogs
```

The `MesonToolchain` Conan generator must be declared in `conanfile.txt`.
Conan preparation runs even if the existing Meson setup marker allows the
setup stage to be skipped, ensuring dependency generators are refreshed.
A failed Conan install stops the build, and the report records the failure
as `prepare`. Declare required local recipes as described above;
remote dependencies and any vendor archives must still be available. For executables
delivered by Conan's `VirtualBuildEnv`, ensure Conan's generated environment
is activated by the caller/Pixi activation scripts; this wrapper does not
source arbitrary shell scripts. Use `--target target` to reuse an existing
Meson output directory instead of the default `build`.

`--configure` for the combined profile is rejected because a single
configure-only command cannot represent both dependency installation and
Meson setup. To install dependencies only, use
`--system conan --configure`. A standalone `conanfile.txt` remains
a Conan-only dependency project and cannot falsely report a build success.

## BitBake / Yocto projects

First initialize the Yocto environment using the project's setup instructions,
then run the wrapper in that initialized build directory:

```sh
source /path/to/poky/oe-init-build-env /path/to/build
build-wrapper --system bitbake --recipe core-image-minimal
build-wrapper --recipe my-recipe --test-task check --json
build-wrapper --recipe recipe-one --recipe recipe-two
```

The wrapper recognizes a directory containing both `conf/local.conf` and
`conf/bblayers.conf`. It inherits the caller's environment; it does not source
shell scripts or create Yocto configuration. `--project` may select another
already-initialized build directory provided the caller's environment matches
that directory. At least one recipe/image is mandatory. An optional
`--test-task` invokes `bitbake -c TASK RECIPE...` after a successful build;
choose a task that the recipes actually provide (e.g. inspect
`bitbake -c listtasks RECIPE`). Setup and lint are skipped, and tests are
skipped unless explicitly requested. BitBake owns task caching and output
locations; `--target`, `--isolated` and configure-only mode are not supported
by this profile. Use `--commands` for custom BitBake options and workflows.

Recursive discovery skips initialized BitBake build trees and source trees
containing `oe-init-build-env`; it cannot infer a recipe/image.

## Lean 4 projects

Lean 4 projects use [Lake](https://github.com/leanprover/lean4/tree/master/src/lake) as their build system. Both `lakefile.lean` and `lakefile.toml` are detected automatically. Select `--system lean` or `--system lake` explicitly when needed:

```sh
build-wrapper --project /path/to/lean-project
build-wrapper --project /path/to/lean-project --system lean
```

The default profile runs `lake build`. No generic test or lint command is assumed because Lake projects can define different test and lint drivers. Supply those commands through a custom JSON profile if your project defines them. The Lean toolchain and `lake` executable must be installed separately. The `--target` option does not relocate Lake's output directory.

## Configuration

### Automatic configuration

The CLI defaults to `--setup auto`:

- **CMake:** configure when `<build-dir>/CMakeCache.txt` does not exist.
- **Meson:** configure when `<build-dir>/meson-private/coredata.dat` does not exist.
- **Conan:** install dependencies on each run unless setup is disabled.
- **Other systems:** no built-in setup command is defined.

```sh
build-wrapper --system cmake --setup auto
build-wrapper --system meson --setup auto
```

For an already configured build directory, the setup stage is skipped. Ordinary build-system regeneration is handled by CMake or Meson when their build commands run.

### Force or skip configuration

```sh
# Run the setup command even if the build directory is configured
build-wrapper --system cmake --setup always

# Never run the setup command
build-wrapper --system meson --setup never

# Equivalent to --setup never
build-wrapper --system cmake --no-setup
```

### Configure arguments during a normal build

Use repeated `--configure-arg` options to append arguments to the CMake or Meson setup command:

```sh
build-wrapper --system cmake --setup always \
  --configure-arg '-DCMAKE_BUILD_TYPE=Debug' \
  --configure-arg '-DBUILD_TESTING=ON'

build-wrapper --system meson --setup always \
  --configure-arg '--buildtype=debug'
```

Use `--setup always` when changing options in an existing build directory: `auto` skips setup when the configuration marker is present.

### Manual configuration only

Use `--configure -- ARG...` to execute configuration without building, linting or testing the project. Additional arguments are forwarded unchanged to the underlying setup command.

```sh
# CMake
build-wrapper --project . --system cmake --configure -- \
  -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=ON

# Meson
build-wrapper --project . --system meson --configure -- \
  --buildtype=debug -Db_lto=true

# Configure a nondefault build directory
build-wrapper --project . --system cmake --target build-debug \
  --configure -- -DCMAKE_BUILD_TYPE=Debug
```

For Meson projects with `conanfile.txt`, configuration-only mode also runs
the normal automatic Conan bootstrap and preparation stages before Meson
setup: check the default profile, detect it only if absent, export declared
local recipes, then run `conan install`. Pixi wrapping and the generated
Meson native file are identical to the full pipeline. A missing dependency
may itself need to be built by Conan; the Meson project is not compiled.

```sh
anyb --configure -- -Dboard=te0821_te0701
anyb
```

Meson options are passed only to Meson setup, not to the Conan preparation
command. When the Meson build directory is already configured, explicit
`--configure` adds `--reconfigure` unless `--reconfigure` or `--wipe`
was supplied. It does not clean the build directory or the Conan cache.
With `--json`, this multi-stage configuration reports the normal
`stages` array ending at Setup; on failure subsequent configuration stages
are marked NotRun. Existing single-command configuration retains its
original output format.

The `--` separates wrapper options from the underlying build-system arguments. `--configure` also works with a custom JSON setup command, but additional `--configure-arg` or passthrough arguments cannot be combined with `--commands`.

> **Note:** The wrapper appends arguments to the built-in setup command; it does not replace that command. For fully custom configure invocations, use a JSON command profile.

## CLI reference

```text
build-wrapper [--project DIR] [--system SYSTEM] [--target DIR]
              [--commands FILE.json] [--setup auto|always|never]
              [--environment auto|native|pixi] [--pixi-env NAME] [--pixi-manifest FILE]
              [--update [REMOTE]] [--vc-system SYSTEM]
              [--cb [--mux-system SYSTEM]]
              [--configure-arg ARG] [--configure -- ARGS...]
              [--no-setup] [--recipe RECIPE] [--test-task TASK] [--json]
```

| Option | Description |
| --- | --- |
| `--project DIR` | Project root; defaults to `.` |
| `--system SYSTEM` | Select `bitbake`, `cargo`, `conan`, `cmake`, `meson`, `maven`, `just`, `make`, `lake` or `lean` |
| `--update [REMOTE]` | Update the repository before build/lint/test, optionally overriding the remote |
| `--cb` | Copy pane and scrollback after execution, or copy only when used alone |
| `--mux-system SYSTEM` | Override multiplexer detection for `--cb` (tmux, zellij, rmux, psmux) |
| `--vc-system SYSTEM` | Override VC detection for `--update` |
| `--environment MODE` | Select `auto` (default), `native`, or require `pixi` |
| `--pixi-env NAME` | Select a named Pixi environment (requires a Pixi manifest) |
| `--pixi-manifest FILE` | Use a specific Pixi manifest, including one outside the project tree |
| `--target DIR` | Override the build/output directory |
| `--recipe RECIPE` | BitBake recipe or image (repeatable) |
| `--test-task TASK` | Optional BitBake test task |
| `--setup MODE` | `auto` (CLI default), `always` or `never` |
| `--no-setup` | Alias for `--setup never` |
| `--configure-arg ARG` | Append one setup argument; repeat as needed |
| `--configure` | Run setup only; use `-- ARGS...` for passthrough |
| `--commands FILE.json` | Replace the detected command profile with JSON |
| `--json` | Emit machine-readable results |
| `--help`, `-h` | Display usage |

Exit codes: **0** success, **1** a pipeline stage returned failure, **2** a wrapper configuration or launch error.

## Custom command profiles

Use `--commands FILE.json` to replace the built-in profile:

```json
{
  "setup": {
    "program": "cmake",
    "args": ["-S", ".", "-B", "build"],
    "env": {}
  },
  "build": {
    "program": "cmake",
    "args": ["--build", "build"],
    "env": {}
  },
  "lint": null,
  "test": {
    "program": "ctest",
    "args": ["--test-dir", "build", "--output-on-failure"],
    "env": {}
  }
}
```

```sh
build-wrapper --project . --commands commands.json --json
build-wrapper --project . --commands commands.json --configure
```

`build` is required for a normal BLT run; `setup`, `lint` and `test` are optional. With a custom profile, automatic setup has no configuration marker and therefore executes the configured setup command when present. `--system` and `--target` do not affect custom command profiles.

Commands are executed directly as `program` plus `args`. The process inherits the caller's environment; `env` overrides individual variables on the launched process. When Pixi is selected, Pixi then activates its workspace environment. The wrapper does not invoke an implicit shell.

## Rust library

Add the repository as a dependency (SSH credentials may be required if it is private):

```toml
[dependencies]
build-wrapper = { git = "ssh://git@github.com/witold-k/build-wrapper.git", branch = "experiment/extract-blt-framework" }
```

Example using automatic configuration:

```rust
use build_wrapper::{BltRunner, BuildSystem, SetupMode};
use std::path::Path;

fn validate(project: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let system = BuildSystem::detect(project).ok_or("unsupported build system")?;
    let target = system.default_target_dir(project);
    let commands = system.commands(project, &target);

    let mut runner = BltRunner::new(project, commands);
    runner.setup_mode = SetupMode::Auto;
    runner.setup_marker = system.setup_marker(project, &target);

    let report = runner.run()?;
    if let Some(failure) = report.first_failure() {
        eprintln!(
            "{:?} failed (exit {:?}): {}",
            failure.stage, failure.exit_code, failure.stderr
        );
    }

    Ok(report.succeeded())
}
```

To pass configure options from the library:

```rust
let options = vec!["-DCMAKE_BUILD_TYPE=Release".to_owned()];
let commands = BuildSystem::Cmake.commands_with_config_args(
    project,
    &BuildSystem::Cmake.default_target_dir(project),
    &options,
);
```

BitBake requires a configured command profile and explicit targets:

```rust
use build_wrapper::{BuildConfig, BuildSystem};
let mut config = BuildConfig::new("/path/to/initialized/build", ".");
config.build_targets.push("core-image-minimal".into());
let commands = BuildSystem::Bitbake.commands_with_config(&config)?;
```

Use the same project directory for the runner. The legacy `commands()` method
returns no build command for BitBake because no default target is safe.
For Conan, `commands()` returns no build command if there is no Python recipe.

Important API details:

- `BuildSystem::resolve_default_target_dir(project, environment)` resolves the effective target directory, reporting Cargo metadata errors. The older infallible `default_target_dir(project)` resolves through native Cargo when possible and retains the conventional-path fallback for compatibility.
- `BltRunner::new` defaults to **`SetupMode::Always`**, preserving compatibility with existing library callers. Set `setup_mode` and `setup_marker` for auto configuration.
- `run()` returns a `RunReport` with per-stage status, command, output, exit code and duration.
- `run_live_with_observers()` inherits the caller's streams, reports stage starts and completions, and returns empty captured-output fields.
- `run_with_observer(...)` reports stages just before execution.
- `run_setup = false` remains available for callers that handle setup separately, including the existing `aiagents` integration.
- `process::execute` is available for direct command execution.
- `VcSystem::detect(project)` resolves the nearest VC marker. `update_command(project, remote)` resolves the native update command; `update(project, remote, live)` executes it and returns an Update stage result. Library callers can update before detecting their build system.

## Integration with aiagents

`build-wrapper` owns the deterministic BLT functionality. The LLM-driven diagnosis, repair and retry logic remains in `aiagents`.

| Previous aiagents component | build-wrapper API |
| --- | --- |
| `Buildsystem::from_dir` | `BuildSystem::detect` |
| `Buildsystem::build_cmd` | `BuildSystem::commands` |
| `BLTWorkflow::build` | `BltRunner::run` |
| `generic_work_step::run_cmd` | `process::execute` |
| `Buildresult` | `RunReport` / `StageResult` |

The existing `aiagents` adapter still uses a separate setup workflow and disables setup in its BLT runner. The CLI's automatic configuration policy does not silently change that integration.

## Development

The repository uses a `Justfile` to invoke Cargo directly. The default task
formats the Rust sources, builds, runs strict Clippy checks, and executes tests.

```sh
just           # same as just build
just build
just install   # release build and installation into Cargo's bin directory
```

The build and install tasks do not pull or change Git history.
Python 3 is used by the Justfile to resolve Cargo's target directory.

Additional tasks:

| Task | Purpose |
| --- | --- |
| `just cover-setup` | Install cargo-llvm-cov and LLVM tools |
| `just cover` | Generate HTML coverage |
| `just cover-lcov` | Generate LCOV coverage in the Cargo target directory |
| `just cover-text` | Print coverage results |
| `just clean` | Clean build-wrapper artifacts |
| `just clean-all` | Clean the Cargo target directory |

Run checks directly with Cargo:

```sh
cargo fmt --check
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

**Validation status:** Run the commands above before relying on the wrapper in production. End-to-end tests require the respective external toolchains.

### End-to-end build-system tests

Rust integration test files under `tests/`, one per build system, are modeled on
the standalone project scenarios in `aiagents/runtests`. They use version-controlled source projects under `tests/fixtures/`, copy them into Cargo's resolved target directory for execution, and run real build tools through `BltRunner` to verify
successful builds and diagnostics from deliberately broken source files.

| Test | External tools |
| --- | --- |
| C++ / CMake | `cmake`, `ninja`, `c++`, `ctest` |
| C++ / Meson | `meson`, `ninja`, `c++` |
| Java / Maven | `mvn`, `java`, `javac` |
| Lean 4 / Lake | `lake`, `lean` |
| BitBake (standalone) | `bitbake` |
| Conan 2 / CMake | `conan`, `cmake`, `c++` |
| Rust / Cargo | `cargo`, `rustc`, `cargo clippy` |

Run all integration tests or select one build system:

```sh
cargo test --tests -- --nocapture
cargo test --test cmake_e2e -- --nocapture
cargo test --test meson_e2e -- --nocapture
cargo test --test maven_e2e -- --nocapture
cargo test --test lake_e2e -- --nocapture
cargo test --test cargo_e2e -- --nocapture
cargo test --test conan_e2e -- --nocapture
cargo test --test new_profiles -- --nocapture
cargo test --test bitbake_e2e -- --nocapture
```

Shared fixture helpers are in `tests/common/mod.rs`. Source fixtures (including intentionally broken variants in `broken/` subdirectories) are committed under `tests/fixtures/{cargo,cmake,meson,maven,lake,conan,bitbake}/`; tests do not generate source code. Only working copies and build artifacts are placed under `<cargo target_directory>/build-wrapper-e2e/` for inspection. The directory is resolved through `cargo metadata --no-deps --format-version 1`, honoring workspace and configured external Cargo targets. Nothing is generated in the source checkout or the OS temporary directory. Remove the `build-wrapper-e2e/` subtree of your Cargo target directory to clean up.

When a required external tool is missing, its test prints a `SKIP` message and
returns successfully. For a strict environment where missing toolchains should
fail the test suite, set:

```sh
BUILD_WRAPPER_E2E_REQUIRED=1 cargo test --tests -- --nocapture
```

The Conan fixture has no external package dependencies and uses a separate
Conan home. The new profile tests exercise BitBake command execution using a
stand-in executable. The separate standalone BitBake fixture exercises real
recipe tasks when BitBake is on PATH; it requires a host permitting BitBake
server startup (Unix-domain sockets). It does not require Yocto layers or
cross-compilers. Full Yocto image builds are not part of the test suite.

Maven may need to download standard build plugins on its first run. The
end-to-end suite is not a substitute for the smaller, dependency-free tests in
`tests/blt_test.rs`.

## Security and limitations

- Running a build may execute arbitrary code from the target project. **This tool is not a sandbox.**
- JSON mode and the default library API capture output; normal CLI mode streams it directly.
- There is currently no command timeout or automatic retry.
- Automatic configuration checks for setup markers; it does not independently compare configuration options or file timestamps.
- The framework has no LLM dependency and does not modify project source files to fix failures.

## License

Apache-2.0. Copyright © 2026 Witold Kaminski.

## Recursive builds

```sh
build-wrapper -r
build-wrapper --recursive /path/to/projects
build-wrapper -r . --json
```

Recursive mode discovers buildable directories (including the root) before execution, using the normal detection precedence. Projects run sequentially in sorted path order with their own resolved default target directories. Directory symlinks and subdirectories named `.git`, `.lake`, `.pixi`, `target`, `build`, and `node_modules` are skipped. Failed projects do not prevent subsequent builds. Exit codes: 0 all successful, 1 any failed, 2 discovery/configuration error (including no projects). JSON mode emits a single aggregate object. Recursive mode supports setup and environment options and JSON, but not single-project overrides or configure-only mode.

## Isolated build directories

Use `build-wrapper -i` or `build-wrapper --isolated` to select an external build directory. For a source project at `$HOME/A/B/C/myproject`, the target is `$HOME/.products/A/B/C/myproject`.

An existing isolated directory is automatically selected on subsequent runs without the switch. An explicit `--target` overrides automatic selection; combining it or `--commands` with `--isolated` is an error. Cargo creates its target during build, while CMake and Meson create it during setup (including `--configure -i`). Sources outside HOME cannot explicitly request isolation. Recursive mode applies the same rules per project and skips .products directories. Cargo, CMake and Meson support isolation; other profiles reject explicit isolation because their outputs cannot reliably be redirected.
