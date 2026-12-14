// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a `vauchi sync` run reports to [`crate::device::Device::sync`].

use std::process::Output;

use crate::error::{E2eError, E2eResult};

/// The CLI's info line for a sync Core refused as too soon, after its
/// info icon; it exits 0 and does not print the wait.
const TOO_SOON: &str = "Sync skipped: too soon since last sync";

/// The CLI's info icon, which it styles when colour is forced on it.
const INFO_ICON: &str = "\u{2139}";

/// The answer for a `vauchi sync` the relay did not rate limit: a sync the
/// CLI skipped did nothing, and a test must not read it as done.
pub(super) fn sync_result(output: &Output) -> E2eResult<()> {
    if !output.status.success() {
        return Err(E2eError::CliCommand {
            command: "vauchi sync".to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    if String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(is_too_soon_line)
    {
        return Err(E2eError::SyncTooSoon {
            retry_after_secs: None,
        });
    }
    Ok(())
}

/// Whether `line` is the CLI's skip line itself, not a row that quotes it.
fn is_too_soon_line(line: &str) -> bool {
    without_styles(line.trim_end()) == format!("{INFO_ICON} {TOO_SOON}")
}

/// `text` without its ANSI escape sequences (`ESC [` up to a letter).
fn without_styles(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            chars.by_ref().find(char::is_ascii_alphabetic);
        } else {
            plain.push(c);
        }
    }
    plain
}
