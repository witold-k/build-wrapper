# Architecture and execution contract

[Back to README](../README.md)

build-wrapper is a thin native-command orchestrator, not a build system.
Cargo, Go, CMake, Maven and the other native tools own build definitions,
scheduling, dependencies, incremental artifacts and reproducibility. Pixi,
Docker and Podman select where these commands execute; they do not change
this boundary.

## Components and dependencies

```mermaid
flowchart TD
    CLI["CLI / invocation options"] --> PLAN["Shared project and target planning"]
    CLI --> VC["Host VC commands"]
    CLI --> MUX["Host multiplexer / clipboard"]
    CLI --> MAINT["Explicit clean / mrproper"]
    PLAN --> BACKENDS["Native backend command profiles"]
    PLAN --> ENV["Native / Pixi / Docker / Podman"]
    PLAN --> POLICY["Validation receipt policy"]
    LIB["Rust library caller"] --> RUNNER["BltRunner / stage execution"]
    POLICY --> RUNNER
    POLICY --> HIT["UpToDate report on receipt hit"]
    RUNNER --> PROCESS["Subprocess execution"]
    PROCESS --> ENV
    ENV --> TOOLS["Native build tools"]
    PROCESS --> CAPTURE["Captured stdout / stderr"]
    CAPTURE --> RESOLVER["symbol_to_source_resolver"]
    RESOLVER --> STAGE["Stage-scoped structured diagnostics"]
    STAGE --> REPORT["RunReport"]
    REPORT --> FORMAT["CLI JSON / Lua / XML"]
    RUNNER --> REPORT
    REPORT --> RECEIPT["Save stable successful validation receipt"]
    HIT --> REPORT
```

Arrows describe data and control flow, not new dependencies between native
tools. The library runner does not use the CLI receipt policy, version
control, recursive dispatch or terminal convenience adapters. The resolver is
pinned as a Git dependency with default features disabled; its optional
Cargo/Maven discovery adapters are not compiled into this consumer.

## Receipt lifecycle

```mermaid
flowchart TD
    PLAN["Prepared invocation"] --> TEST{"Standalone test?"}
    TEST -->|Yes| TESTRUN["Run enabled native test only"]
    TEST -->|No| BYPASS{"Eligible for receipt reuse?"}
    BYPASS -->|No| UNCACHED["Run without receipt lookup or save"]
    BYPASS -->|Yes| REFRESH{"Force or relocation?"}
    REFRESH -->|No| CHECK["Check validation fingerprint"]
    CHECK -->|Hit| HIT["Return UpToDate stages"]
    CHECK -->|Miss| CLEAR["Clear old receipt"]
    REFRESH -->|Yes| CLEAR
    CLEAR --> RUN["Execute shared stages"]
    RUN --> SUCCESS{"Successful and stable evidence?"}
    SUCCESS -->|Yes| SAVE["Save receipt"]
    SUCCESS -->|No| REPORT["Return stage results"]
    SAVE --> REPORT
    UNCACHED --> REPORT
    TESTRUN --> REPORT
    HIT --> REPORT
```

- **Reuse**: default for eligible built-in CLI validation or installation.
- **Refresh**: `--force`, `--setup always`, or recovered relocated state.
  Skip reuse but still attempt to publish a fresh successful receipt.
- **Disabled**: `--no-cache` takes precedence over refresh. Neither
  fingerprint lookup nor receipt publication runs. Mutating bypasses
  invalidate old receipts according to the same selection policy.
- Go, custom profiles, container executions and configuration-only runs never
  publish native validation receipts. Standalone `--test` does not
  independently clear or refresh a receipt; environment relocation recovery
  can still invalidate obsolete state.
- Container mutation requires successful invalidation of the relevant host
  receipt before command execution; native invalidation retains the
  existing best-effort or strict behavior at its respective call sites.
  Clean, update failure and mrproper retain their explicit invalidation rules.

If the cache cannot establish a valid input/output snapshot, execution is not
replaced by a guessed cache hit. The wrapper receipt is only a local
optimization and never substitutes for the underlying build system's cache.

## Diagnostics

Go and Yosys provide compiler messages and reported locations through the resolver, without semantic symbol or dependency analysis.

Captured execution uses a single adapter: the wrapper selects the stream
capture mode and (where supported) adds Cargo JSON formatting to the execution
copy, then the resolver parses severity, code, message, locations, ordered
context frames, notes and source evidence. build-wrapper adds the stage
identity and returns the existing flat stage report. A thin CLI serializer selects JSON, Lua or XML from the same report value; the resolver remains independent of those encodings. It never requests
additional builds for parsing or symbol lookup.

Live execution stays live, and cache hits do not replay diagnostic output.
Java diagnostics are associated within contiguous compiler context and
deduplicated after their notes and caret are known. Resolved symbol candidates
are syntactic and do not replace compiler locations; dependency evidence
remains explicitly incomplete. The optional `enrichment_truncated` flag is
forwarded unchanged from the resolver when a safety bound omits work.
The wrapper does not implement source discovery or indexing limits. See the [resolver architecture](https://github.com/witold-k/symbol_to_source_resolver/blob/7b13f79e5179b768b52c91736e74592b20d92146/docs/architecture.md)
for parsing and discovery limits.

## Compatibility and development

Single-project and recursive invocations share preparation and stage execution;
their existing option restrictions, native profile selection, setup-marker
timing and environment/bootstrap probe order are preserved. Configuration-only
and standalone test calls use the same subprocess stage primitive without
changing their legacy reporting or stage selection. Keep the public library
and JSON contracts stable. Avoid adding another scheduler, build cache, VCS
library or terminal library solely to abstract a few native commands.

Run `cargo test --all-targets` and `cargo clippy --all-targets -- -D warnings`.
The existing native-tool end-to-end fixtures use the available toolchain;
stub fixtures also check behavior without requiring those tools.

## Module reference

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
and reporting order. The typed cache policy distinguishes reuse, refresh and disabled receipts; `--no-cache` takes precedence over `--force`. The runner and validation receipts share the ordered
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
