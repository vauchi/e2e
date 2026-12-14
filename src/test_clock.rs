// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! The test clock e2e sets on every device of a test, and how far one step
//! moves it (vauchi/private#1629).
//!
//! Core gives a device one cohort tick a minute and refuses a second sync
//! in the same minute as too soon. A test that needs the next tick moves
//! every device's clock, and the relay's, a minute on rather than waiting
//! for the minute to pass.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::RwLock;

use crate::device::{Device, TEST_CLOCK_ENV};
use crate::error::{E2eError, E2eResult};
use crate::ohttp_anchor::unix_now;
use crate::relay_manager::RelayManager;
use crate::user::User;

/// One cohort tick.
const COHORT_MINUTE_SECONDS: u64 = 60;

/// The epoch a test last stepped its clocks to.
#[derive(Debug, Default)]
pub(crate) struct ClockSteps(Mutex<Option<u64>>);

impl ClockSteps {
    /// The epoch of the last step or set, if a test made one.
    pub(crate) fn last(&self) -> Option<u64> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Moves every running relay's OHTTP clock and every device's test
    /// clock a cohort minute on, so each device's next sync gets a tick of
    /// its own without waiting for one; returns the epoch they were set to.
    pub(crate) async fn advance_a_minute<'a>(
        &self,
        relays: Option<&RelayManager>,
        users: impl IntoIterator<Item = &'a Arc<RwLock<User>>>,
    ) -> E2eResult<u64> {
        let epoch = next_minute(self.last(), unix_now());
        self.set_to(epoch, relays, users).await?;
        Ok(epoch)
    }

    /// Sets every running relay's OHTTP clock and every device's test clock
    /// to `epoch`; the next [`advance_a_minute`](Self::advance_a_minute)
    /// moves on from there. Devices hold the epoch until the next set, as
    /// the CLI's `e2e-test-clock` build does; CLI devices and the relays
    /// must be built with `e2e-test-clock`. A stopped relay is passed over:
    /// [`restart_relay`](Self::restart_relay) puts it back on the clocks.
    pub(crate) async fn set_to<'a>(
        &self,
        epoch: u64,
        relays: Option<&RelayManager>,
        users: impl IntoIterator<Item = &'a Arc<RwLock<User>>>,
    ) -> E2eResult<()> {
        let relays = relays.ok_or_else(|| E2eError::scenario("No relay available"))?;
        let running = (0..relays.count())
            .filter_map(|index| relays.relay(index))
            .filter(|relay| relay.is_running());
        for relay in running {
            relay.set_ohttp_clock(epoch).await?;
        }
        for user in users {
            let user = user.read().await;
            for device in user.devices() {
                device
                    .write()
                    .await
                    .set_command_env(TEST_CLOCK_ENV, &epoch.to_string())?;
            }
        }
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(epoch);
        Ok(())
    }

    /// Puts devices added after a step on the last one: on the system clock
    /// they would read the others' QR codes as minutes old.
    pub(crate) fn join(&self, devices: &[Arc<RwLock<Box<dyn Device>>>]) -> E2eResult<()> {
        let Some(epoch) = self.last() else {
            return Ok(());
        };
        for device in devices {
            device
                .try_write()
                .map_err(|_| E2eError::device("a device joining the test is already in use"))?
                .set_command_env(TEST_CLOCK_ENV, &epoch.to_string())?;
        }
        Ok(())
    }

    /// Restarts relay `index` without moving its clock back. A restarted
    /// relay comes back on the system clock; once the test has set the
    /// clocks, it is put on the later of the last set and the clock it ran
    /// on before the restart. Real time may have run past the last set by
    /// then, and a relay stopped over a set still runs from an older one.
    pub(crate) async fn restart_relay(
        &self,
        relays: &mut RelayManager,
        index: usize,
    ) -> E2eResult<()> {
        let stopped_at = unix_now();
        let ran_on = relays
            .relay(index)
            .map(|relay| relay.ohttp_clock.now(stopped_at));
        relays.restart_relay(index).await?;
        let Some(last) = self.last() else {
            return Ok(());
        };
        let relay = relays
            .relay(index)
            .ok_or_else(|| E2eError::relay(format!("Relay {index} not found")))?;
        let carried = ran_on.map_or(0, |clock| clock + unix_now().saturating_sub(stopped_at));
        relay.set_ohttp_clock(last.max(carried)).await
    }
}

/// The epoch the next step sets every device's clock to: a minute past the
/// later of the last step and the system clock.
pub(crate) fn next_minute(last_step: Option<u64>, system_now: u64) -> u64 {
    last_step.unwrap_or(0).max(system_now) + COHORT_MINUTE_SECONDS
}

// INLINE_TEST_REQUIRED: next_minute is private to the crate
#[cfg(test)]
mod tests {
    use super::next_minute;

    fn cohort_minute(epoch: u64) -> u64 {
        epoch / 60
    }

    // @internal
    #[test]
    fn the_first_step_is_a_minute_past_the_system_clock() {
        assert_eq!(next_minute(None, 1_000_000), 1_000_060);
    }

    /// Devices hold the epoch they were set to, which runs ahead of the
    /// system clock when steps come faster than a minute apart.
    // @internal
    #[test]
    fn a_later_step_is_a_minute_past_the_last_one() {
        assert_eq!(next_minute(Some(2_000_000), 1_000_000), 2_000_060);
    }

    // @internal
    #[test]
    fn a_step_after_the_system_clock_ran_past_the_last_one_starts_from_it() {
        assert_eq!(next_minute(Some(1_000_000), 1_000_500), 1_000_560);
    }

    /// A device synced last at the last step's epoch or, before any step,
    /// at most at the system clock; either is in an earlier minute.
    // @internal
    #[test]
    fn every_step_lands_in_a_later_cohort_minute_than_any_sync_before_it() {
        for (last, system_now) in [
            (None, 1_000_019),
            (None, 1_000_079),
            (Some(1_000_079), 1_000_000),
            (Some(1_000_000), 1_000_079),
        ] {
            let latest_sync = last.unwrap_or(0).max(system_now);
            let next = next_minute(last, system_now);
            assert!(
                cohort_minute(next) > cohort_minute(latest_sync),
                "{next} is in the minute of {latest_sync}"
            );
        }
    }
}
