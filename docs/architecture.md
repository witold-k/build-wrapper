# Architecture and execution contract

[Back to README](../README.md)

build-wrapper is a thin native-command orchestrator, not a build system.
Cargo, CMake, Maven and the other native tools own build definitions,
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
    STAGE --> REPORT["RunReport / CLI JSON"]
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
- Custom profiles, container executions and configuration-only runs never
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

Captured execution uses a single adapter: the wrapper selects the stream
capture mode and (where supported) adds Cargo JSON formatting to the execution
copy, then the resolver parses severity, code, message, locations, ordered
context frames, notes and source evidence. build-wrapper adds the stage
identity and returns the existing flat stage JSON format. It never requests
additional builds for parsing or symbol lookup.

Live execution stays live, and cache hits do not replay diagnostic output.
Java diagnostics are associated within contiguous compiler context and
deduplicated after their notes and caret are known. Resolved symbol candidates
are syntactic and do not replace compiler locations; dependency evidence
remains explicitly incomplete. See the [resolver architecture](https://github.com/witold-k/symbol_to_source_resolver/blob/32d5b2cd7d18a64c66635dbd3316b6d75e6ad983/docs/architecture.md)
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
