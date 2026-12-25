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
