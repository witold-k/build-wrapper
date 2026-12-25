// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Deterministic build, lint and test execution.
//!
//! The library does not access LLMs, modify source files, or run a shell.
//! Callers decide whether and how to repair failed builds.

pub mod blt;
pub mod build_system;
pub mod command;
pub mod clipboard;
pub mod mux_system;
pub mod environment;
pub mod process;
pub mod result;
pub mod vc_system;

pub use blt::{BltRunner, BuildError, SetupMode};
pub use build_system::{BuildConfig, BuildSystem};
pub use command::{BuildCommands, CommandSpec, MesonTarget};
pub use environment::{EnvironmentMode, ExecutionEnvironment};
pub use result::{RunReport, Stage, StageResult, StageStatus};
pub use vc_system::VcSystem;
pub use mux_system::MuxSystem;
