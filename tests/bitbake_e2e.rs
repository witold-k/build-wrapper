// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#[allow(dead_code)]
mod common;

use build_wrapper::{BltRunner, BuildConfig, BuildSystem, StageStatus};
use common::{Project, assert_build_fails, assert_pass, toolchain};

#[test]
fn bitbake_standalone_end_to_end() {
    if !toolchain("BitBake", &["bitbake"]) {
        return;
    }
    let project = Project::new("bitbake");
    assert_eq!(BuildSystem::detect(&project.0), Some(BuildSystem::Bitbake));
    let mut config = BuildConfig::new(&project.0, ".");
    config.build_targets.push("example".into());
    config.test_task = Some("check".into());

    let run = |config: &BuildConfig| {
        let mut commands = BuildSystem::Bitbake.commands_with_config(config).unwrap();
        for command in [&mut commands.build, &mut commands.test]
            .into_iter()
            .flatten()
        {
            command
                .env
                .insert("BBPATH".into(), project.0.to_string_lossy().into_owned());
        }
        BltRunner::new(&project.0, commands).run().unwrap()
    };
    let report = run(&config);
    assert_pass(&report);
    assert_eq!(report.stages[3].status, StageStatus::Succeeded);
    config.build_targets = vec!["broken-example".into()];
    assert_build_fails(&run(&config));
}
