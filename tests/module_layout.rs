// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#[test]
fn old_module_paths_remain_compatible_with_domain_modules() {
    let _: build_wrapper::build_system::BuildSystem =
        build_wrapper::bs::build_system::BuildSystem::Cargo;
    let _: build_wrapper::command::CommandSpec =
        build_wrapper::bs::command::CommandSpec::new("cargo");
    let vc = build_wrapper::cli::vc::vc_system::VcSystem::Git;
    let _: build_wrapper::vc::vc_system::VcSystem = vc;
    let _: build_wrapper::vc_system::VcSystem = vc;
    let _: build_wrapper::VcSystem = vc;
    let mux = None::<build_wrapper::cli::mux::mux_system::MuxSystem>;
    let _: Option<build_wrapper::mux::mux_system::MuxSystem> = mux;
    let _: Option<build_wrapper::mux_system::MuxSystem> = mux;
    let _: Option<build_wrapper::MuxSystem> = mux;
    let _: fn() = build_wrapper::cli::progress::init;
    let _: fn() = build_wrapper::progress::init;
}
