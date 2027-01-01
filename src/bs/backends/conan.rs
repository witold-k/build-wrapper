// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::{Backend, append_setup_args};
use crate::{
    BltRunner, BuildCommands, BuildConfig, BuildSystem, CommandSpec, ExecutionEnvironment,
};
use std::fs;
use std::path::{Path, PathBuf};

pub(in crate::bs) struct Conan;

impl Backend for Conan {
    fn detect(&self, dir: &Path) -> bool {
        dir.join("conanfile.py").is_file()
    }

    fn default_target_dir(&self) -> &'static str {
        "build"
    }

    fn commands(&self, project: &Path, target: &Path) -> BuildCommands {
        let t = target.to_string_lossy().into_owned();
        let setup = CommandSpec::new("conan").args([
            "install",
            ".",
            "--output-folder",
            &t,
            "--build=missing",
        ]);
        // A text-only recipe describes dependencies, not build logic.
        let build = project.join("conanfile.py").is_file().then(|| {
            CommandSpec::new("conan").args(["build", ".", "--output-folder", &t, "--build=missing"])
        });
        // Conan drives the build, but projects using Meson should
        // expose Meson's tests as a separate BLT stage. Check the
        // generated test inventory after the Conan build completes.
        let test = project.join("meson.build").is_file().then(|| CommandSpec {
            when_meson_tests: Some(target.join("meson/meson-info/intro-tests.json")),
            ..CommandSpec::new("meson").args([
                "test".to_owned(),
                "-C".to_owned(),
                target.join("meson").to_string_lossy().into_owned(),
                "--no-rebuild".to_owned(),
                "--print-errorlogs".to_owned(),
            ])
        });
        BuildCommands {
            setup: Some(setup),
            build,
            test,
            ..Default::default()
        }
    }

    fn append_config_args(&self, commands: &mut BuildCommands, args: &[String]) {
        append_setup_args(commands, args);
        // Conan build resolves dependencies again; shared configuration must
        // reach both invocations, including host and build profiles.
        if let Some(build) = &mut commands.build {
            build.args.extend_from_slice(args);
        }
    }

    fn standalone_test(&self, config: &BuildConfig, _test: Option<CommandSpec>) -> Result<Option<CommandSpec>, String> {
        let test = native_test(&config.project_dir, &config.target_dir)?;
        Ok(Some(if test.program == "ctest" { super::cmake::require_tests(test) } else { test }))
    }

    fn needs_conan_bootstrap(&self, configure_only: bool, _has_prepare: bool) -> bool {
        !configure_only
    }

    fn validate_pipeline(&self, project: &Path) -> Result<(), String> {
        if project.join("conanfile.py").is_file() {
            Ok(())
        } else {
            Err("Conan builds require conanfile.py; for conanfile.txt use --configure or provide a native build via --commands".into())
        }
    }

    fn release_install(
        &self,
        config: &BuildConfig,
        _target: &Path,
        target_arg: &str,
        commands: &mut BuildCommands,
    ) -> Option<CommandSpec> {
        // Export the binaries just built and validated, rather than
        // rebuilding them in the cache with conan create.
        let release = ["-s:h", "build_type=Release"];
        // Conan build already installs dependencies and generates its
        // toolchain. Do not resolve the same graph in a separate setup.
        commands.setup = None;
        commands
            .build
            .as_mut()
            .expect("Conan Python recipe has a build command")
            .args
            .extend(release.map(str::to_owned));
        Some(
            CommandSpec::new("conan")
                .args(["export-pkg", ".", "--output-folder", target_arg])
                .args(config.setup_args.clone())
                .args(release),
        )
    }

    fn clean_command(
        &self,
        project: &Path,
        target: &Path,
        _target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        if !target.join("meson/meson-private/coredata.dat").is_file() {
            return Ok(None);
        }
        let nested = crate::bs::clean::validate_target(project, &target.join("meson"))?;
        let nested = nested.to_str().ok_or("Meson target is not UTF-8")?;
        Ok(Some(
            CommandSpec::new("meson").args(["compile", "-C", nested, "--clean"]),
        ))
    }

    fn clean_needs_configured_dir(&self) -> bool {
        true
    }
}

