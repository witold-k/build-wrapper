// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Deterministic build, lint and test execution.
//!
//! The library does not access LLMs, modify source files, or run a shell.
//! Callers decide whether and how to repair failed builds.

pub mod bs;
pub mod cli;

pub mod diagnostics;
pub mod process;
pub mod progress;
pub mod result;

// Retain the former root module paths for existing library users.
pub use bs::{blt, build_system, cache, clean, command, environment, hash};
pub use cli::mux::{clipboard, mux_system};
pub use cli::vc::{git_latest, git_mrproper, vc_system};
pub use cli::{mux, vc};

pub use blt::{BltRunner, BuildError, SetupMode};
pub use build_system::{BuildConfig, BuildSystem};
pub use command::{BuildCommands, CommandSpec, MesonTarget};
pub use environment::{
    ContainerEngine, ContainerEnvironment, EnvironmentMode, ExecutionEnvironment,
};
pub use mux_system::MuxSystem;
pub use result::{RunReport, Stage, StageResult, StageStatus};
pub use vc_system::VcSystem;
