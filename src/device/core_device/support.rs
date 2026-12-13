// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Opening a [`super::CoreDevice`]'s `Vauchi`, and the conversions its
//! `Device` methods share.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vauchi_core::clock::{Clock, SystemClock};
use vauchi_core::rng::OsSecureRng;
use vauchi_core::{SymmetricKey, Vauchi, VauchiConfig, VauchiSyncOutcome};

use super::super::{CardField, ContactCard};
use super::{DELAYED_MAX_WAIT, DELAYED_POLL, RELAY_ANCHOR_ENV};
use crate::error::{E2eError, E2eResult};

/// What opening this device's `Vauchi` needs; cloned into blocking tasks.
#[derive(Clone)]
pub(super) struct OpenConfig {
    pub(super) storage_path: PathBuf,
    pub(super) storage_key: SymmetricKey,
    pub(super) relay_url: String,
    pub(super) relay_anchor: Option<[u8; 32]>,
    pub(super) ohttp_relay_url: Option<String>,
    /// The epoch a test set this device's clock to; the system clock when
    /// unset.
    pub(super) test_clock: Option<u64>,
}

/// The clock of the CLI's `e2e-test-clock` build: every read is the epoch
/// it was given, until a test sets another.
struct TestClock(u64);

impl Clock for TestClock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.0)
    }
}

impl OpenConfig {
    pub(super) fn open(&self) -> E2eResult<Vauchi> {
        let config = VauchiConfig::with_storage_path(&self.storage_path);
        let config = match self.relay_anchor {
            Some(anchor) => config.with_relay(&self.relay_url, anchor),
            None => config.with_relay_url(&self.relay_url),
        };
        let config = match &self.ohttp_relay_url {
            Some(url) => config.with_ohttp_relay_url(url),
            None => config,
        };
        let config = config.with_storage_key(self.storage_key.clone());
        match self.test_clock {
            Some(_) => Vauchi::new_with(config, self.clock(), OsSecureRng::shared(), None),
            None => Vauchi::new(config),
        }
        .map_err(core_error)
    }

    /// The clock this device reads where no `Vauchi` is open yet.
    pub(super) fn clock(&self) -> Arc<dyn Clock> {
        match self.test_clock {
            Some(epoch) => Arc::new(TestClock(epoch)),
            None => SystemClock::shared(),
        }
    }
}

pub(super) fn core_error(error: impl std::fmt::Display) -> E2eError {
    E2eError::device(format!("core: {error}"))
}

/// Runs `work` on a blocking thread: Core's network calls block, and a
/// blocking call on the test's runtime thread would stall the relays' I/O.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> E2eResult<T> + Send + 'static,
) -> E2eResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| E2eError::device(format!("core task failed: {e}")))?
}

pub(super) fn parse_anchor(hex_anchor: &str) -> E2eResult<[u8; 32]> {
    let bytes = hex::decode(hex_anchor.trim())
        .map_err(|e| E2eError::device(format!("{RELAY_ANCHOR_ENV} is not hex: {e}")))?;
    bytes
        .try_into()
        .map_err(|_| E2eError::device(format!("{RELAY_ANCHOR_ENV} is not 32 bytes")))
}

pub(super) fn sync_once(vauchi: &mut Vauchi) -> E2eResult<VauchiSyncOutcome> {
    vauchi.connect().map_err(core_error)?;
    let outcome = vauchi
        .sync_collecting_delayed(DELAYED_POLL, DELAYED_MAX_WAIT)
        .map_err(core_error);
    vauchi.disconnect();
    outcome
}

/// What [`crate::device::Device::sync`] reports for a sync Core answered:
/// a sync Core refused did nothing, and a test must not read it as done.
pub(super) fn sync_result(outcome: VauchiSyncOutcome) -> E2eResult<()> {
    match outcome {
        VauchiSyncOutcome::Ok { .. } => Ok(()),
        VauchiSyncOutcome::TooSoon { retry_after_secs } => Err(E2eError::SyncTooSoon {
            retry_after_secs: Some(retry_after_secs),
        }),
        VauchiSyncOutcome::NotConnected => Err(E2eError::device(
            "sync did not run: Core is not connected to the relay (no OHTTP key)",
        )),
        VauchiSyncOutcome::NoIdentity => Err(E2eError::device(
            "sync did not run: the device has no identity",
        )),
    }
}

pub(super) fn to_e2e_card(card: &vauchi_core::contact_card::ContactCard) -> ContactCard {
    ContactCard {
        name: card.display_name().to_string(),
        fields: card
            .fields()
            .iter()
            .map(|field| CardField {
                field_type: format!("{:?}", field.field_type()).to_lowercase(),
                label: field.label().to_string(),
                value: field.value().to_string(),
            })
            .collect(),
    }
}

pub(super) fn find_contact(
    vauchi: &Vauchi,
    id_or_name: &str,
) -> E2eResult<Option<vauchi_core::Contact>> {
    if let Some(contact) = vauchi.get_contact(id_or_name).map_err(core_error)? {
        return Ok(Some(contact));
    }
    Ok(vauchi
        .find_contact_fuzzy(id_or_name)
        .map_err(core_error)?
        .into_iter()
        .next())
}
