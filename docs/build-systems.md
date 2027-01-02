# Native build systems

[Back to README](../README.md) · [Architecture](architecture.md)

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
| Go | `go.mod` | — | `go build ./...` | `go vet ./...` | `go test ./...` |
| Just | `Justfile` | — | `just build` | — | — |
| Autotools | `configure`, `configure.ac`, `configure.in` | `autoreconf -fi` when needed, then out-of-tree `sh configure` | `make` | — | `make check` if declared |
| Make | `GNUmakefile`, `makefile`, `Makefile` | — | `make` | — | `make check` or `make test` if declared |

When multiple project files exist, detection prefers **BitBake → Cargo → Lake → Conan Python recipe → Meson → Conan text recipe → CMake → Maven → Autotools → Go → Just → Make**. A `conanfile.txt` alongside `meson.build` is treated as a Meson build with an additional Conan dependency-preparation stage. Use `--system` to override this order.

The default output directory is `build` for Autotools, Conan, CMake, Meson and Make, and `target` for Just and Maven; Lean uses `.lake/build`. Cargo resolves its actual target directory using `cargo metadata --no-deps --format-version=1` and reads `target_directory` in Rust with serde_json. The query runs in the project directory and in the same execution environment as the build (including Pixi), honoring Cargo workspace roots, `CARGO_TARGET_DIR` and Cargo configuration. If metadata fails or is invalid the CLI reports the error instead of guessing a path. Explicit `--target DIR` and selected isolated directories take precedence and bypass the probe. Relative target overrides are resolved under the project directory. BitBake uses its initialized build directory instead; Go uses the module root as its working/target directory and retains native output placement.

## Native Go

A directory containing `go.mod` is a Go module. The native toolchain owns
module resolution, workspace semantics, build/test caches and output placement.

```sh
pb --system go
pb --test
pb --install
pb --clean
```

The standard stages are `go build ./...`, `go vet ./...` and `go test ./...`.
Installation validates with vet and tests, then runs `go install ./...` (the
install command builds the packages itself). Command binaries go to native
`GOBIN` or the normal Go binary directory. No separate configure command,
forced output directory, or wrapper validation receipt is used. Go's native
caches remain enabled. The clean operation is only `go clean ./...`; it
does not delete the module or purge global caches. Explicit `--target` and
`--isolated` are unsupported. For a workspace with only `go.work` at its
root, select a module, use recursive module discovery, or provide a custom
profile. The native tool respects the active workspace and Go environment.
Custom commands are also suitable for different Go package selections or
additional Go flags.

## Native Autotools and Make

```sh
pb                              # detect configure.ac, configure or Makefile
pb --install                    # build, test, stage installation
pb --configure-arg --prefix=/usr # Autotools configure argument
pb --system make --configure-arg CFLAGS=-O2 --install
pb --test                       # run the available check/test target only
```

For Autotools, the CLI runs `autoreconf -fi` when configure is absent or
needs regeneration and executes the configure script, build and check in a
separate output directory. It supports `--target` and `--isolated`.
A valid validation receipt skips configuration, compilation and testing
entirely; changed inputs reconfigure on the next build. `--no-setup` keeps
the existing configuration. Source-only VCS checkouts require the appropriate
Autoconf/Automake/M4 tools and, when needed, Libtool. A custom configure script
that requires an in-source build is not supported by this out-of-tree profile.

Make runs in the project directory; its own rules control output paths.
The target directory stores the cache and optional staged installation.
Literal `check` or `test` rules are discovered without executing a Make
probe. Included or dynamically defined rules can be invoked via explicit
commands or `--test`.

For in-source builds inside Git, files that were absent before the first
successful build and explicitly Git-ignored afterward can be recorded as
output evidence. Those outputs are fingerprinted on subsequent runs. Existing
ignored configuration remains an input; tracked files are never classified
as generated outputs. Make projects that create unignored files outside the
selected build directory may still require an extra validation, or may not
be cacheable if they continually change such files. Prefer conventional
output directories and explicitly ignore generated build files.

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
and all recipe exports run inside the same selected execution environment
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
