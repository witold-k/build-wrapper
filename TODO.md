# TODO

## Build-system and language support

Planned integrations, not currently supported profiles. Priorities are provisional.

### P1 — Major ecosystems and distributed builds

- [ ] Buck2 (Meta) — multi-language, remote execution and caching
- [ ] Bazel — multi-language, remote execution and caching
- [ ] Gradle — Java, Kotlin, Android
- [ ] Go modules / Go toolchain — Go (`go.mod`, `go.work`)
- [ ] Zig Build — Zig, C, C++ (`build.zig`)
- [ ] uv / Python packaging — Python (`pyproject.toml`)
- [ ] npm, pnpm and Yarn — JavaScript, TypeScript (respect package manager and lockfile)
- [ ] .NET CLI / MSBuild — C#, F#, VB.NET

### P2 — Additional language ecosystems

- [ ] Swift Package Manager — Swift
- [ ] Julia Pkg — Julia
- [ ] GNU Autotools — C, C++, Fortran
- [ ] Xmake — C, C++ and other languages
- [ ] fpm — Fortran
- [ ] Cabal / Stack — Haskell
- [ ] Dune — OCaml
- [ ] Rebar3 — Erlang
- [ ] Mix — Elixir

### P3 — Further integrations

- [ ] Dub — D
- [ ] SCons — multi-language
- [ ] Waf — multi-language
- [ ] Pants — multi-language
- [ ] Nix — multi-language build and environment integration (keep responsibilities separate)
- [ ] LuaRocks — Lua
- [ ] Alire — Ada, SPARK
- [ ] Composer — PHP
- [ ] Bundler / Rake — Ruby
- [ ] Mill / sbt — Scala

## P1 — Automatic execution environments and containers

- [ ] PRoot — detect configured root filesystem and run native build tools without root privileges.
- [ ] Docker — detect project container configuration and execute the pipeline in the selected container.
- [ ] Podman — equivalent container execution, including rootless operation.
- [ ] Define automatic detection, explicit overrides and precedence relative to native execution and Pixi; handle ambiguous configurations explicitly.
- [ ] Preserve working directory, source and output mounts, cache paths, permissions, environment variables, exit codes and live stdin/stdout/stderr.
- [ ] Define container/image lifecycle and reuse; do not silently select arbitrary images or privileged execution.
- [ ] Add Rust integration tests for detection, execution, failure propagation and host/container path mapping.

Keep execution environments independent of build systems and version control. PRoot is not a security sandbox.

## P1 — Automatic build stub generation

- [ ] Meson — generate a minimal `meson.build` with appropriate language, sources and targets.
- [ ] CMake — generate a minimal `CMakeLists.txt` with appropriate language, sources and targets.
- [ ] Buck2 — generate minimal project configuration and build targets, with explicit toolchain/prelude requirements.
- [ ] Cargo — delegate initialization to native `cargo init` (library or binary as appropriate).
- [ ] Detect existing source languages and project layout; allow explicit build-system, language and target-type selection.
- [ ] Define an explicit initialization mode and preview; never overwrite existing build files or source code silently.
- [ ] Keep stub generation deterministic and implemented in Rust, without LLM or Python dependencies.
- [ ] Verify generated stubs using the native configure/build/test pipeline with Rust integration tests and checked-in fixtures.

## Acceptance criteria for each integration

- [ ] Reliable project and workspace detection, explicit system override and documented precedence.
- [ ] Native setup, build, lint and test commands where supported; report unavailable phases explicitly rather than inventing commands.
- [ ] Respect native output directories, workspace configuration and caches; reject unsupported isolation overrides.
- [ ] Preserve arguments, execution environment, live stdout/stderr and structured results.
- [ ] Avoid redundant build invocations where the native tool permits it.
- [ ] Add Rust integration tests and version-controlled fixtures covering successful execution and failures; document required external tools.
- [ ] Document CLI and library behavior.

For Buck2 and Bazel, require an appropriate target selection instead of blindly building an entire monorepo. Delegate remote execution, scheduling and caching to the native build system; do not implement a distributed build engine in build-wrapper.

## Version control (separate from build systems)

- [ ] Evaluate Sapling support.

## Next milestone — Structured build diagnostics and aiagents integration

After expanding build-system, language, environment and initialization support, implement a deterministic diagnostic layer for every supported profile before publication.

### Unified JSON diagnostics

