# CLI usage and configuration

[Back to README](../README.md) · [Architecture](architecture.md)

## Run tests only

```sh
anyb --test
anyb --test --target build/install-release
anyb --test --system cmake --target build/build/Debug --json
```

`--test` runs the test stage on every invocation, bypassing validation receipts,
setup, build, lint and installation. The native tool may still compile tests.
Use an existing build for Meson (`--no-rebuild`) and CTest. Missing or empty
Meson inventories and CTest runs with no tests are errors in this mode.

The command is `cargo test`, `ctest`, `meson test`, `mvn test`, `make test`,
`just test` or `lake test`. BitBake needs `--recipe NAME --test-task TASK`.
Custom `--commands` profiles need only a `test` entry. Pixi and `--recursive`
are supported. Run updates and installation separately.

For Conan, the wrapper runs Meson or CTest directly. It looks for a configured
test tree in the output folder, its `meson`, `cmake` or `build` subdirectory,
or a standard CMake configuration under `build`. For multiple or custom layouts,
pass `--system meson` or `--system cmake` and the exact `--target DIR`.
This skips Conan dependency resolution, recipe execution and package consumer
testing (`conan test`).

## Configuration

### Automatic configuration

The CLI defaults to `--setup auto`:

- **CMake:** configure when `<build-dir>/CMakeCache.txt` does not exist.
- **Meson:** configure when `<build-dir>/meson-private/coredata.dat` does not exist.
- **Conan:** install dependencies on each run unless setup is disabled.
- **Autotools:** bootstrap if needed and configure on a validation cache miss.
- **Other systems:** no built-in setup command is defined.

```sh
build-wrapper --system cmake --setup auto
build-wrapper --system meson --setup auto
```

For an already configured CMake or Meson build directory, the setup stage is skipped. Ordinary build-system regeneration is handled by CMake or Meson when their build commands run.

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

Use repeated `--configure-arg` options to append arguments to the Autotools, CMake or Meson setup command, or to native Make commands:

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
              [--environment auto|native|pixi|docker|podman]
              [--pixi-env NAME] [--pixi-manifest FILE]
              [--container NAME | --image IMAGE] [--map-source]
              [-i,FLAG [VALUE]] [--i,FLAG [VALUE]]
              [--update [REMOTE] | --latest] [--vc-system SYSTEM]
              [--cb [--mux-system SYSTEM]] [--clean | --mrproper]
              [--configure-arg ARG] [--configure -- ARGS...]
              [--install | --test] [--force] [--no-cache] [-i | --isolated] [-r | --recursive [DIR]]
              [--no-setup] [--recipe RECIPE] [--test-task TASK] [--json | --lua | --xml]
