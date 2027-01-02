// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::process::OutputMode;
use super::report_format::ReportFormat;
use crate::{BuildSystem, EnvironmentMode, SetupMode};
use std::path::PathBuf;

pub(super) fn usage() -> &'static str {
    concat!(
        "build-wrapper ",
        env!("CARGO_PKG_VERSION"),
        " - Build, lint and test projects\n",
        "Copyright (c) 2026 ",
        env!("CARGO_PKG_AUTHORS"),
        "\nLicense: ",
        env!("CARGO_PKG_LICENSE"),
        "\n\n",
        r#"USAGE:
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
        Supported: autotools, bitbake, cargo, cmake, conan, go, golang, just, lake, lean, make, maven, meson.

    --update [REMOTE]
        Update the current working copy before setup/build/lint/test.
        Uses its native VC executable; optional remote overrides the default.

    --latest
        Fetch Git remotes, switch to newer branches as they arrive, then build the newest.
        Requires clean tracked files; existing branches are fast-forwarded only.

    --vc-system SYSTEM
        Override VC detection for --update: git, svn, mercurial, bazaar, pijul.

    --cb
        Run the requested build/operation, then copy the entire multiplexer
        pane and scrollback, even on failure. Uses the normal validation cache.

    --cb-only
        Copy the current multiplexer pane and full scrollback without building.
        May be combined with --mux-system, --json/--lua/--xml or --debug.

    --mux-system SYSTEM
        Override clipboard detection for --cb or --cb-only: tmux, zellij, rmux, psmux.

    --environment MODE
        Execution environment: auto (default), native, pixi, docker, or podman.

    --container NAME
        Execute in an existing running Docker or Podman container.

    --image IMAGE
        Create and start a temporary container from an existing local image.
        Automatically bind the project 1:1 and use the host UID:GID.

    --map-source
        Require host-identical bind mounts, UID/GID and source ownership/mode.
        Automatic with --image; verify existing mappings with --container.

    -i,FLAG [VALUE], --i,FLAG [VALUE]
        Forward a short/long container creation option (requires --image).
        Example: -i,v /tmp:/tmp --i,env HOME=/tmp

    --pixi-env NAME
        Select a named Pixi environment; requires a Pixi manifest.

    --pixi-manifest FILE
        Explicit Pixi manifest (useful for shared workspaces outside the source tree).

    -i, --isolated
        Use $HOME/.products/<project path relative to HOME>.
        Existing isolated directories are selected automatically.
        Supported for Autotools, Cargo, CMake and Meson.

    --clean
        Clean the selected output directory and exit without building.
        Can be combined with --isolated or --target for relocatable backends.
        Go uses native clean without deleting a target directory.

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
        Append a setup argument to Autotools, CMake, Meson or Conan,
        or a Make argument (also applied to its tests and install).
        For Conan, shared arguments also reach the build and export-pkg commands.
        May be specified multiple times.

    --recipe RECIPE
        BitBake recipe or image; repeat for multiple targets.

    --test
        Run only the test command, bypassing cached validation. Use an existing
        build directory for CTest, Meson and Conan.

    --test-task TASK
        Optional BitBake task to execute after a successful build.

    --force
        Ignore any successful validation receipt and execute the full pipeline.

    --no-cache
        Execute the pipeline without validation fingerprinting or saving a receipt.
        Previous selected receipts are invalidated; native incremental builds remain enabled.

    --install
        Validate in release mode and install on success without a separate redundant build.
        Supported: Autotools, Cargo, CMake, Meson, Conan, Go, Make.
        Autotools/Make install into the selected build directory's stage/ via DESTDIR.
        Go uses native go install and its own output placement and caching.

    --configure
        Run setup (including Conan preparation for Meson projects), without building.
        Use --configure -- ARGS... to forward additional setup arguments.

    --erroronly
        Discard child stdout; keep stderr and stage status. With --json, --lua or --xml, retain the report.

    --debug
        Show detailed validation-cache diagnostics (in the structured report debug field).

    --json
        Emit only one JSON document, including errors and optional debug output.
        Recursive mode emits one aggregate report.

    --lua
        Emit a single loadable Lua chunk returning the same report table.
        Mutually exclusive with --json and --xml.

    --xml
        Emit a single XML document with the same report fields.
        Mutually exclusive with --json and --lua.

RECURSIVE MODE:
    Supports --test, --isolated, --force, --no-cache, --setup, --no-setup, --environment, --pixi-env, --container, --image, --map-source, --i,FLAG, --debug and --json/--lua/--xml.
    Single-project overrides and --configure are not supported.
    Skips .products, .git, .lake, .pixi, target, build, node_modules,
    .build-wrapper-cache and directory symlinks.

EXAMPLES:
    build-wrapper
    build-wrapper --project ./my-project
    build-wrapper --update github
    build-wrapper --cb
    build-wrapper --cb --mux-system rmux
    build-wrapper --cb-only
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
    )
}

