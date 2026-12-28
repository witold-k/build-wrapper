// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

pub(super) fn usage() -> &'static str {
    r#"build-wrapper - Build, lint and test projects

USAGE:
    build-wrapper [OPTIONS]
    build-wrapper -r [DIR] [OPTIONS]

OPTIONS:
    -h, --help
        Show this help message.

    --project DIR
        Project directory (default: current directory).

    -r, --recursive [DIR]
        Discover and validate projects recursively.
        Defaults to the current directory when DIR is omitted.
        Continue processing other projects after a failure.

    --system SYSTEM
        Override automatic build-system detection.
        Supported: bitbake, cargo, cmake, conan, just, lake, lean, make, maven, meson.

    --update [REMOTE]
        Update the current working copy before setup/build/lint/test.
        Uses its native VC executable; optional remote overrides the default.

    --latest
        Fetch all Git remotes, switch to the newest remote branch, then build.
        Requires clean tracked files; existing branches are fast-forwarded only.

    --vc-system SYSTEM
        Override VC detection for --update: git, svn, mercurial, bazaar, pijul.

    --cb
        Copy the current multiplexer pane and full scrollback to the clipboard.
        Alone: copy only. With other options: copy after execution, even on failure.

    --mux-system SYSTEM
        Override --cb detection: tmux, zellij, rmux, psmux.

    --environment MODE
        Execution environment: auto (default), native, or pixi.

    --pixi-env NAME
        Select a named Pixi environment; requires a Pixi manifest.

    --pixi-manifest FILE
        Explicit Pixi manifest (useful for shared workspaces outside the source tree).

    -i, --isolated
        Use $HOME/.products/<project path relative to HOME>.
        Existing isolated directories are selected automatically.
        Supported for Cargo, CMake and Meson.

    --clean
        Clean the selected output directory and exit without building.
        Can be combined with --isolated or --target.

    --mrproper
        DESTRUCTIVE: clean build outputs and reset the entire Git repository,
        including ignored/untracked files and recursive submodules.

    --target DIR
        Override the build target directory.
        Defaults to the selected build system's conventional directory.

    --commands FILE.json
        Replace the detected build commands with a JSON BuildCommands file.

    --setup MODE
        Control the setup stage: auto (default), always, or never.

    --no-setup
        Skip the setup stage; equivalent to --setup never.

    --configure-arg ARG
        Append an argument to CMake, Meson or Conan setup.
        For Conan, shared arguments also reach the build and export-pkg commands.
        May be specified multiple times.

    --recipe RECIPE
        BitBake recipe or image; repeat for multiple targets.

    --test-task TASK
        Optional BitBake task to execute after a successful build.

    --force
        Ignore any successful validation receipt and execute the full pipeline.

    --install
        Validate in release mode and install on success without a separate redundant build.
        Supported: Cargo, CMake, Meson, Conan.

    --configure
        Run setup (including Conan preparation for Meson projects), without building.
        Use --configure -- ARGS... to forward additional setup arguments.

    --erroronly
        Discard child stdout; keep stderr and stage status. With --json, retain the report.

    --debug
        Show detailed validation-cache diagnostics on stderr.

    --json
        Emit a JSON report instead of human-readable output.
        Recursive mode emits one aggregate report.

RECURSIVE MODE:
    Supports --isolated, --force, --setup, --no-setup, --environment, --pixi-env, --debug and --json.
    Single-project overrides and --configure are not supported.
    Skips .products, .git, .lake, .pixi, target, build, node_modules,
    .build-wrapper-cache and directory symlinks.

EXAMPLES:
    build-wrapper
    build-wrapper --project ./my-project
    build-wrapper --update github
    build-wrapper --cb
    build-wrapper --cb --mux-system rmux
    build-wrapper --system cmake --setup always
    build-wrapper --configure -- -DCMAKE_BUILD_TYPE=Release
    build-wrapper -r
    build-wrapper --recursive ./projects --json

EXIT CODES:
    0    All requested stages succeeded.
    1    Validation failed in at least one project.
    2    Configuration or discovery error (including no projects found).

Commands are executed directly, never through a shell.
"#
}

pub(super) fn take_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("missing value for {flag}"))
}