build-wrapper --cb-only [--mux-system SYSTEM] [--json | --lua | --xml] [--debug]
```

| Option | Description |
| --- | --- |
| `--project DIR` | Project root; defaults to `.` |
| `--system SYSTEM` | Select `bitbake`, `cargo`, `conan`, `cmake`, `meson`, `maven`, `go` (or `golang`), `just`, `make`, `lake` or `lean` |
| `--update [REMOTE]` | Update the repository before build/lint/test, optionally overriding the remote |
| `--latest` | Fetch all Git remotes, switch to the branch with the newest tip commit, then build |
| `--cb` | Run the normal requested operation (even when used alone), then copy pane and scrollback |
| `--cb-only` | Copy pane and scrollback without running a project pipeline |
| `--mux-system SYSTEM` | Override multiplexer detection for `--cb` or `--cb-only` (tmux, zellij, rmux, psmux) |
| `--vc-system SYSTEM` | Override VC detection for `--update` |
| `--environment MODE` | Select `auto` (default), `native`, `pixi`, `docker` or `podman` |
| `--container NAME` | Select an existing running container by name or ID (Docker/Podman only) |
| `--image IMAGE` | Start a temporary container from a local image, automatically mapping source path and UID/GID |
| `-i,FLAG [VALUE]`, `--i,FLAG [VALUE]` | Pass short or long container creation options with `--image` |
| `--map-source` | Verify matching source/output paths, ownership and mode, and execute as host UID/GID (Docker/Podman only) |
| `--pixi-env NAME` | Select a named Pixi environment (requires a Pixi manifest) |
| `--pixi-manifest FILE` | Use a specific Pixi manifest, including one outside the project tree |
| `--target DIR` | Override the build/output directory (not supported for Go) |
| `-i`, `--isolated` | Select a mirrored external build directory (Autotools, Cargo, CMake, Meson) |
| `-r [DIR]`, `--recursive [DIR]` | Discover and build projects sequentially |
| `--install` | Validate and install on success (Autotools, Cargo, CMake, Meson, Conan, Make, Go) |
| `--test` | Run only the test command, even after a cached success |
| `--force` | Bypass the existing validation receipt, execute the requested pipeline and refresh the receipt if possible |
| `--no-cache` | Execute without validation fingerprints or receipt publication; invalidate the previous selected receipt (best effort) |
| `--clean` | Remove the selected output directory and run native clean without building (Go and BitBake use native clean only) |
| `--mrproper` | Destructively clean outputs and reset the entire Git source tree including submodules |
| `--recipe RECIPE` | BitBake recipe or image (repeatable) |
| `--test-task TASK` | Optional BitBake test task |
| `--setup MODE` | `auto` (CLI default), `always` or `never` |
| `--no-setup` | Alias for `--setup never` |
| `--configure-arg ARG` | Append one setup argument; repeat as needed |
| `--configure` | Run setup only; use `-- ARGS...` for passthrough |
| `--commands FILE.json` | Replace the detected command profile with JSON |
| `--debug` | Show detailed validation-cache diagnostics on stderr (in `debug` in structured output) |
| `--erroronly` | Suppress subprocess stdout; retain stderr, structured diagnostics and stage status (also in structured output) |
| `--json` | Emit one machine-readable JSON document; no separate stderr output |
| `--lua` | Emit the same report as a loadable Lua table |
| `--xml` | Emit the same report as typed XML |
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

Commands are executed directly as `program` plus `args`. The process inherits the caller's environment; `env` overrides individual variables on the launched process. When Pixi is selected, Pixi then activates its workspace environment. For Docker/Podman, the native CLI inherits the caller's environment, but the executed command uses the container environment with explicit `env` overrides. The wrapper does not invoke an implicit shell.

## Recursive builds

```sh
build-wrapper -r
build-wrapper --recursive /path/to/projects
build-wrapper -r . --json
```

Recursive mode discovers buildable directories (including the root) before execution, using the normal detection precedence. Projects run sequentially in sorted path order with their own resolved default target directories. Directory symlinks and subdirectories named `.git`, `.lake`, `.pixi`, `target`, `build`, `node_modules`, and `.build-wrapper-cache` are skipped. Failed projects do not prevent subsequent builds. Exit codes: 0 all successful, 1 any failed, 2 discovery/configuration error (including no projects). JSON mode emits a single aggregate object. Recursive mode supports setup and environment options, `--force`, `--no-cache`, `--erroronly`, `--debug` and JSON, but not single-project overrides or configure-only mode.

## Isolated build directories

Use `build-wrapper -i` or `build-wrapper --isolated` to select an external build directory. For a source project at `$HOME/A/B/C/myproject`, the target is `$HOME/.products/A/B/C/myproject`.

An existing isolated directory is automatically selected on subsequent runs without the switch. An explicit `--target` overrides automatic selection; combining it or `--commands` with `--isolated` is an error. Cargo creates its target during build, while CMake and Meson create it during setup (including `--configure -i`). Sources outside HOME cannot explicitly request isolation. Recursive mode applies the same rules per project and skips .products directories. Autotools, Cargo, CMake and Meson support isolation; other profiles reject explicit isolation because their outputs cannot reliably be redirected.
