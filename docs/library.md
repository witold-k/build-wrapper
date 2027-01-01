# Rust library integration

[Back to README](../README.md) · [Architecture](architecture.md)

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