fn take_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("missing value for {flag}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClipboardMode {
    Off,
    AfterExecution,
    Only,
}

/// Parsed invocation, independent of filesystem discovery or subprocess execution.
pub(super) struct Options {
    pub(super) project: PathBuf,
    pub(super) system_name: Option<String>,
    pub(super) vc_system_name: Option<String>,
    pub(super) mux_system_name: Option<String>,
    pub(super) clipboard: ClipboardMode,
    pub(super) update: Option<Option<String>>,
    pub(super) latest: bool,
    pub(super) target: Option<PathBuf>,
    pub(super) command_file: Option<PathBuf>,
    pub(super) setup_mode: SetupMode,
    pub(super) environment_mode: EnvironmentMode,
    pub(super) pixi_env: Option<String>,
    pub(super) pixi_manifest: Option<PathBuf>,
    pub(super) container: Option<String>,
    pub(super) image: Option<String>,
    pub(super) image_args: Vec<String>,
    pub(super) map_source: bool,
    pub(super) config_args: Vec<String>,
    pub(super) build_targets: Vec<String>,
    pub(super) test_task: Option<String>,
    pub(super) test_only: bool,
    pub(super) configure_only: bool,
    pub(super) install: bool,
    pub(super) cache_policy: super::cache_control::CachePolicy,
    pub(super) clean: bool,
    pub(super) mrproper: bool,
    pub(super) output_mode: OutputMode,
    pub(super) report_format: Option<ReportFormat>,
    pub(super) debug: bool,
    pub(super) recursive: Option<PathBuf>,
    pub(super) isolated: bool,
    pub(super) project_explicit: bool,
}

