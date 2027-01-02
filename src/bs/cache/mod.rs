// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! CLI validation receipts: orchestration of the same successful pipeline with matching inputs, output inventory and installation.

mod backends;
mod environment;
mod fingerprint;
mod installation;
mod inventory;
mod outputs;
mod receipt;

pub use receipt::{invalidate, invalidate_target};

use self::backends::make::make_ignored_files;
use self::environment::probe;
use self::fingerprint::InputDetails;
use self::outputs::normalize_output;
use self::receipt::{
    Receipt, SAMPLES, SCHEMA, atomic_write, load_samples, open_cache, receipt_wrapper,
    remove_legacy_cache, wrapper_identity,
};
use crate::hash::SampleCache;
use crate::{
    BltRunner, BuildSystem, ExecutionEnvironment, RunReport, Stage, StageResult, StageStatus,
};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::panic::RefUnwindSafe;
use std::path::{Path, PathBuf};
use std::time::Instant;

const CACHE_DIR: &str = ".build-wrapper-cache";

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

/// Transient diagnostic detail; never included in a receipt or fingerprint.
#[derive(Clone, Copy)]
struct CacheDiagnostics<'a> {
    enabled: bool,
    observer: &'a (dyn Fn(std::fmt::Arguments<'_>) + Sync + RefUnwindSafe),
}

impl CacheDiagnostics<'_> {
    fn emit(&self, message: std::fmt::Arguments<'_>) {
        (self.observer)(message);
    }

    fn timing(&self, start: Instant, message: std::fmt::Arguments<'_>) {
        if self.enabled {
            self.emit(format_args!(
                "Cache: {message} ({} ms)",
                start.elapsed().as_millis()
            ));
        }
    }
}

/// Bootstrap stages may materialize files/settings before a stable baseline.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputBaseline {
    Immediate,
    ConanBootstrap,
    AutotoolsBootstrap,
}

impl InputBaseline {
    pub(crate) fn ready(self, stage: Stage) -> bool {
        match self {
            Self::Immediate => false,
            Self::ConanBootstrap => !matches!(stage, Stage::ProfileCheck | Stage::ProfileDetect),
            Self::AutotoolsBootstrap => stage != Stage::Prepare,
        }
    }
}

pub struct ValidationCache<'a> {
    runner: &'a BltRunner,
    system: BuildSystem,
    target: PathBuf,
    environment: &'a ExecutionEnvironment,
    state: PathBuf,
    samples: RefCell<SampleCache>,
    input_details: RefCell<Option<InputDetails>>,
    make_ignored_before: BTreeSet<PathBuf>,
    make_outputs: RefCell<BTreeSet<PathBuf>>,
    diagnostics: CacheDiagnostics<'a>,
    _lock: File,
}


impl<'a> ValidationCache<'a> {
    pub fn new(
        runner: &'a BltRunner,
        system: BuildSystem,
        target: &Path,
        environment: &'a ExecutionEnvironment,
    ) -> Fallible<Self> {
        if environment.is_container() {
            return Err("validation receipts are not supported for container environments".into());
        }
        if !system.supports_validation_cache() {
            return Err("validation receipts are not supported for Go; use its native cache".into());
        }
        let target = system.effective_output(&runner.project_dir, target)?;
        let target = normalize_output(&target)?;
        remove_legacy_cache(&runner.project_dir)?;
        let (state, lock) = open_cache(&runner.project_dir, &target)?;
        let make_ignored_before = if system == BuildSystem::Make {
            make_ignored_files(&runner.project_dir, &target)?
        } else {
            BTreeSet::new()
        };
        let make_outputs = if system == BuildSystem::Make
            && fs::symlink_metadata(&state).is_ok_and(|meta| meta.is_file())
        {
            fs::read(&state)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Receipt>(&bytes).ok())
                .filter(|receipt| receipt.schema == SCHEMA)
                .map(|receipt| {
                    receipt
                        .make_outputs
                        .intersection(&make_ignored_before)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        Ok(Self {
            runner,
            system,
            target,
            environment,
            samples: RefCell::new(load_samples(&state)),
            input_details: RefCell::new(None),
            make_ignored_before,
            make_outputs: RefCell::new(make_outputs),
            diagnostics: CacheDiagnostics {
                enabled: false,
                observer: &crate::progress::emit,
            },
            state,
            _lock: lock,
        })
    }
    pub fn with_diagnostics(mut self, enabled: bool) -> Self {
        self.diagnostics.enabled = enabled;
        self
    }
    /// Deliver enabled diagnostic messages to the caller instead of the
    /// default progress formatter. Does not change cache lookup or storage.
    pub fn with_progress_observer(
        mut self,
        observer: &'a (dyn Fn(std::fmt::Arguments<'_>) + Sync + RefUnwindSafe),
    ) -> Self {
        self.diagnostics.observer = observer;
        self
    }

