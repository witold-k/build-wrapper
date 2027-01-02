# Development and end-to-end testing

[Back to README](../README.md) · [Architecture](architecture.md)

## Development

The repository uses a `Justfile` to invoke Cargo directly. The default task
formats the Rust sources, builds, runs strict Clippy checks, and executes tests.

```sh
just           # same as just build
just build
just install   # release build and installation into Cargo's bin directory
```

GitHub Actions runs the build, tests and Clippy on pushes to `master`,
`fix/**`, `feature/**`, `refactor/**` and `experiment/**`, including squash
merges and their updated dependency pins.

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
| Go | `go` (native module build, vet, test, install, clean) |
| Verilog/SystemVerilog | `yosys` (synthesis and error diagnostics) |
| Report formats | Python 3, Lua 5.4 and Java 21 (XML parser) |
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
`BUILD_WRAPPER_E2E_REQUIRED=1` is set. CI also sets `GO_E2E_REQUIRED=1`, `YOSYS_E2E_REQUIRED=1` and `REPORT_FORMAT_E2E_REQUIRED=1` to require the real Go, Yosys, Lua and Java XML checks. These tools are test dependencies, not runtime dependencies of the wrapper.

```sh
cargo test --test compiler_backtrace -- --nocapture
cargo test --test go_e2e -- --nocapture
cargo test --test report_formats -- --nocapture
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