impl Options {
    pub(super) fn parse(args: impl IntoIterator<Item = String>) -> Result<Option<Self>, String> {
        let mut project = PathBuf::from(".");
        let mut system_name = None;
        let mut vc_system_name = None;
        let mut mux_system_name = None;
        let mut clipboard = ClipboardMode::Off;
        let mut copy_only_conflict = false;
        let mut update: Option<Option<String>> = None;
        let mut latest = false;
        let mut target = None;
        let mut command_file = None;
        let mut setup_mode = SetupMode::Auto;
        let mut environment_mode = EnvironmentMode::Auto;
        let mut pixi_env = None;
        let mut pixi_manifest: Option<PathBuf> = None;
        let mut container = None;
        let mut image = None;
        let mut image_args = Vec::new();
        let mut map_source = false;
        let mut config_args = Vec::new();
        let mut build_targets = Vec::new();
        let mut test_task = None;
        let mut test_only = false;
        let mut configure_only = false;
        let mut install = false;
        let mut force = false;
        let mut no_cache = false;
        let mut clean = false;
        let mut mrproper = false;
        let mut report_format = None;
        let mut debug = false;
        let mut error_only = false;
        let mut recursive = None;
        let mut isolated = false;
        let mut project_explicit = false;
        let mut args = args.into_iter().peekable();
        while let Some(arg) = args.next() {
            if !matches!(
                arg.as_str(),
                "--cb-only" | "--mux-system" | "--json" | "--lua" | "--xml" | "--debug" | "--help" | "-h"
            ) {
                copy_only_conflict = true;
            }
            match arg.as_str() {
                "--cb" | "--cb-only" => {
                    if clipboard != ClipboardMode::Off {
                        return Err("--cb and --cb-only cannot be repeated or combined".into());
                    }
                    clipboard = if arg == "--cb" {
                        ClipboardMode::AfterExecution
                    } else {
                        ClipboardMode::Only
                    };
                }
                "--mux-system" => mux_system_name = Some(take_value(&mut args, &arg)?),
                "--project" => {
                    project_explicit = true;
                    project = PathBuf::from(take_value(&mut args, &arg)?);
                }
                "-r" | "--recursive" => {
                    if recursive.is_some() {
                        return Err("duplicate recursive option".to_owned());
                    }
                    recursive = Some(if args.peek().is_some_and(|s| !s.starts_with('-')) {
                        PathBuf::from(args.next().unwrap())
                    } else {
                        PathBuf::from(".")
                    });
                }
                "-i" | "--isolated" => isolated = true,
                "--system" => system_name = Some(take_value(&mut args, &arg)?),
                "--vc-system" => vc_system_name = Some(take_value(&mut args, &arg)?),
                "--latest" => latest = true,
                "--update" => {
                    if update.is_some() {
                        return Err("duplicate --update option".into());
                    }
                    update = Some(if args.peek().is_some_and(|s| !s.starts_with('-')) {
                        args.next()
                    } else {
                        None
                    });
                }
                flag if flag.starts_with("--update=") => {
                    if update.is_some() {
                        return Err("duplicate --update option".into());
                    }
                    update = Some(Some(flag["--update=".len()..].to_owned()));
                }
                "--target" => target = Some(PathBuf::from(take_value(&mut args, &arg)?)),
                "--commands" => command_file = Some(PathBuf::from(take_value(&mut args, &arg)?)),
                "--environment" => {
                    environment_mode = match take_value(&mut args, &arg)?.as_str() {
                        "auto" => EnvironmentMode::Auto,
                        "native" => EnvironmentMode::Native,
                        "pixi" => EnvironmentMode::Pixi,
                        "docker" => EnvironmentMode::Docker,
                        "podman" => EnvironmentMode::Podman,
                        value => return Err(format!("invalid environment mode: {value}")),
                    }
                }
                "--container" => container = Some(take_value(&mut args, &arg)?),
                "--image" => image = Some(take_value(&mut args, &arg)?),
                flag if flag.starts_with("-i,") || flag.starts_with("--i,") => {
                    let (prefix, raw) = if let Some(raw) = flag.strip_prefix("--i,") {
                        ("--", raw)
                    } else {
                        ("-", flag.strip_prefix("-i,").unwrap())
                    };
                    let (name, inline) = raw.split_once('=').map_or((raw, None), |(n, v)| (n, Some(v)));
                    let native = format!("{prefix}{name}");
                    if (prefix == "-" && name.starts_with('-'))
                        || !crate::bs::environment::container::valid_creation_flag(&native) {
                        return Err(format!("invalid container option: {flag}"));
                    }
                    if crate::bs::environment::container::managed_option(&native) {
                        return Err(format!("container option {native} is managed by build-wrapper"));
                    }
                    let value = inline.map(str::to_owned).or_else(|| {
                        if args.peek().is_some_and(|s| !s.starts_with('-')) {
                            args.next()
                        } else {
                            None
                        }
                    });
                    image_args.push(match value {
                        Some(value) => format!("{native}={value}"),
                        None => native,
                    });
                }
                "--map-source" => map_source = true,
                "--pixi-env" => pixi_env = Some(take_value(&mut args, &arg)?),
                "--pixi-manifest" => {
                    pixi_manifest = Some(PathBuf::from(take_value(&mut args, &arg)?))
                }
                "--no-setup" => setup_mode = SetupMode::Never,
                "--setup" => {
                    setup_mode = match take_value(&mut args, &arg)?.as_str() {
                        "auto" => SetupMode::Auto,
                        "always" => SetupMode::Always,
                        "never" => SetupMode::Never,
                        value => return Err(format!("invalid setup mode: {value}")),
                    }
                }
                "--recipe" => build_targets.push(take_value(&mut args, &arg)?),
                "--test-task" => test_task = Some(take_value(&mut args, &arg)?),
                "--configure-arg" => config_args.push(take_value(&mut args, &arg)?),
                "--test" => test_only = true,
                "--configure" => configure_only = true,
                "--install" => install = true,
                "--force" => force = true,
                "--no-cache" => no_cache = true,
                "--clean" => clean = true,
                "--mrproper" => mrproper = true,
                "--" if configure_only => {
                    config_args.extend(args);
                    break;
                }
                "--json" | "--lua" | "--xml" => {
                    let selected = ReportFormat::from_flag(&arg).expect("recognized format");
                    if report_format.is_some_and(|format| format != selected) {
                        return Err("select only one report format: --json, --lua or --xml".into());
                    }
                    report_format = Some(selected);
                }
                "--debug" => debug = true,
                "--erroronly" => error_only = true,
                "--help" | "-h" => return Ok(None),
                _ => return Err(format!("unknown argument: {arg}\n{}", usage())),
            }
        }
        if clipboard == ClipboardMode::Only && copy_only_conflict {
            return Err("--cb-only copies without building; only --mux-system, --json/--lua/--xml and --debug can be combined with it".into());
        }
        let output_mode = OutputMode::from_flags(report_format.is_some(), error_only);
        force |= setup_mode == SetupMode::Always;
        if test_only
            && (configure_only || install || clean || mrproper || update.is_some() || latest
                || setup_mode == SetupMode::Always || !config_args.is_empty())
        {
            return Err("--test cannot be combined with configuration, installation, cleaning or updates".into());
        }
        if (clean || mrproper)
            && (configure_only
                || install
                || force
                || no_cache
                || recursive.is_some()
                || command_file.is_some()
                || update.is_some()
                || latest
                || setup_mode != SetupMode::Auto
                || !config_args.is_empty()
                || test_task.is_some())
        {
            return Err("--clean and --mrproper are standalone operations; they cannot be combined with build, configure, update or recursive options".into());
        }
        if clean && mrproper {
            return Err("--mrproper already includes --clean".into());
        }
        if install
            && (configure_only
                || recursive.is_some()
                || command_file.is_some()
                || setup_mode == SetupMode::Never)
        {
            return Err("--install requires a full built-in single-project pipeline".into());
        }
        if isolated && (target.is_some() || command_file.is_some()) {
            return Err("--isolated conflicts with --target and --commands".to_owned());
        }
        if environment_mode == EnvironmentMode::Native
            && (pixi_env.is_some() || pixi_manifest.is_some())
        {
            return Err("--pixi-env and --pixi-manifest conflict with --environment native".into());
        }
        if environment_mode.container_engine().is_some() {
            if container.is_some() == image.is_some() {
                return Err("--environment docker/podman requires exactly one of --container NAME or --image IMAGE".into());
            }
            if image.is_none() && !image_args.is_empty() {
                return Err("container creation options require --image".into());
            }
            if pixi_env.is_some() || pixi_manifest.is_some() {
                return Err("Pixi options conflict with container environments".into());
            }
        } else if container.is_some() || image.is_some() || map_source || !image_args.is_empty() {
            return Err(
                "--container, --image, --map-source and container creation options require --environment docker or podman".into(),
            );
        }
        if latest
            && (update.is_some()
                || configure_only
                || recursive.is_some()
                || vc_system_name.is_some())
        {
            return Err("--latest is Git-only and conflicts with --update, --configure, --recursive and --vc-system".into());
        }
        if update.is_none() && vc_system_name.is_some() {
            return Err("--vc-system requires --update".into());
        }
        if update.is_some() && (configure_only || recursive.is_some()) {
            return Err("--update runs the full build pipeline and cannot be combined with --configure or --recursive".into());
        }
        Ok(Some(Self {
            project,
            system_name,
            vc_system_name,
            mux_system_name,
            clipboard,
            update,
            latest,
            target,
            command_file,
            setup_mode,
            environment_mode,
            pixi_env,
            pixi_manifest,
            container,
            image,
            image_args,
            map_source,
            config_args,
            build_targets,
            test_task,
            test_only,
            configure_only,
            install,
            cache_policy: super::cache_control::CachePolicy::from_flags(force, no_cache),
            clean,
            mrproper,
            output_mode,
            report_format,
            debug,
            recursive,
            isolated,
            project_explicit,
        }))
    }

