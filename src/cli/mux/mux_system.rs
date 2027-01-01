// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Capture the active pane (including scrollback) from a terminal multiplexer.
//! Detection is independent of the build system and execution environment.

use crate::CommandSpec;
use std::env;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuxSystem {
    Tmux,
    Zellij,
    Rmux,
    Psmux,
}

impl MuxSystem {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "tmux" => Some(Self::Tmux),
            "zellij" => Some(Self::Zellij),
            "rmux" => Some(Self::Rmux),
            "psmux" | "pmux" => Some(Self::Psmux),
            _ => None,
        }
    }

    /// Detect the active multiplexer, rather than guessing from installed binaries.
    /// psmux exports TMUX as well as PSMUX_SESSION; Zellij can be nested in tmux.
    /// RMUX is tmux compatible and may only expose TMUX: use --mux-system rmux
    /// if its socket path has no recognizable RMUX component.
    pub fn detect() -> Option<Self> {
        Self::detect_with(|key| env::var(key).ok())
    }

    fn detect_with(mut get: impl FnMut(&str) -> Option<String>) -> Option<Self> {
        let present = |value: &Option<String>| value.as_ref().is_some_and(|s| !s.is_empty());
        let psmux = get("PSMUX_SESSION");
        if present(&psmux) {
            return Some(Self::Psmux);
        }
        let zellij = get("ZELLIJ");
        let zellij_session = get("ZELLIJ_SESSION_NAME");
        if present(&zellij) || present(&zellij_session) {
            return Some(Self::Zellij);
        }
        let rmux = get("RMUX_SESSION");
        let rmux_pane = get("RMUX_PANE");
        if present(&rmux) || present(&rmux_pane) {
            return Some(Self::Rmux);
        }
        let tmux = get("TMUX")?;
        if tmux.is_empty() {
            return None;
        }
        // RMUX can expose a tmux-compatible socket. Only classify a recognizable
        // socket prefix, never assume that every TMUX pane belongs to RMUX.
        let socket = tmux.split(',').next().unwrap_or("");
        let is_rmux_socket = Path::new(socket).components().any(|part| {
            let name = part.as_os_str().to_string_lossy();
            name == "rmux" || name.starts_with("rmux-")
        });
        if is_rmux_socket {
            Some(Self::Rmux)
        } else {
            Some(Self::Tmux)
        }
    }

    /// Use the native CLI. All commands write the captured pane to stdout.
    /// Deliberately omit ANSI formatting, like console-tools' cptx.
    pub fn capture_command(self) -> CommandSpec {
        match self {
            Self::Tmux => CommandSpec::new("tmux").args(["capture-pane", "-p", "-S", "-"]),
            Self::Psmux => CommandSpec::new("psmux").args(["capture-pane", "-p", "-S", "-"]),
            Self::Rmux => CommandSpec::new("rmux").args(["capture-pane", "-p", "-S", "-"]),
            Self::Zellij => CommandSpec::new("zellij").args(["action", "dump-screen", "--full"]),
        }
    }

    pub fn capture(self) -> Result<String, String> {
        let mut command = self.capture_command();
        // Pin capture to the invoking pane even if a different client is
        // focused. Zellij targets the invoking/focused pane through its API.
        if self != Self::Zellij
            && let Ok(pane) = env::var("TMUX_PANE")
            && pane
                .strip_prefix('%')
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
        {
            command.args.extend(["-t".to_owned(), pane]);
        }
        let working_dir =
            env::current_dir().map_err(|e| format!("cannot determine working directory: {e}"))?;
        let output = crate::process::execute(&command, &working_dir)
            .map_err(|e| format!("cannot run {}: {e}", command.program))?;
        if !output.status.success() {
            return Err(format!(
                "{} pane capture failed (exit {:?}): {}",
                command.program,
                output.status.code(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let text = String::from_utf8(output.stdout)
            .map_err(|e| format!("{} returned non-UTF-8 pane text: {e}", command.program))?;
        if text.is_empty() {
            return Err(format!(
                "{} returned an empty pane capture; clipboard unchanged",
                command.program
            ));
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn detect(env: &[(&str, &str)]) -> Option<MuxSystem> {
        let vars: BTreeMap<_, _> = env.iter().copied().collect();
        MuxSystem::detect_with(|name| vars.get(name).map(|val| (*val).to_owned()))
    }

    #[test]
    fn recognizes_nested_and_compatible_multiplexers() {
        assert_eq!(detect(&[]), None);
        assert_eq!(detect(&[("TMUX", "")]), None);
        assert_eq!(
            detect(&[("TMUX", "/tmp/tmux-100/default,5,0")]),
            Some(MuxSystem::Tmux)
        );
        assert_eq!(
            detect(&[("TMUX", "/tmp/rmux-100/default,5,0")]),
            Some(MuxSystem::Rmux)
        );
        assert_eq!(detect(&[("RMUX_SESSION", "work")]), Some(MuxSystem::Rmux));
        assert_eq!(
            detect(&[("TMUX", "socket"), ("ZELLIJ", "0")]),
            Some(MuxSystem::Zellij)
        );
        assert_eq!(
            detect(&[("TMUX", "socket"), ("PSMUX_SESSION", "work")]),
            Some(MuxSystem::Psmux)
        );
        assert_eq!(MuxSystem::parse("pmux"), Some(MuxSystem::Psmux));
        assert_eq!(MuxSystem::parse("not-a-mux"), None);
    }

    #[test]
    fn uses_full_scrollback_with_native_cli() {
        for system in [MuxSystem::Tmux, MuxSystem::Rmux, MuxSystem::Psmux] {
            assert_eq!(
                system.capture_command().args.join(" "),
                "capture-pane -p -S -"
            );
        }
        assert_eq!(
            MuxSystem::Zellij.capture_command().args.join(" "),
            "action dump-screen --full"
        );
    }
}