- [ ] Extend the existing `--json` stage report with a versioned, language-independent diagnostic schema; preserve existing stage results and raw stdout/stderr.
- [ ] Prefer native machine-readable compiler, linker, linter and test output where supported (e.g. Cargo/rustc, GCC/Clang for C/C++); implement tool-specific parsers for textual output where necessary.
- [ ] Cover setup, build, lint and test failures across all supported build systems and languages, including nested tools, not just Rust.
- [ ] Normalize severity, diagnostic code, message, tool, stage, target, file, line/column ranges, related locations, notes and suggested fixes when available.
- [ ] Preserve provenance and distinguish native structured diagnostics, parsed text and unparsed output. Never fabricate missing locations or silently discard unknown errors.
- [ ] Resolve workspace-relative paths and map container/PRoot paths back to host files; handle generated files, external dependencies and remote build diagnostics.
- [ ] Keep normal CLI live output unchanged; JSON mode emits a valid structured report even on failure. Expose equivalent Rust library types.

### Deterministic failure pre-analysis

- [ ] Identify and group likely root diagnostics, secondary/cascading errors and affected targets without claiming certainty where evidence is incomplete.
- [ ] Produce a ranked, deduplicated list of files aiagents should load to analyze and repair each failure, with reasons, source evidence, relevant ranges and confidence/uncertainty.
- [ ] Use diagnostic locations, include/import chains, compiler dependency information, compilation databases, build manifests, linker inputs and test locations where available.
- [ ] Include relevant headers, definitions, declarations, build configuration and dependency manifests, not only the file reporting the error.
- [ ] Distinguish files to inspect from possible edit candidates; flag generated, external, missing or unmappable files. Bound context size and report unresolved dependencies.
- [ ] Keep pre-analysis deterministic and implemented in Rust; no LLM calls, automatic edits or repair attempts in build-wrapper. aiagents owns semantic diagnosis and repair decisions.
- [ ] Integrate the normalized report and file-selection hints into aiagents through the Rust API and/or JSON contract.
- [ ] Add checked-in success/failure fixtures and Rust regression tests per toolchain, including C/C++ compiler and linker errors, Rust errors, lint/test failures, malformed diagnostics and container path mapping. Verify actual file-selection quality against expected evidence.

## P1 — Execution controls and developer workflow

- [ ] Select individual stages (`--build`, `--lint`, `--test`) or combinations; support explicit stage exclusions such as `--no-lint`. Preserve the default pipeline, document prerequisite handling, and compose with update and clipboard capture.
- [ ] Clean and rebuild (`--clean`, `--rebuild`) using native commands; protect shared workspace output directories, external caches and unrelated projects from deletion.
- [ ] Build plan / dry run (`--plan`, including `--json`): report detected systems, environment, paths, commands and stage decisions without executing build/update commands or mutating the project; distinguish necessary read-only metadata probes.
- [ ] Timeouts and process control: per-stage and overall limits, Ctrl+C forwarding, child-process cleanup, container/remote cancellation where supported, and distinct timeout/cancellation/failure statuses.
- [ ] Toolchain diagnostics (`--doctor`, including JSON): check required and optional tools, versions, configuration, environment and runtime availability; distinguish missing infrastructure from source failures.
- [ ] Unified debug/release profiles and job limits (`--debug`, `--release`, `--jobs N`), mapped to documented native semantics; reject unsupported options and handle reconfiguration safely.
- [ ] Add Rust regression and integration tests for these controls, including failures, shared workspaces and environment wrappers.

## P2 — Build history and incremental orchestration

- [ ] Build history (`--history`, `--last`): persist versioned reports with project, revision, configuration, environment and duration; define retention, storage and sensitive-output handling.
- [ ] Diagnostic comparison (`--diff`): stable diagnostic identities, new/resolved/persistent errors and warnings, timing differences and explicit uncertainty when runs are not comparable; expose results to aiagents.
- [ ] Changed-project selection (`--recursive --changed`): use version-control changes and dependency information to include affected downstream projects; handle untracked files, configuration changes and unknown dependencies conservatively.
- [ ] Parallel recursive builds: bounded concurrency, dependency ordering, shared workspace/output/cache awareness, cancellation and deterministic aggregate reports; delegate native parallelism to each build system.

## P3 — Agent interoperability

- [ ] Evaluate an MCP interface exposing build plans, execution, diagnostics and history through the existing Rust API, with explicit execution permissions and cancellation. Keep LLM reasoning and source repair outside build-wrapper.

## Publication milestone

- [ ] Complete the planned build-system/language, environment and stub-generation scope, or explicitly document deferred integrations.
- [ ] Complete structured diagnostics and deterministic pre-analysis; validate end-to-end handoff to aiagents on representative multi-language projects.
- [ ] Stabilize and document the public Rust API, CLI and versioned JSON schema.
- [ ] Validate supported toolchains with real integration tests, document limitations and installation requirements, and prepare crates.io release metadata and examples.
- [ ] Publish only after explicit release approval.

