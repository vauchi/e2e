// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a `vauchi sync` run reports to [`crate::device::Device::sync`].

use std::process::Output;

use crate::error::{E2eError, E2eResult};

/// The answer for a `vauchi sync` the relay did not rate limit.
pub(super) fn sync_result(output: &Output) -> E2eResult<()> {
    if output.status.success() {
        return Ok(());
    }
    Err(E2eError::CliCommand {
        command: "vauchi sync".to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}