/// Test an existing native build. Conan's package consumer test requires
/// a package reference and is a separate operation from project tests.
pub(crate) fn native_test(project: &Path, target: &Path) -> Result<CommandSpec, String> {
    let root = project.join(target);
    let mut found = None;
    for dir in [
        root.clone(),
        root.join("meson"),
        root.join("cmake"),
        root.join("build"),
        root.join("build/Release"),
        root.join("build/Debug"),
        root.join("build/RelWithDebInfo"),
        root.join("build/MinSizeRel"),
    ] {
        for (marker, system) in [
            ("meson-info/intro-tests.json", BuildSystem::Meson),
            ("CTestTestfile.cmake", BuildSystem::Cmake),
        ] {
            if dir.join(marker).is_file() {
                if found.is_some() {
                    return Err("multiple Conan test builds; select one with --system cmake or meson and --target DIR".into());
                }
                found = system.commands(project, &dir).test;
            }
        }
    }
    found.ok_or_else(|| {
        "no configured Conan test build; build first or specify --target DIR or --commands FILE".into()
    })
}

pub(in crate::bs) fn has_text_recipe(dir: &Path) -> bool {
    dir.join("conanfile.txt").is_file()
}

pub(crate) fn conan_meson_prepare(
    project: &Path,
    system: BuildSystem,
    target: &Path,
) -> Option<(CommandSpec, PathBuf)> {
    if system != BuildSystem::Meson || !project.join("conanfile.txt").is_file() {
        return None;
    }
    let folder = if target.is_absolute() {
        target.to_path_buf()
    } else {
        project.join(target)
    };
    // Conan's MesonToolchain generator writes the native file to the
    // requested output directory. This uses the same folder for both tools.
    let prepare = BuildSystem::Conan
        .commands(project, target)
        .setup
        .expect("Conan always has an install command");
    Some((prepare, folder.join("conan_meson_native.ini")))
}

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ProjectConfig {
    #[serde(default)]
    conan: ConanConfig,
}

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ConanConfig {
    #[serde(default)]
    local_recipes: Vec<PathBuf>,
}

pub(crate) struct ConanBootstrap {
    check: CommandSpec,
    detect: CommandSpec,
    exports: Vec<CommandSpec>,
}

impl ConanBootstrap {
    pub(crate) fn apply(self, runner: &mut BltRunner) {
        runner.profile_check = Some(self.check);
        runner.profile_detect = Some(self.detect);
        runner.recipe_exports = self.exports;
    }
}

pub(crate) fn conan_bootstrap(
    project: &Path,
    environment: &ExecutionEnvironment,
) -> Result<ConanBootstrap, String> {
    let path = project.join("build-wrapper.toml");
    let config = match fs::read_to_string(&path) {
        Ok(contents) => toml::from_str::<ProjectConfig>(&contents)
            .map_err(|err| format!("invalid {}: {err}", path.display()))?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => ProjectConfig::default(),
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    let mut exports = Vec::new();
    for recipe in config.conan.local_recipes {
        if recipe.is_absolute() || recipe.as_os_str().is_empty() {
            return Err("Conan local_recipes entries must be relative to the project".into());
        }
        let resolved = project
            .join(&recipe)
            .canonicalize()
            .map_err(|err| format!("invalid local Conan recipe {}: {err}", recipe.display()))?;
        if !resolved.starts_with(project) || !resolved.join("conanfile.py").is_file() {
            return Err(format!(
                "local Conan recipe must be a project directory containing conanfile.py: {}",
                recipe.display()
            ));
        }
        let resolved = resolved.to_str().ok_or("local recipe path is not UTF-8")?;
        exports
            .push(environment.wrap_command(CommandSpec::new("conan").args(["export", resolved]))?);
    }
    Ok(ConanBootstrap {
        check: environment.wrap_command(CommandSpec::new("conan").args([
            "profile",
            "list",
            "--format=json",
        ]))?,
        detect: environment.wrap_command(CommandSpec::new("conan").args(["profile", "detect"]))?,
        exports,
    })
}

// Conan 2 returns a JSON list of profile names (some versions wrap it).
pub(crate) fn profile_exists(output: &str) -> Result<bool, String> {
    let value: serde_json::Value =
        serde_json::from_str(output).map_err(|err| format!("invalid Conan profile list: {err}"))?;
    let profiles = value.get("profiles").unwrap_or(&value);
    let profiles: Vec<String> = serde_json::from_value(profiles.clone())
        .map_err(|err| format!("invalid Conan profile list: {err}"))?;
    Ok(profiles.iter().any(|name| name == "default"))
}
