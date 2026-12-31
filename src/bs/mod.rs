// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

pub mod blt;
pub mod build_system;
pub mod cache;
pub mod clean;
pub mod command;
pub mod environment;
pub mod hash;

pub(crate) mod autotools;
mod backend;
mod bitbake;
mod cargo;
mod cmake;
pub(crate) mod conan;
mod just;
mod lake;
pub(crate) mod make;
mod maven;
mod meson;
pub(crate) mod meson_relocation;
mod pixi_relocation;

pub(crate) mod install;
pub(crate) mod project;