    pub fn clear(&self) -> Fallible<()> {
        match fs::remove_file(&self.state) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
    fn expected_stages(&self) -> Vec<Stage> {
        self.runner
            .stage_commands(false, true)
            .into_iter()
            .map(|(stage, _)| stage)
            .collect()
    }

    pub fn hit(&self) -> Fallible<RunReport> {
        self.check().0
    }

    /// Return the pre-build input fingerprint if lookup already computed it,
    /// so a stale receipt does not require scanning all source files twice.
    pub fn check(&self) -> (Fallible<RunReport>, Option<String>) {
        let mut before = None;
        let result = self.check_inner(&mut before);
        (result, before)
    }

    fn check_inner(&self, before: &mut Option<String>) -> Fallible<RunReport> {
        let metadata = fs::symlink_metadata(&self.state).map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                "no previous validation receipt".to_owned()
            } else {
                format!("cannot read validation receipt: {err}")
            }
        })?;
        if !metadata.is_file() {
            return Err("validation receipt is not a regular file".into());
        }
        let receipt: Receipt = serde_json::from_slice(&fs::read(&self.state)?)?;
        if receipt.schema != SCHEMA {
            return Err("validation receipt schema changed".into());
        }
        if receipt
            .stages
            .iter()
            .map(|(stage, _)| *stage)
            .collect::<Vec<_>>()
            != self.expected_stages()
        {
            return Err("requested pipeline stages changed".into());
        }
        let build_status = if self.runner.install_builds && self.runner.commands.build.is_none() {
            StageStatus::Skipped
        } else {
            StageStatus::Succeeded
        };
        if !receipt.stages.contains(&(Stage::Build, build_status))
            || receipt
                .stages
                .iter()
                .any(|(_, status)| !matches!(status, StageStatus::Succeeded | StageStatus::Skipped))
            || (self.runner.install.is_some()
                && !receipt
                    .stages
                    .contains(&(Stage::Install, StageStatus::Succeeded)))
        {
            return Err("prior validation was incomplete".into());
        }
        let (input, values) = self.inputs()?;
        *before = Some(input.clone());
        if receipt.snapshot.input != input {
            return Err("source, configuration, environment or toolchain changed".into());
        }
        if receipt.wrapper != wrapper_identity()?.digest {
            return Err("wrapper executable changed".into());
        }
        let (snapshot, _) = self.snapshot_with_inputs(input, &values)?;
        if receipt.snapshot.output != snapshot.output {
            return Err("build outputs or dependency inventory changed".into());
        }
        if receipt.snapshot.installed != snapshot.installed {
            return Err("installed artifacts changed".into());
        }
        Ok(RunReport {
            stages: receipt
                .stages
                .into_iter()
                .map(|(stage, status)| StageResult::empty(stage, if status == StageStatus::Succeeded {
                    StageStatus::UpToDate
                } else {
                    StageStatus::Skipped
                }))
                .collect(),
        })
    }
    pub fn input_before(&self) -> Fallible<String> {
        self.inputs().map(|(input, _)| input)
    }

    pub(crate) fn input_baseline(&self) -> InputBaseline {
        if self.runner.profile_check.is_some()
            && (self.system == BuildSystem::Conan || self.runner.prepare.is_some())
        {
            InputBaseline::ConanBootstrap
        } else if self.system == BuildSystem::Autotools && self.runner.prepare.is_some() {
            InputBaseline::AutotoolsBootstrap
        } else {
            InputBaseline::Immediate
        }
    }

    /// Take the authoritative baseline after native bootstrap and before the
    /// first subsequent enabled command. Conan can lazily initialize remotes.
    pub(crate) fn input_after_bootstrap(&self, baseline: InputBaseline) -> Fallible<String> {
        if self.diagnostics.enabled {
            let name = match baseline {
                InputBaseline::ConanBootstrap => "Conan",
                InputBaseline::AutotoolsBootstrap => "Autotools",
                InputBaseline::Immediate => unreachable!("immediate baseline is not deferred"),
            };
            self.diagnostics.emit(format_args!("Cache: Fingerprinting build inputs after {name} bootstrap"));
        }
        if baseline == InputBaseline::ConanBootstrap {
            probe(self.environment, &self.runner.project_dir, "conan", &["remote", "list", "--format=json"])?;
        }
        self.input_before()
    }

    pub fn save(&self, before: Option<&str>, report: &RunReport) -> Fallible<()> {
        if !report.succeeded() {
            return Ok(());
        }
        let previous = self.input_details.borrow_mut().take();
        if self.system == BuildSystem::Make {
            let ignored_after = make_ignored_files(&self.runner.project_dir, &self.target)?;
            let mut outputs = self.make_outputs.borrow_mut();
            outputs.retain(|path| ignored_after.contains(path));
            outputs.extend(ignored_after.difference(&self.make_ignored_before).cloned());
        }
        let (input, values) = self.inputs()?;
        // Never record a result for a different set of source/config inputs
        // than those observed before the build. Reject changed inputs before
        // scanning any output inventories, which cannot make this run cacheable.
        if before != Some(input.as_str()) {
            if let (Some(previous), Some(after)) = (previous, self.input_details.borrow().as_ref()) {
                return Err(format!("inputs changed during execution: {}", previous.changes(after)).into());
            }
            return Err("inputs changed during execution".into());
        }
        let (snapshot, self_binary) = self.snapshot_with_inputs(input, &values)?;
        let self_binary = self_binary.filter(|_| {
            self.system == BuildSystem::Cargo
                && self.runner.install_builds
                && report.stages.iter().any(|stage| {
                    stage.stage == Stage::Install && stage.status == StageStatus::Succeeded
                })
        });
        let wrapper = receipt_wrapper(self_binary.as_deref())?;
        if self.diagnostics.enabled && wrapper != wrapper_identity()?.digest {
            self.diagnostics.emit(format_args!(
                "Cache: Certified self-install replacement executable"
            ));
        }
        let receipt = Receipt {
            schema: SCHEMA,
            wrapper,
            snapshot,
            make_outputs: self.make_outputs.borrow().clone(),
            stages: report
                .stages
                .iter()
                .map(|stage| (stage.stage, stage.status))
                .collect(),
        };
        let started = Instant::now();
        {
            let mut samples = self.samples.borrow_mut();
            samples.prune();
            // The memo is optional; a write failure must not discard a valid receipt.
            if let Err(err) = serde_json::to_vec(&*samples)
                .map_err(Into::into)
                .and_then(|bytes| atomic_write(&self.state.with_file_name(SAMPLES), &bytes))
                && self.diagnostics.enabled
            {
                self.diagnostics.emit(format_args!("Cache: Sample memo not saved: {err}"));
            }
        }
        self.diagnostics.timing(started, format_args!("Sample memo saved"));
        atomic_write(&self.state, &serde_json::to_vec(&receipt)?)
            .map_err(|err| format!("cannot write receipt {}: {err}", self.state.display()).into())
    }
}
