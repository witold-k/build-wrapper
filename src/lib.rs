// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Deterministic build, lint and test execution.
//!
//! The library does not access LLMs, modify source files, or run a shell.
//! Callers decide whether and how to repair failed builds.

pub mod blt;
pub mod build_system;
pub mod cache;
pub mod clean;
pub mod clipboard;
pub mod command;
pub mod environment;
pub mod git_latest;
pub mod git_mrproper;
pub mod hash;
pub mod mux_system;
pub mod process;
pub mod progress;
pub mod result;
pub mod vc_system;

pub use blt::{BltRunner, BuildError, SetupMode};
pub use build_system::{BuildConfig, BuildSystem};
pub use command::{BuildCommands, CommandSpec, MesonTarget};
pub use environment::{EnvironmentMode, ExecutionEnvironment};
pub use mux_system::MuxSystem;
pub use result::{RunReport, Stage, StageResult, StageStatus};
pub use vc_system::VcSystem;
