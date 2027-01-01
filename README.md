# build-wrapper

A deterministic **configure → build → lint → test** wrapper around existing build systems, extracted from [aiagents](https://github.com/witold-k/aiagents).

`build-wrapper` provides both a **command-line executable** and a **Rust library**. It runs build tools, captures diagnostics and returns structured results. It does **not** depend on an LLM or attempt to repair source code.

## Design principles

**build-wrapper is not a build system.** It provides a common orchestration
interface for existing native build tools without replacing their build
definitions, dependency graphs, schedulers, compiler invocations or caches.
Build-system-specific semantics and capabilities remain the responsibility of
the underlying tools: the wrapper delegates to them rather than reimplementing
them.

Execution environments are a separate concern. Pixi, Docker and Podman are
supported execution environments, not build systems. The selected native build tool remains responsible for
the actual build, regardless of where it runs.

Deterministic orchestration does not imply reproducible or hermetic builds.
Reproducibility, dependency isolation, caching and artifact correctness depend
on the selected build system, project configuration, toolchain and execution
environment. The wrapper does not add guarantees that these components
do not provide. Its own validation receipt is a local freshness optimization,
not a replacement for native build-system caching or a reproducibility proof.

## Features

- Detects **Autotools, BitBake, Cargo, Conan 2, CMake, Meson, Maven, Just, Make and Lean 4 (Lake)** projects.
- Runs optional setup/configuration, required build, optional lint and optional tests.
- Reuses successful built-in CLI validation and installation when fingerprints match; supports `--force`, `--no-cache`, `--clean`, `--mrproper`, and `--latest`.
- Supports release validation followed by installation for Cargo, CMake, Meson and Conan, plus staged native installation for Autotools and Make.
- Automatically runs commands inside a Pixi workspace when detected, independently of the build system.
- Executes build commands in existing Docker or Podman containers or temporary containers created from local images, with verified host path and UID/GID mapping.
- Stops at the first failed stage; records skipped and unexecuted stages.
- CLI convenience: optionally updates Git, Subversion, Mercurial, Bazaar or Pijul working copies before building.
- CLI convenience: copies the active tmux, Zellij, rmux or psmux pane and scrollback to the desktop clipboard with `--cb`.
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
so stdout contains only the tools' stdout. Every `[BLT]` message carries
a monotonic elapsed timestamp measured from invocation start, for example:

```text
[BLT] 000.0 Build system: Cargo, Environment: Native
[BLT] 002.4 Build: Running
[BLT] 002.6 Build: Succeeded
```

The format has at least three zero-padded seconds digits and one
fractional digit (100 ms resolution, e.g. `1000.0` after 999 seconds). Native subprocess
output remains unchanged. This also applies to configure-only
and recursive execution. Tools may still implement their own buffering.

Use `--erroronly` to discard subprocess stdout while streaming stderr and
wrapper stage/status messages. This is useful for agent workflows that only
need diagnostics; errors written to stdout by native tools are also discarded.
Use `--force` to rerun previously validated stages, or `--no-cache` to run without validation fingerprinting and receipt publication.

```sh
anyb --force --erroronly
anyb --force --erroronly --json
```

With `--json`, stdout contains exactly one single-line JSON document and stderr is empty.
Configuration errors, clipboard errors and debug/progress information are
included in that document (`error`, `clipboard_error`, `debug`).
The structured JSON report is still emitted to stdout, but
child stdout fields are empty. Internal metadata queries retain their stdout
for parsing; structured compiler diagnostics are retained even when child stdout
is discarded. `--cb` still copies the entire multiplexer scrollback.

Request structured output (captured stdout/stderr, no live tool output):

```sh
build-wrapper --project . --json
```

### Structured compiler diagnostics

Captured Cargo build, check, Clippy, test and rustc stages request Cargo's
native JSON messages in the existing command, including when using Pixi.
Live output, explicit non-JSON compiler formats and Cargo install (which
does not support this option) remain unchanged. No additional compiler invocation is performed.

A stage with compiler messages has an additive `diagnostics` array. The
existing `stdout`, `stderr`, exit status and error fields remain available
(normal captured Cargo stdout now contains its native JSON events).
Each diagnostic includes its severity, compiler code, message, absolute
primary file path, one-based line and column, labeled locations and child
notes. Unresolved or virtual relative paths have a null `file` and retain
the compiler's original name in `locations[].reported_file`. Absolute paths
reported by the compiler may refer to remapped or unavailable source files.

#### Unified compiler backtrace

Each diagnostic also exposes an ordered `backtrace` array, independent of
the language and build backend. The primary error stays in the existing
`message`, `file`, `line` and `column` fields; `locations`, `children`,
`dependencies`, `symbols` and `rendered` remain available. For example, a
C++ diagnostic may contain:

```json
{
  "message": "request for member 'missing' in 'x'",
  "file": "/project/include/inner.hpp",
  "line": 1,
  "column": 39,
  "backtrace": [
    {
      "kind": "template_instantiation",
      "message": "required from here",
      "file": "/project/main.cpp",
      "reported_file": "main.cpp",
      "line": 2,
      "column": 19
    }
  ]
}
```

This is compiler-reported context, not a reconstructed call graph. Each frame
has its own message, resolved filename, original reported filename and
one-based line/column. Missing or unresolved information is represented by
`null` (including notes without a source position); a symbol candidate is
never substituted for a source location. An empty array means no recognized
backtrace was reported. Older JSON reports without `backtrace` deserialize
with an empty array.

| Frame kind | Evidence |
| --- | --- |
| `macro_expansion` | Rust macro invocation spans, GCC/Clang expansion notes |
| `macro_definition` | Rust macro definition spans, when supplied |
| `template_instantiation` | GCC instantiation/required-from context and Clang instantiation notes |
| `include` | GCC/Clang include stack |
| `related_location` | Compiler-reported secondary locations and located notes |
| `stack_frame` | Textual Rust compiler panic or Java compiler/annotation-processor stack frames |
| `compiler_context` | Other compiler context and notes, including exception causes |

Rust expansion frames follow the compiler's nested invocation chain, from
inner to outer, with definition frames inserted beside the corresponding
invocations. C/C++ prefix context and subsequent notes retain their
reported order. Java compiler exceptions and Rust compiler panics with
recognized stacks are independent diagnostics, not automatically associated
with a previous unrelated error. Ordinary application/test panics and
exceptions are not classified as compiler failures. Separate captured
streams are parsed independently; the wrapper cannot recover ordering across
streams or context omitted, truncated or interleaved by the build tool.
Java stack frames often provide only a basename and line number; unresolved
external/JDK frames keep the reported basename and a null resolved path.

Retrieve only the unified diagnostics with:

```sh
build-wrapper --force --json --erroronly | jq '[.stages[].diagnostics[]?]'
```

No extra compiler runs, compiler flags for backtrace generation, source
analysis, Tree-sitter dependency or runtime dependency are added to obtain
these frames. The wrapper parses the information already emitted; live
output and validation-cache behavior are unchanged.

The shared `dependencies` object records scope, direct and transitive paths,
and completeness. Rust compiler messages do not provide a file dependency
graph. Existing dep-info records with an absolute, matching crate root may
provide a flat compilation-unit dependency list; otherwise the scope is
unavailable. Rust dependency completeness is always false.

Java diagnostics recognize Maven's `file.java:[line,column]` and plain
javac's `file.java:line: error:` messages on either captured stream,
including forwarded Meson/Make/other backend output. Symbol and location
notes are retained. The resolver also follows uniquely resolved explicit Java imports through local
source files and provides partial direct and transitive paths (`scope: "file"`).
Wildcard package imports, implicit types, generated and external dependencies
are not fully captured; missing evidence remains unavailable.

Rust and Java unresolved symbols are resolved in a bounded source inventory
using the same pinned symbol resolver, without Cargo metadata, cargo-expand,
Maven queries or compilation. Java includes nonstandard source roots within
the inventory. Candidate files are syntactic matches, not proof of binding,
and may be incomplete for generated or external sources.

C/C++ diagnostics use the existing GCC/Clang-style source-located messages
from either subprocess stream, regardless of the build system (including
Meson, CMake, Conan, Make, Just, BitBake, Maven native builds, Cargo native
build scripts, Lake and custom commands). ANSI colors and common build-tool
prefixes are handled; unresolved or ambiguous source paths remain null.
An ambiguous C-compatible header uses language `c_or_cpp`. Where the
compiler is not identifiable from its output or executable, the compiler
is labeled `gcc_or_clang`. A missing column is null at the diagnostic level
and zero in the location record.

All compiler-output parsing, severity and message extraction, source-position
normalization, note association, compiler backtrace assembly, source inventory,
symbol resolution and dependency analysis live in the existing
[`symbol_to_source_resolver`](https://github.com/witold-k/symbol_to_source_resolver)
library. Its `diagnostics::parse` API receives captured stdout/stderr and the
observed executable, arguments and working directory. It returns stage-free
diagnostics and never executes a compiler or build tool.

Build-wrapper owns only execution, capture policy (including Cargo JSON
format selection), association of the returned diagnostic with its build
stage, and reporting. The public Rust diagnostic fields, nested types and
flat JSON schema (including `stage`) are preserved. No new dependency or
additional subprocess is needed for parsing. C/C++ and
Java share one lazily discovered source inventory per captured stage; Cargo
retains its own inventory when its reported crate roots or stream evidence
differ, so unrelated paths cannot change existing resolution results.
No inventory is discovered for quiet stages with no recognized diagnostics.
Include stacks and related notes are scoped to contiguous compiler context;
unrelated output cannot carry a stale include stack into another error.
The environment adapters identify the underlying command for Cargo JSON
capture without changing the configured command or validation fingerprint.

When diagnostics occur, bounded read-only discovery in the project and
observed/selected build directories looks for existing Make-style `.d`
files, Ninja v4 `.ninja_deps` logs and compilation-database working
directories. Matching dependency records provide absolute paths in
`dependencies.transitive`, with `scope: "compilation_unit"`, the
`compilation_unit` source path and the contributing `evidence` files.
They are flat dependency records, not direct include edges: `direct` is
empty, and `complete` remains false because records can be stale, omit
system headers, or originate from an earlier successful build. Conflicting
records are not combined. A header diagnostic only uses a translation
unit identified by its include stack, not arbitrary objects that include it.
No compiler flags, build commands, configuration, or cache receipts are
changed to obtain diagnostics. Missing records (including first-build
failures, inaccessible external recipe directories or unsupported
dependency formats) leave dependency scope unavailable. No additional
compiler, configure, dependency-generation, or build subprocess is run.
For compiler messages naming unresolved symbols and GNU-style undefined
link references, the resolver uses the existing source inventory and observed
dependency paths. The `symbols` array contains each queried name and absolute
`candidate_files`. This is bounded, batched, syntactic lookup, not verified
name binding or overload resolution; candidates never replace the actual
diagnostic file and never count as dependencies. No compilation database
is required and no compiler or build subprocess is called by the resolver.
Live output retains its existing behavior.

The JSON option is applied only to the actual subprocess, never to the
cached pipeline commands. Cache hits do not execute or replay diagnostics;
use `--force` or `--no-cache` when fresh diagnostics are required (the native build tool may still reuse its own incremental artifacts).

The default pipeline is:

```text
PREPARE (optional) → SETUP (optional) → BUILD (required) → LINT (optional) → TEST (optional)
```

A failure stops subsequent stages. Missing optional commands are reported as `skipped`; stages not reached because of a failure are `not_run`.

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

## Incremental validation and installation

The CLI reuses the last successful validation for an unchanged built-in
pipeline. This is separate from the backend's own incremental compilation:
Cargo, for example, can reuse object files but would otherwise run every test
and reinstall on every invocation.

```sh
anyb --install                 # validate and install
anyb --install                 # reuse the successful validation if still current
anyb --update --install --cb    # update, then validate/install only if stale
anyb --latest --install         # select the latest branch, then validate/install
anyb --force --install          # run every configured stage regardless of receipt
anyb -r --force                # force validation of every discovered project
anyb --no-cache --install       # execute without wrapper fingerprints or a new receipt
anyb -r --no-cache             # bypass wrapper validation caching for every project
anyb --clean -i                # invalidate validation and remove isolated output
```

A hit reports `Nothing to do.` in live mode and the previously executed stages
as `"up_to_date"` in JSON. Optional stages that were skipped remain skipped; a
cache hit does not replay old stdout/stderr. Version-control operations still
run every time they are requested. Configure-only operations and explicitly
forced setup (`--setup always`) always execute.

### What the receipt verifies

Each source project stores its last-successful receipt under the selected
build output directory, in `<output>/.build-wrapper-cache/<project-id>/state.json`.
The project-specific directory keeps receipts distinct when multiple projects
share a target. The cache no longer adds files to the source root, and old
source-root receipts are discarded on upgrade. The wrapper does not edit Git
configuration or ignore rules. The receipt contains SHA-256 digests and stage statuses, not
source content, raw environment variables or captured command output.

Content fingerprints use a bounded sampled SHA-256 hash (`bs/hash.rs`): the file
length and the hashes of its first, middle and last 1 KiB. Files of at most
3 KiB are hashed completely. Metadata (size, timestamps and Unix change
metadata) is also checked; edits outside the sample regions are not guaranteed
to be detected if metadata remains unchanged. This is a freshness heuristic,
not a full-file integrity hash. The running wrapper executable retains a full
content digest once per invocation for reliable self-install identity. Output
and dependency inventories that previously used metadata-only checks still
do so. On Unix, a per-project sample memo in
`<output>/.build-wrapper-cache/<project-id>/samples-v1.json` reuses sampled content digests when
current file identity, permissions, size, modification and change timestamps
match. Very recent files are always reread; other platforms read samples as
before. A missing or corrupt memo is ignored. This optimization applies to
all backends, including installed artifacts. The memo contains paths, stamps
and digests, not file contents. Declarative Conan configuration/profiles and
Pixi package records use memoized full-content digests and permissions instead
of modification timestamps, so identical rewrites do not invalidate validation.
Source files, tool executables and Conan extension code retain metadata checks.

- Project source files (including uncommitted and ignored inputs), Git state
  and recursive submodule revisions; known workspace configuration and
  lockfiles. Native Conan projects nested inside a larger Git checkout
  (for example a generated CIDE recipe) scan only their own source directory,
  including declared local recipe directories and their own submodules.
  The enclosing Git HEAD/branch and known ancestor configuration remain
  conservative inputs, but unrelated sibling file edits and broken links
  no longer disable caching. Dangling optional links inside a Conan source
  directory are tracked as absent targets; resolving or changing a link
  invalidates the receipt. External directory symlinks remain unsupported.
  Cargo's offline metadata also resolves local path dependencies.
  Its dependency scan is restricted to the current package (or default
  workspace members) and the resolved transitive dependencies; missing graph
  information falls back to all packages. Shared repository source trees,
  workspace configuration and the workspace lockfile remain conservative
  inputs. If foreign-platform dependencies are unavailable offline, it retries
  with the compiler host and configured target triples. If that still fails,
  it retries the filtered metadata with `--locked` so Cargo can repair missing
  dependency metadata without changing the lockfile. The configured Cargo
  offline policy is respected. An unavailable or invalid dependency graph still
  prevents validation reuse, with Cargo's error included in the diagnostic.
- The selected backend, target directory, full resolved pipeline and options,
  execution environment, wrapper binary identity, tool executable metadata,
  and selected Rustup/Elan toolchain versions.
- The output inventory (file paths, size, permissions and modification/change
  timestamps), plus the local dependency-cache inventory for Maven and
  Conan-driven builds. Cargo retains native debug/release and cross-target
  profile trees, root files and symlinks. When those conventional directories
  are present, unrelated real top-level directories are excluded; symlinks
  into them from retained output trees still prevent receipt creation. An
  unfamiliar layout falls back to the full output inventory.
- On installation: Cargo's matching path-package registry entry and installed
  binaries, CMake's installation manifest, Meson's installation log or
  Conan's local package-store inventory.

Receipts are written atomically after successful execution, only when source
and configuration fingerprints remain stable before and after the pipeline.
The wrapper's full executable digest is recorded separately from these
inputs. For a successful Cargo self-install only, the receipt is bound to
the new executable in the exact running wrapper's installation path,
verified against the matching path-package installation registry. The next
invocation still checks the schema, crate version, pipeline, all other
inputs, output inventory and installation evidence. An unrelated wrapper
replacement invalidates the receipt as before. Older receipt schemas are
invalidated once when upgrading.
A forced or stale run removes the old receipt before execution. Failure,
missing output/installation evidence, changed inputs, a corrupt receipt or
an unreadable fingerprint is a cache miss. Normal CLI output reports unavailable input probes and receipt-save failures.
With `--debug`, each cache scan reports separate timings for environment, wrapper identity, toolchain,
Git state, Cargo metadata and dependency discovery (Cargo only), configuration,
source files (including sampled/reused counts), build outputs, backend
dependency stores and installation evidence. Conan resolves the selected host, build and test-package dependency graphs
locally, using the Conan 2 Python API in the build environment. Only their exact
recipe and package revisions and the exported project package are inventoried;
unrelated packages, the global cache index and transient work trees are not
scanned. If the graph cannot be resolved locally, caching is disabled for that
run rather than falling back to an unbounded scan. A
dangling symlink in a published Conan inventory is recorded as such; an
unreadable inventory fails conservatively with the affected path.
Output inventories remain conservative: unrelated artifacts in a shared
build profile can trigger a cache miss. Independent data directories under
Cargo's target root (for example saved experiment reports or qualification
inputs) do not affect receipts when a conventional Cargo layout is present.
Prefer a per-project output directory (for example `-i` for Cargo, CMake or
Meson) to avoid shared-output invalidations.
Use `--debug` to display cache diagnostics (including hit/miss and phase timings).
Without it, a cache hit reports a single `Nothing to do.` line after detection
and any requested version-control operations.
Debug diagnostics go to stderr in live mode and to the top-level `debug` field with `--json`. On a Conan
cache miss the profile and local remote configuration are initialized before
fingerprinting the inputs to recipe export, setup, build and test. Genuine
changes during execution still prevent saving the receipt; `--debug` identifies
the first differing input section and changed environment variable names or
file paths, never environment values. Other initial configuration or dependency
lockfile creation can require one additional validation before a receipt is
reusable. `--clean`, `--mrproper`, custom commands and configure-only runs
invalidate the affected project's receipt. `--force` executes the pipeline and
can replace its receipt with a new successful result. Native incremental
compilation remains enabled; `--force` is not a full clean rebuild.

Use `--no-cache` to bypass the wrapper's validation cache entirely: no receipt
lookup, input/output fingerprinting, cache-specific dependency probes or new
receipt publication. The selected old receipt is invalidated before the
pipeline so that a later ordinary invocation does not reuse it, even after a
failed uncached run. If the receipt location cannot be resolved or removed,
the wrapper reports an invalidation warning and still runs natively.
`--no-cache` also takes precedence over `--force` when both are supplied.
Neither switch deletes native build artifacts or disables the native build
tool's own caching, dependency resolution or incremental compilation.
Container execution, custom command profiles, configure-only and test-only
operations already bypass validation receipt reuse.

### Backend coverage

| Backend | Output evidence | Installation evidence |
| --- | --- | --- |
| Cargo | Resolved target directory, scoped to native/cross-target Cargo profile trees and root files/links when recognizable | Matching local-package record and binaries |
| CMake | Selected build directory | Installed files from `install_manifest.txt` |
| Meson | Selected build directory | Installed files from `meson-logs/install-log.txt` |
| Conan | Selected output folder and local package inventory | Local Conan package store |
| Maven | Conventional/selected output directory and local repository inventory | Not supported |
| Autotools | Configured build directory | Files under `<target>/stage` |
| Make | Conventional/selected output directory and newly produced Git-ignored outputs recorded by a successful run | Files under `<target>/stage` |
| Just | Conventional/selected output directory | Not supported |
| Lake | `.lake/build` | Not supported |
| BitBake | Initialized build's `TMPDIR` (default `tmp`) and literal layer paths | Not supported |

The receipt is a local freshness optimization, not a hermetic build system.
A backend with no identifiable nonempty output directory, dynamic or
unreadable inputs, or an installation that cannot be located executes normally.
Custom JSON command profiles and direct library `BltRunner` calls remain
uncached because their output contracts are unknown. Remote dependency updates,
arbitrary build-script inputs outside the known roots, external services,
system libraries and test fixtures controlled by external processes cannot
be exhaustively observed. Use `--force` after such changes or for an independent
validation. Concurrent source changes, clean operations or native builds
outside build-wrapper are not coordinated by the receipt lock.

## Clean build outputs

```sh
anyb --clean
anyb --clean -i
anyb --clean --target build-debug
```

`--clean` is a clean-only operation (no configure, build, lint or test).
It uses the same output selection as a normal build: explicit target, existing
or requested isolated directory, then the backend default. Cargo's configured
target (including workspace, environment and Cargo settings) is resolved through
`cargo metadata` in the selected native/Pixi environment. Only that selected
directory is removed; other outputs are left alone. After removing an isolated
directory, pass `-i` again on the next build to recreate it.

The selected output directory is removed first whenever the native clean does not
require that directory. Native clean runs in the same execution environment as a build:

| Backend | Clean action |
| --- | --- |
| Cargo | `cargo clean --target-dir <selected target>` |
| CMake | `cmake --build <target> --target clean` if configured |
| Meson | `meson compile -C <target> --clean` if configured |
| Conan | Remove the output folder (including release outputs below it); clean configured nested Meson build first, if present; never purge the Conan cache |
| Autotools | `make clean` in the configured directory if a literal clean target exists, then remove the build directory |
| Make / Just | `make clean` / `just clean` (project must provide the target/recipe) |
| Maven / Lake | `mvn clean` / `lake clean` |
| BitBake | `bitbake -c clean <recipe>...` only; requires `--recipe` and preserves the initialized build directory and its configuration |

Configured Autotools, CMake, Meson and Conan-driven Meson builds are the exception:
their native clean needs the existing configuration, so the wrapper runs it
before deleting the directory. A native clean failure is reported even if
the directory was already removed. If a configured clean fails, ordinary
`--clean` preserves its directory. The wrapper rejects source roots,
protected directories, directories containing Git-tracked files, symlinked
output paths and paths containing `..`. Native tools and project-defined
clean recipes can execute project code and control their own output locations.

`--target` is supported for Autotools, Cargo, CMake, Meson and Conan; `-i` remains
supported for Autotools, Cargo, CMake and Meson. `--clean` supports `--json` (one
`clean` stage), Pixi/native environment selection, and `--cb`. It cannot
be combined with `--install`, `--configure`, `--recursive`, `--update`,
`--latest`, `--mrproper` or custom command profiles.

## Restore a pristine checkout (destructive)

```sh
anyb --mrproper
anyb --mrproper -i
anyb --mrproper --target build-debug
```

**Warning: this permanently discards uncommitted changes, untracked and
ignored files, including local environments and build artifacts.**
`--mrproper` includes the selected backend's `--clean` operation, then cleans
the entire containing Git working copy (even when `--project` names a
subdirectory). It does not change branches or reset to a remote commit:

1. Reset tracked files and the index to the current HEAD using `git reset --hard HEAD`.
2. Run `git clean -xdf` to remove untracked and ignored files and directories.
3. Reset and clean initialized submodules recursively.
4. Force-deinitialize all submodules, clean again, and reinitialize recursively
   using their recorded commits (`git submodule update --init --recursive --checkout --force`).

Unrelated nested Git repositories are deliberately preserved (one force flag
on `git clean`, not two). Reinitialization may need network access and can
fail if required submodule commits cannot be retrieved. No global tool caches
or Git history are purged.

The operation works without a recognized build system and supports all built-in
backends. For BitBake without an explicit recipe, the Git cleanup removes
untracked/ignored outputs inside the repository rather than running a recipe
clean. The source reset proceeds even if backend cleaning fails, but the
overall command reports failure. Invalid explicit output selections are rejected
before source reset. JSON includes a `clean` stage where applicable
and a `mrproper` stage. This switch is Git-only and clean-only, with the same
option restrictions as `--clean`.

## Release build and installation

```sh
build-wrapper --install
```

This validates and installs in release mode without a redundant production
build command. Cargo runs `cargo clippy --release` and
`cargo test --release` first, then
`cargo install --path . --target-dir <target> --profile release --locked`.
Cargo's install command performs the production build itself; the separate
Build stage is reported as Skipped. Test binaries and lint checks may still
require compilation. The locked install uses the dependency versions selected
by validation. CMake configures Release and uses `cmake --install`; Meson
configures `--buildtype=release` and uses `meson install --no-rebuild`.
Meson dependency preparation via Conan also uses the Release host setting.
CMake and Meson reconfigure the selected build directory in release mode,
including existing configurations. Use a separate `--target` if you want to
keep an existing debug configuration.

Conan forces the host setting `build_type=Release` for the single
`conan build --build=missing` invocation, which resolves dependencies and
generates the toolchain itself, and for `conan export-pkg`. It omits the
redundant separate `conan install` setup stage during `--install`.
It publishes the validated package to the local
Conan cache (not a remote), using the same output folder and recipe options.
By default it uses `build/install-release` to avoid reusing a debug build.
An explicit `--target` must point to a release-compatible build directory.
Pass only configure arguments supported by both Conan build and export-pkg.
For example, run `anyb --install` in a library project before building
another project that requires that library.

Install commands use the same execution environment as the validation stages
and the native installation destination (or local Conan cache). Installation is not attempted after
a failure, and an installation failure is reported as a failed stage.
For Autotools and Make, the install stage runs `make install DESTDIR=<target>/stage`
after successful native validation, using the settings supplied by the project
and user rather than assuming a universal release configuration. The Makefile
must honor `DESTDIR`; the wrapper checks that staged files exist before caching.

`--install` is supported for Autotools, Cargo, CMake, Meson, Make and Conan Python recipes; it cannot be
combined with `--configure`, `--recursive`, `--commands` or `--no-setup`.
It can be combined with `--update` and `--cb`.

## Copy multiplexer scrollback to the clipboard

Run `build-wrapper --cb` inside a supported terminal multiplexer to run the
normal requested operation and then copy the current pane **including full
scrollback** to the desktop clipboard. With no other build options, `--cb`
uses the same default build/lint/test pipeline and validation cache as a bare
`build-wrapper` invocation. A cache hit still copies the pane without rebuilding.
Use `--cb-only` to copy without building, like `cptx -b` in
[console-tools](https://github.com/witold-k/console-tools).

```sh
build-wrapper --cb                     # validate, then copy
build-wrapper --cb --mux-system rmux   # validate, then copy from rmux
build-wrapper --cb-only                # copy only, no project required
```

The captured byte count, multiplexer and successful clipboard backend are
reported on stderr. Empty captures fail without replacing the existing clipboard.
`--cb` can be combined with other options (including `--update`, `--recursive`,
`--configure` or `--json`) and copies even on failure. Clipboard errors go to
stderr and preserve an existing nonzero exit code; otherwise they return exit
code 2. JSON stdout remains a single report. `--cb-only` accepts
`--mux-system`, `--json` and `--debug`, but not build options.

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

## Build the latest remote branch

```sh
anyb --latest
anyb --latest -i
anyb --latest --install
```

`--latest` uses host Git to fetch every configured remote, explicitly retrieving
all branch heads and pruning deleted remote-tracking branches, even with a
narrow fetch refspec or `skipFetchAll`. It neither fetches nor prunes tags.
For non-shallow repositories, up to four remote fetches run concurrently using
[threadpool](https://github.com/witold-k/threadpool),
without updating shared FETCH_HEAD or running concurrent automatic maintenance
or commit-graph writes. Shallow repositories fetch sequentially. Each remote
reports its start, result and elapsed milliseconds.
As each fetch completes, its branch inventory is collected and a strictly newer
safe candidate is checked out immediately. After every fetch succeeds, it
selects the remote branch whose tip commit has the newest **committer timestamp**.
Already-up-to-date branches participate;
this does not mean only refs changed by the latest fetch. Symbolic remote HEAD
aliases are ignored. Ties prefer the upstream and branch name from the initial
checkout, then `origin`, then lexical full ref order, independently of fetch
completion order.

The selected branch is checked out locally and fast-forwarded to the selected
commit when necessary. An already-selected branch at the same commit needs
neither a switch nor a merge. New branches receive tracking configuration. When a
same-named local branch tracks a different remote, a separate local branch
`latest/<remote>/<branch>` preserves the existing tracking branch. An existing
local branch that is ahead of or diverged from its selected remote is rejected
instead of reset or rebased. Tracked changes and detached HEAD also prevent
automatic switching; unrelated untracked files can remain, but Git will not
overwrite conflicting untracked or ignored files.

The wrapper reports the selected remote branch, checked-out local branch and
full commit ID. Completed provisional checkouts remain in place if a later
fetch fails or the user interrupts the command; no build runs after a failed
fetch, switch or fast-forward. Provisional selection can create or advance
additional local tracking branches. After success, normal build detection and
Pixi resolution run on the checked-out branch. JSON includes a `latest` stage before the usual pipeline.
`--latest` is Git-only and cannot be combined with `--update`, `--vc-system`,
`--clean`, `--mrproper`, `--configure` or `--recursive`.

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
| Autotools | `configure`, `configure.ac`, `configure.in` | `autoreconf -fi` when needed, then out-of-tree `sh configure` | `make` | — | `make check` if declared |
| Make | `GNUmakefile`, `makefile`, `Makefile` | — | `make` | — | `make check` or `make test` if declared |

When multiple project files exist, detection prefers **BitBake → Cargo → Lake → Conan Python recipe → Meson → Conan text recipe → CMake → Maven → Autotools → Just → Make**. A `conanfile.txt` alongside `meson.build` is treated as a Meson build with an additional Conan dependency-preparation stage. Use `--system` to override this order.

The default output directory is `build` for Autotools, Conan, CMake, Meson and Make, and `target` for Just and Maven; Lean uses `.lake/build`. Cargo resolves its actual target directory using `cargo metadata --no-deps --format-version=1` and reads `target_directory` in Rust with serde_json. The query runs in the project directory and in the same execution environment as the build (including Pixi), honoring Cargo workspace roots, `CARGO_TARGET_DIR` and Cargo configuration. If metadata fails or is invalid the CLI reports the error instead of guessing a path. Explicit `--target DIR` and selected isolated directories take precedence and bypass the probe. Relative target overrides are resolved under the project directory. BitBake uses its initialized build directory instead.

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
              [--no-setup] [--recipe RECIPE] [--test-task TASK] [--json]
build-wrapper --cb-only [--mux-system SYSTEM] [--json] [--debug]
```

| Option | Description |
| --- | --- |
| `--project DIR` | Project root; defaults to `.` |
| `--system SYSTEM` | Select `bitbake`, `cargo`, `conan`, `cmake`, `meson`, `maven`, `just`, `make`, `lake` or `lean` |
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
| `--target DIR` | Override the build/output directory |
| `-i`, `--isolated` | Select a mirrored external build directory (Autotools, Cargo, CMake, Meson) |
| `-r [DIR]`, `--recursive [DIR]` | Discover and build projects sequentially |
| `--install` | Validate and install on success (Autotools, Cargo, CMake, Meson, Conan, Make) |
| `--test` | Run only the test command, even after a cached success |
| `--force` | Bypass the existing validation receipt, execute the requested pipeline and refresh the receipt if possible |
| `--no-cache` | Execute without validation fingerprints or receipt publication; invalidate the previous selected receipt (best effort) |
| `--clean` | Remove the selected output directory and run native clean without building |
| `--mrproper` | Destructively clean outputs and reset the entire Git source tree including submodules |
| `--recipe RECIPE` | BitBake recipe or image (repeatable) |
| `--test-task TASK` | Optional BitBake test task |
| `--setup MODE` | `auto` (CLI default), `always` or `never` |
| `--no-setup` | Alias for `--setup never` |
| `--configure-arg ARG` | Append one setup argument; repeat as needed |
| `--configure` | Run setup only; use `-- ARGS...` for passthrough |
| `--commands FILE.json` | Replace the detected command profile with JSON |
| `--debug` | Show detailed validation-cache diagnostics on stderr (in `debug` with `--json`) |
| `--erroronly` | Suppress subprocess stdout; retain stderr, structured diagnostics and stage status (also with `--json`) |
| `--json` | Emit exactly one machine-readable JSON document; no separate stderr output |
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

## Architecture

The core is the deterministic build, lint and test library: build-system
profiles (`src/bs/`), process execution, diagnostics and structured results.
The CLI (`src/cli/`) orchestrates these components and adds optional
convenience workflows:

- `src/cli/vc/`: native version-control adapters for `--update`, `--latest`
  and the Git source-cleanup part of `--mrproper`.
- `src/cli/mux/`: terminal multiplexer capture and desktop clipboard
  integration for `--cb` and `--cb-only`.

Both are thin CLI convenience layers, not build-system backends or
prerequisites for using `BltRunner`. They deliberately use only a small
subset of the installed version-control and multiplexer tools' command-line
interfaces (for example Git and tmux). The native executables remain
responsible for repository operations, terminal state and pane capture.

These adapters are implemented locally rather than importing or linking
dedicated version-control or terminal-multiplexer libraries. Their limited
scope does not justify the extra dependency surface, compilation and API
compatibility risks, or binary footprint of such libraries. Keeping the
adapters small and using native commands is an explicit design decision,
not an incomplete attempt to implement these systems. Native commands are
passed as executable plus argument vectors.

```text
CLI / recursive discovery                      cli/mod.rs, cli/recursive.rs
          |
          +--> Git / VC update or latest       cli/vc/vc_system.rs, cli/vc/git_latest.rs
          |    (host executable, before discovery)
          v
Build-system dispatch + target resolution     bs/build_system.rs, bs/backends/mod.rs
          |
          v
Shared single/recursive build preparation      cli/plan.rs
          |                                    bs/environment/, bs/command.rs
          |
          +--> validation receipt lookup       bs/cache/mod.rs, bs/cache/receipt.rs
          |          | hit
          |          +------> UpToDate report
          | miss / --force
          v
BltRunner: shared stage definition for execution and receipt validation
          |    profile / prepare / setup / build / lint / test / install
          |                                    bs/blt.rs
          v
Native subprocess                             process.rs
          |
          v
Structured stage report                       result.rs
          |
          +--> successful stable receipt       bs/cache/receipt.rs
          +--> live/JSON reporting & clipboard cli/mod.rs, cli/mux/clipboard.rs, cli/mux/mux_system.rs

Explicit CLI maintenance operations:
    --clean       bs/clean.rs (backend and guarded output removal)
    --mrproper    bs/clean.rs + cli/vc/git_mrproper.rs (Git source/submodule cleanup)
```

| Module | Responsibility |
| --- | --- |
| `bin/build-wrapper.rs` / `cli/mod.rs` | Thin binary and CLI entry points |
| `cli/args.rs` | Typed invocation options, argument parsing, validation and help (including crate version) |
| `cli/orchestrate.rs` / `cli/maintenance.rs` / `cli/recursive.rs` | Operation dispatch, update/clean and recursive workflows |
| `cli/plan.rs` / `cli/pipeline.rs` / `cli/cache_control.rs` / `cli/report.rs` | Common single-project/recursive preparation, cached execution and console/JSON reports |
| `bs/project.rs` / `bs/install.rs` / `bs/backends/conan.rs` | Project and target discovery, release planning and Conan preparation |
| `bs/build_system.rs` / `bs/backends/mod.rs` | Stable public facade, detection precedence and common backend interface |
| `bs/backends/{autotools,bitbake,cargo,cmake,conan,just,lake,make,maven,meson}.rs` | Backend-specific detection, commands, standalone tests, preparation, output directories, installation and clean policy |
| `bs/environment/mod.rs` / `bs/environment/pixi.rs` / `bs/command.rs` | Native/Pixi/Docker/Podman environment selection and wrapping, independent of build-system profiles |
| `bs/environment/container.rs` | Shared thin Docker/Podman adapter for existing or temporary local containers, mount and identity validation |
| `bs/environment/pixi_relocation.rs` / `bs/backends/meson_relocation.rs` | Guarded recovery of relocated Pixi prefixes and Meson build directories |
| `bs/blt.rs` | Deterministic, uncached library pipeline; shared stage inventory used by execution and receipt validation, fail-fast execution |
| `bs/cache/mod.rs` | CLI validation cache lifecycle, lookup, native bootstrap baseline policy and saving successful receipts |
| `bs/cache/receipt.rs` | Receipt schema, executable identity, per-project locking, atomic persistence and invalidation |
| `bs/cache/fingerprint.rs` / `bs/cache/environment.rs` | Input fingerprints, diagnostic differences, effective environment and toolchain probes |
| `bs/cache/inventory.rs` / `bs/cache/outputs.rs` / `bs/cache/installation.rs` | Filesystem traversal, output and dependency snapshots, installed artifact evidence |
| `bs/cache/backends/` | Native backend-specific cache evidence (Cargo, Conan, BitBake and Make); native configuration/source evidence stays with its backend |
| `bs/hash.rs` | Bounded sampled file fingerprints and SHA-256 aggregation |
| `process.rs` / `result.rs` | Shell-free execution, live/captured output and stage/result types |
| `diagnostics/mod.rs` / `diagnostics/cargo_capture.rs` | Capture selection and Cargo JSON execution-copy policy; delegates all parsing to the resolver |
| `diagnostics/model.rs` | Compatibility adapter: re-exports resolver types and adds the build stage to each flat diagnostic record |
| `symbol_to_source_resolver::diagnostics` (existing dependency) | Native compiler parsing, message association, backtraces, source inventory and enrichment; no process execution |
| `progress.rs` | Shared default progress formatting and monotonic clock (also available at the legacy `cli::progress` path); CLI chooses console/JSON reporting |
| `cli/vc/vc_system.rs` / `cli/vc/git_latest.rs` | Optional CLI convenience: native VC updates and Git remote branch selection |
| `bs/clean.rs` | Guarded build-output removal and native clean |
| `cli/vc/git_mrproper.rs` | Optional CLI convenience: explicit destructive Git source restore |
| `cli/mux/mux_system.rs` / `cli/mux/clipboard.rs` | Optional CLI convenience: multiplexer detection, capture and platform clipboard integration |

Direct library use of `BltRunner` deliberately stays independent of persistent
CLI state, so aiagents and other API consumers decide whether to reuse results.
Single-project and recursive CLI builds use the same preparation implementation,
while retaining their respective option restrictions, native profile resolution
and reporting order. The runner and validation receipts share the ordered
stage inventory rather than maintaining independent stage lists. Native
preparation and standalone test selection belong to the backend, not the
CLI orchestration. Build and maintenance use the shared target-selection
policy (including Conan's default release output and the BitBake output
directory); explicit clean safety remains stricter than build-target selection.

The native backend implementations are grouped under `bs/backends/`.
Execution environment adapters live separately under `bs/environment/`;
Pixi wraps commands without reconstructing their working directory, variables
or conditional execution metadata. Docker and Podman share a single native
CLI adapter that verifies local shared paths and wraps the same command specs.
Cache evidence remains in `bs/cache/backends/`.

The CLI supplies progress observers to cache and clean operations, so callers
can decide how to render progress without the build-system library depending
on CLI modules. `ValidationCache::with_progress_observer` and
`clean::clean_with_observer` expose these hooks to library users. Existing
`with_diagnostics`, `clean` and `clean_with_output` callers retain their
default progress behavior. Captured output, JSON reports, stage ordering,
receipt schema and existing public module paths are unchanged.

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
Optional CLI convenience helpers are available under `build_wrapper::cli::vc`
and `build_wrapper::cli::mux`. For example,
`cli::vc::vc_system::VcSystem` provides `detect(project)`,
`update_command(project, remote)` and `update(project, remote, live)` for
native repository updates. These helpers are separate from the core BLT API
and are never invoked implicitly by `BltRunner`. The previous root module
paths (`vc`, `mux`, `vc_system`, `git_latest`, `git_mrproper`,
`mux_system`, `clipboard`) and root type exports (`VcSystem`, `MuxSystem`)
remain compatibility re-exports.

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
| Autotools / Make | `make`, `cc`, `autoreconf`, `autoconf`, `automake`, `m4` |
| C++ / CMake | `cmake`, `ninja`, `c++`, `ctest` |
| C++ / Meson | `meson`, `ninja`, `c++` |
| Java / Maven | `mvn`, `java`, `javac` |
| Lean 4 / Lake | `lake`, `lean` |
| BitBake (standalone) | `bitbake` |
| Conan 2 / CMake | `conan`, `cmake`, `c++` |
| Rust / Cargo | `cargo`, `rustc`, `cargo clippy` |

The unified backtrace end-to-end suite additionally compiles real nested
Rust macros, C macros and C++ templates through the CLI, deliberately
causing source-located errors. With javac installed, it compiles and runs a
failing annotation processor to verify real compiler-stack frames. Fixture
tests also cover Clang-style notes, unresolved filenames, distinct
instantiation chains, legacy JSON compatibility and exclusion of runtime
exceptions. The real-tool tests skip unavailable compilers unless
`BUILD_WRAPPER_E2E_REQUIRED=1` is set.

```sh
cargo test --test compiler_backtrace -- --nocapture
```

Run all integration tests or select one build system:

```sh
cargo test --tests -- --nocapture
cargo test --test autotools_make_e2e -- --nocapture
cargo test --test cmake_e2e -- --nocapture
cargo test --test meson_e2e -- --nocapture
cargo test --test maven_e2e -- --nocapture
cargo test --test lake_e2e -- --nocapture
cargo test --test cargo_e2e -- --nocapture
cargo test --test conan_e2e -- --nocapture
cargo test --test new_profiles -- --nocapture
cargo test --test bitbake_e2e -- --nocapture
cargo test --test cache_e2e -- --nocapture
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
- Build reproducibility and hermeticity are properties of the underlying build tools, project configuration and environment; the wrapper does not guarantee them.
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

Recursive mode discovers buildable directories (including the root) before execution, using the normal detection precedence. Projects run sequentially in sorted path order with their own resolved default target directories. Directory symlinks and subdirectories named `.git`, `.lake`, `.pixi`, `target`, `build`, `node_modules`, and `.build-wrapper-cache` are skipped. Failed projects do not prevent subsequent builds. Exit codes: 0 all successful, 1 any failed, 2 discovery/configuration error (including no projects). JSON mode emits a single aggregate object. Recursive mode supports setup and environment options, `--force`, `--no-cache`, `--erroronly`, `--debug` and JSON, but not single-project overrides or configure-only mode.

## Isolated build directories

Use `build-wrapper -i` or `build-wrapper --isolated` to select an external build directory. For a source project at `$HOME/A/B/C/myproject`, the target is `$HOME/.products/A/B/C/myproject`.

An existing isolated directory is automatically selected on subsequent runs without the switch. An explicit `--target` overrides automatic selection; combining it or `--commands` with `--isolated` is an error. Cargo creates its target during build, while CMake and Meson create it during setup (including `--configure -i`). Sources outside HOME cannot explicitly request isolation. Recursive mode applies the same rules per project and skips .products directories. Autotools, Cargo, CMake and Meson support isolation; other profiles reject explicit isolation because their outputs cannot reliably be redirected.
