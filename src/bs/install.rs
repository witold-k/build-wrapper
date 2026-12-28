// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::{BuildCommands, BuildConfig, BuildSystem, CommandSpec};

pub(crate) fn release_install(
    system: BuildSystem,
    config: &BuildConfig,
    commands: &mut BuildCommands,
) -> Result<CommandSpec, String> {
    let target = config.project_dir.join(&config.target_dir);
    let target_arg = target.to_str().ok_or("target path is not UTF-8")?;
    system
        .backend()
        .release_install(config, &target, target_arg, commands)
        .ok_or_else(|| format!("--install is not supported for {system:?}"))
}
