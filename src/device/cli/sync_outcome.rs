// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a `vauchi sync` run reports to [`crate::device::Device::sync`].

use std::process::Output;

use crate::error::{E2eError, E2eResult};

/// The CLI's line for a sync Core refused as too soon; it exits 0 and does
/// not print the wait.
const TOO_SOON: &str = "Sync skipped: too soon since last sync";

/// The answer for a `vauchi sync` the relay did not rate limit: a sync the
/// CLI skipped did nothing, and a test must not read it as done.
pub(super) fn sync_result(output: &Output) -> E2eResult<()> {
    if !output.status.success() {
        return Err(E2eError::CliCommand {
            command: "vauchi sync".to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    if String::from_utf8_lossy(&output.stdout).contains(TOO_SOON) {
        return Err(E2eError::SyncTooSoon {
            retry_after_secs: None,
        });
    }
    Ok(())
}
