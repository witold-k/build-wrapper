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

- Detects **Autotools, BitBake, Cargo, Conan 2, CMake, Meson, Maven, Go, Just, Make and Lean 4 (Lake)** projects.
- Runs optional setup/configuration, required build, optional lint and optional tests.
- Reuses successful built-in CLI validation and installation when fingerprints match; supports `--force`, `--no-cache`, `--clean`, `--mrproper`, and `--latest`.
- Supports release validation followed by installation for Cargo, CMake, Meson and Conan, plus staged native installation for Autotools and Make and native Go installation.
- Automatically runs commands inside a Pixi workspace when detected, independently of the build system.
- Executes build commands in existing Docker or Podman containers or temporary containers created from local images, with verified host path and UID/GID mapping.
- Stops at the first failed stage; records skipped and unexecuted stages.
- CLI convenience: optionally updates Git, Subversion, Mercurial, Bazaar or Pijul working copies before building.
- CLI convenience: copies the active tmux, Zellij, rmux or psmux pane and scrollback to the desktop clipboard with `--cb`.
- Supports **automatic**, **forced** and **disabled** configuration.
- Supports **manual configure-only execution**, forwarding arguments to the underlying build system.
- Exposes the same command profiles and execution results through the CLI and Rust API.
- Streams child stdin/stdout/stderr directly in the normal CLI; captures output for JSON, Lua, XML and the library API.
- Allows custom commands through JSON, including per-command environment variables.
- Executes commands directly, without an implicit shell.

## Installation

Build from the repository:

```sh
cargo build --release
./target/release/build-wrapper --help
```

Alternatively, use the included `Justfile` (see [Development](docs/development.md#development)).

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

Select exactly one of `--json`, `--lua` or `--xml` for the same captured report. Stdout contains one document (JSON, a loadable Lua table, or typed XML) and stderr is empty.
Configuration errors, clipboard errors and debug/progress information are
included in that document (`error`, `clipboard_error`, `debug`).
With `--erroronly`, the structured report is still emitted to stdout, but
child stdout fields are empty. Internal metadata queries retain their stdout
for parsing; structured compiler diagnostics are retained even when child stdout
is discarded. `--cb` still copies the entire multiplexer scrollback.

Request structured output (captured stdout/stderr, no live tool output):

```sh
build-wrapper --project . --json
build-wrapper --project . --lua > report.lua
build-wrapper --project . --xml > report.xml
```

The default pipeline is:

```text
PREPARE (optional) → SETUP (optional) → BUILD (required) → LINT (optional) → TEST (optional)
```

A failure stops subsequent stages. Missing optional commands are reported as `skipped`; stages not reached because of a failure are `not_run`.

### Structured compiler diagnostics

The structured report retains compiler messages, original locations, related notes,
ordered compiler backtraces, and available dependency and symbol evidence for
Rust, C/C++ and Java, with Go and Verilog/SystemVerilog (Yosys) compiler messages
and reported locations using the same schema. All parsing and source analysis are delegated to
[symbol_to_source_resolver](https://github.com/witold-k/symbol_to_source_resolver).
If an enrichment safety limit is reached, the diagnostic includes
`enrichment_truncated: true`; the original compiler diagnostic is retained.

See [Compiler diagnostics](docs/diagnostics.md) for the schema, examples and limitations.

## User guides

| Guide | Contents |
| --- | --- |
| [CLI usage and configuration](docs/usage.md) | CLI reference, setup, standalone tests, custom profiles, recursive builds, isolated directories |
| [Native build systems](docs/build-systems.md) | Detection, commands, Autotools, Make, Meson, Conan, BitBake/Yocto, Lean, Go |
| [Execution environments](docs/execution-environments.md) | Pixi, Docker and Podman, image execution, same-path mounts and host identity |
| [Validation and installation receipts](docs/validation-cache.md) | Local validation reuse, fingerprints, backend coverage, bypass and refresh |
| [Compiler diagnostics](docs/diagnostics.md) | Structured JSON, Lua and XML, backtraces, dependency evidence and symbol candidates |
| [Maintenance and CLI convenience workflows](docs/maintenance.md) | Clean, destructive restore, release installation, version control and clipboard |
| [Rust library integration](docs/library.md) | Public API, command profiles and aiagents integration |
| [Development and end-to-end testing](docs/development.md) | Build, lint, test and real-tool fixtures |
| [Architecture and execution contract](docs/architecture.md) | Component boundaries, diagrams, lifecycle and module map |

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

```mermaid
flowchart TD
    CLI["CLI / single or recursive"] --> PLAN["Shared build preparation"]
    CLI --> VC["CLI-only VC / mux"]
    PLAN --> BACKENDS["Native command profiles"]
    PLAN --> ENV["Native / Pixi / Docker / Podman"]
    PLAN --> CACHE{"Validation receipt policy"}
    CACHE -->|Hit| REPORT["Stage / JSON report"]
    CACHE -->|Miss / refresh / bypass| RUNNER["BltRunner"]
    RUNNER --> PROCESS["Subprocess / native build tool"]
    ENV --> PROCESS
    PROCESS --> RESOLVER["Captured output → symbol_to_source_resolver"]
    RESOLVER --> REPORT
    RUNNER --> REPORT
    REPORT -->|Eligible stable success| SAVE["Save validation receipt"]
```

See [Architecture and execution contract](docs/architecture.md) for the
component boundaries, cache lifecycle, diagnostic flow and compatibility
rules.

## Security and limitations

- Running a build may execute arbitrary code from the target project. **This tool is not a sandbox.**
- Build reproducibility and hermeticity are properties of the underlying build tools, project configuration and environment; the wrapper does not guarantee them.
- JSON mode and the default library API capture output; normal CLI mode streams it directly.
- There is currently no command timeout or automatic retry.
- Automatic configuration checks for setup markers; it does not independently compare configuration options or file timestamps.
- The framework has no LLM dependency and does not modify project source files to fix failures.

## License

Apache-2.0. Copyright © 2026 Witold Kaminski.