    pub(super) fn structured(&self) -> bool {
        !self.output_mode.is_live()
    }

    pub(super) fn validate_recursive(&self) -> Result<(), String> {
        if self.project_explicit
            || self.system_name.is_some()
            || self.target.is_some()
            || self.command_file.is_some()
            || self.configure_only
            || !self.config_args.is_empty()
            || !self.build_targets.is_empty()
            || self.test_task.is_some()
        {
            return Err("--recursive supports automatic detection, --test, --isolated, --force, --no-cache, --setup, --environment, --pixi-env, --container, --image, --map-source, --i,FLAG, --erroronly and --json/--lua/--xml only".to_owned());
        }
        Ok(())
    }

    pub(super) fn validate_single(&self) -> Result<(), String> {
        if self.configure_only && self.setup_mode == SetupMode::Never {
            return Err("--configure conflicts with --setup never".to_owned());
        }
        // Validate incompatible command-line options before mutating a working copy.
        if self.command_file.is_some() {
            if !self.config_args.is_empty() {
                return Err("--configure-arg cannot be combined with --commands".into());
            }
            if !self.build_targets.is_empty() || self.test_task.is_some() {
                return Err("--recipe and --test-task cannot be combined with --commands".into());
            }
        }
        if let Some(name) = self.system_name.as_deref()
            && BuildSystem::parse(name).is_none()
        {
            return Err(format!("unsupported build system: {name}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Options>, String> {
        Options::parse(args.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn help_includes_package_version_and_short_circuits_execution() {
        assert!(usage().starts_with(concat!("build-wrapper ", env!("CARGO_PKG_VERSION"))));
        assert!(parse(&["--update", "--help"]).unwrap().is_none());
        assert!(parse(&["-h"]).unwrap().is_none());
    }

    #[test]
    fn clipboard_mode_is_explicit_and_never_implicitly_skips_build() {
        assert_eq!(parse(&[]).unwrap().unwrap().clipboard, ClipboardMode::Off);
        assert_eq!(
            parse(&["--cb"]).unwrap().unwrap().clipboard,
            ClipboardMode::AfterExecution
        );
        assert_eq!(
            parse(&["--cb", "--mux-system", "tmux"])
                .unwrap()
                .unwrap()
                .clipboard,
            ClipboardMode::AfterExecution
        );
        assert_eq!(
            parse(&["--cb-only", "--json"]).unwrap().unwrap().clipboard,
            ClipboardMode::Only
        );
        for flags in [
            &["--cb", "--cb"][..],
            &["--cb", "--cb-only"],
            &["--cb-only", "--cb-only"],
            &["--cb-only", "--force"],
            &["--install", "--cb-only"],
            &["--project", "src", "--cb-only"],
        ] {
            assert!(parse(flags).is_err(), "{flags:?}");
        }
    }

    #[test]
    fn parses_configure_arguments_and_output_mode_without_execution() {
        let options = parse(&["--configure", "--json", "--erroronly", "--", "-Dname=value"])
            .unwrap()
            .unwrap();
        assert_eq!(options.config_args, ["-Dname=value"]);
        assert_eq!(options.output_mode, OutputMode::CaptureErrors);
        assert!(options.configure_only);
    }

    #[test]
    fn test_only_rejects_conflicting_actions() {
        for flag in ["--install", "--configure", "--clean", "--mrproper", "--update", "--latest"] {
            assert!(parse(&["--test", flag]).is_err(), "{flag}");
        }
        assert!(parse(&["--test", "--setup", "always"]).is_err());
        assert!(parse(&["--test", "--recursive"]).unwrap().unwrap().test_only);
    }

    #[test]
    fn setup_always_implies_force_and_recursive_validation_is_separate() {
        let options = parse(&["--setup", "always", "--recursive", "--target", "output"])
            .unwrap()
            .unwrap();
        assert_eq!(options.cache_policy, super::super::cache_control::CachePolicy::Refresh);
        assert!(options.validate_recursive().is_err());
    }
}
