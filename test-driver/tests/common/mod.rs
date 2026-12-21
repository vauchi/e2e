// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! The binary run in an isolated data directory, shared by the test files
//! that assert on what commands print.

#![allow(dead_code)]

use std::process::{Command, Output};

use tempfile::TempDir;

pub struct Cli {
    data_dir: TempDir,
}

impl Cli {
    pub fn new() -> Self {
        Self {
            data_dir: TempDir::new().expect("temp dir"),
        }
    }

    pub fn data_dir(&self) -> &std::path::Path {
        self.data_dir.path()
    }

    pub fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_vauchi"))
            .arg("--data-dir")
            .arg(self.data_dir.path())
            .arg("--relay")
            .arg("ws://127.0.0.1:8080")
            .args(args)
            .output()
            .expect("run vauchi")
    }

    /// Runs a command with extra environment variables (secrets reach the
    /// CLI through the environment, never argv: private#285).
    pub fn run_with_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_vauchi"))
            .arg("--data-dir")
            .arg(self.data_dir.path())
            .arg("--relay")
            .arg("ws://127.0.0.1:8080")
            .args(args)
            .env_remove("NO_COLOR")
            .envs(envs.iter().copied())
            .output()
            .expect("run vauchi")
    }

    /// Runs a command that reads its answers from stdin.
    pub fn run_with_stdin(&self, args: &[&str], stdin: &str) -> Output {
        use std::io::Write as _;
        use std::process::Stdio;
        let mut child = Command::new(env!("CARGO_BIN_EXE_vauchi"))
            .arg("--data-dir")
            .arg(self.data_dir.path())
            .arg("--relay")
            .arg("ws://127.0.0.1:8080")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn vauchi");
        child
            .stdin
            .take()
            .expect("stdin piped")
            .write_all(stdin.as_bytes())
            .expect("write stdin");
        child.wait_with_output().expect("await vauchi")
    }

    /// Stdout of a command that must succeed.
    pub fn stdout(&self, args: &[&str]) -> String {
        self.stdout_env(args, &[])
    }

    /// Stdout of a command that must succeed, run with extra environment
    /// variables.
    pub fn stdout_env(&self, args: &[&str], envs: &[(&str, &str)]) -> String {
        let output = self.run_with_env(args, envs);
        assert!(
            output.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    }
}

/// The CLI has no biometric unlock, so Core sets duress up under the
/// password branch: the app password and the duress password must both
/// pass the backup password rule (ADR-032 amendment 2026-11-10).
pub const APP_PASSWORD: &str = "correct-horse-battery-staple-app";
pub const DURESS_PASSWORD: &str = "plum-violin-orbit-meadow-duress";

/// Answers `duress setup` on a fresh install: the app password twice and
/// save, open the duress setup, the app password again, then the duress
/// password and its confirmation, each step taking its primary action.
pub const DURESS_SETUP_ANSWERS: &str = "correct-horse-battery-staple-app\n\
     correct-horse-battery-staple-app\n\n1\n\
     correct-horse-battery-staple-app\n\n\
     plum-violin-orbit-meadow-duress\n\n\
     plum-violin-orbit-meadow-duress\n\n";

/// The QR data line `exchange start` prints.
pub fn exchange_data(output: &str) -> String {
    output
        .lines()
        .map(str::trim)
        .find(|line| {
            line.len() >= 20
                && (line.contains("|{")
                    || line
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '+' | '/' | '=')))
        })
        .unwrap_or_else(|| panic!("no exchange data in {output}"))
        .to_string()
}

/// Alice and Bob, each holding the other as a contact.
pub fn exchanged_pair() -> (Cli, Cli) {
    let alice = Cli::new();
    alice.stdout(&["init", "Alice Smith"]);
    let alice_data = exchange_data(&alice.stdout(&["exchange", "start"]));
    let bob = Cli::new();
    bob.stdout(&["init", "Bob Jones"]);
    bob.stdout(&["card", "add", "phone", "Mobile", "+1-555-262-1234"]);
    let bob_data = exchange_data(&bob.stdout(&["exchange", "start"]));
    bob.stdout(&["exchange", "complete", &alice_data]);
    alice.stdout(&["exchange", "complete", &bob_data]);
    (alice, bob)
}
