// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! What e2e knows of a spawned relay's e2e test clock (#288), which
//! `POST /__e2e/clock` moves and which only moves forward.
//!
//! The relay's test clock is its system clock plus however far e2e has set
//! it, so it runs on between sets (vauchi/private#1375). e2e spawns its
//! relays on its own host and shares their system clock, so it can follow
//! that clock without asking the relay.

pub(crate) fn window_of(epoch: u64) -> u64 {
    epoch / OHTTP_WINDOW_SECONDS
}

use std::fmt;
use std::sync::Mutex;

pub(crate) const OHTTP_WINDOW_SECONDS: u64 = 86_400;

/// The epoch e2e last set the relay's clock to, and the system time it set
/// it at. Times are Unix seconds; callers pass the system time in, so the
/// rule can be exercised without a relay.
#[derive(Debug)]
pub struct RelayClock {
    last: Mutex<ClockSet>,
}

#[derive(Debug, Clone, Copy)]
struct ClockSet {
    epoch: u64,
    at: u64,
}

/// What setting the relay's clock to an epoch takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockMove {
    /// The relay is behind the epoch: send it.
    Send,
    /// The relay has run past the epoch already, on the epoch's day.
    AlreadyThere,
}

/// A set the relay's clock cannot take, refused before it is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockRefusal {
    /// The epoch is before the one e2e last set.
    BeforeLastSet { epoch: u64, last: u64 },
    /// The relay is already on a later day than the epoch.
    EarlierDay { epoch: u64, relay: u64 },
    /// The relay ran into the epoch's day on its own clock, so no set has
    /// moved its gateway to that day.
    DayNotMovedTo { epoch: u64, last: u64 },
}

impl fmt::Display for ClockRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BeforeLastSet { epoch, last } => write!(
                f,
                "{epoch} is before {last}, where e2e last set the relay's clock"
            ),
            Self::EarlierDay { epoch, relay } => write!(
                f,
                "{epoch} is on an earlier day than the relay's clock, now at {relay}"
            ),
            Self::DayNotMovedTo { epoch, last } => write!(
                f,
                "the relay ran into the day of {epoch} on its own clock; e2e last set it to {last}, a day before"
            ),
        }
    }
}

impl RelayClock {
    /// A freshly spawned relay, whose test clock is the system clock.
    pub fn started(system_now: u64) -> Self {
        Self {
            last: Mutex::new(ClockSet {
                epoch: system_now,
                at: system_now,
            }),
        }
    }

    /// A restarted relay's test clock starts again from the system clock.
    pub fn restarted(&self, system_now: u64) {
        *self.lock() = ClockSet {
            epoch: system_now,
            at: system_now,
        };
    }

    /// The relay's clock, in Unix seconds: the epoch e2e last set, run on
    /// by the system time since. `at` is read before the set is sent, so
    /// this is never behind the relay's own clock.
    pub fn now(&self, system_now: u64) -> u64 {
        Self::running(*self.lock(), system_now)
    }

    /// What setting the relay's clock to `epoch` takes. Callers need the
    /// relay at `epoch` or later, on `epoch`'s day: it then signs OHTTP keys
    /// for that day and has published every cohort period ending by then.
    ///
    /// - The relay is not yet at `epoch`: send it.
    /// - The relay ran past `epoch` on its own clock, on the day e2e last
    ///   set it to, and `epoch` is not before that last set: it is already
    ///   there. It ran past by no more than the time since the last set.
    /// - Anything else would move the relay back, past the last set or to
    ///   an earlier day, or leave its gateway on the day before `epoch`'s:
    ///   refused, before anything is sent.
    pub fn plan(&self, epoch: u64, system_now: u64) -> Result<ClockMove, ClockRefusal> {
        let last = *self.lock();
        let relay = Self::running(last, system_now);
        if epoch < last.epoch {
            return Err(ClockRefusal::BeforeLastSet {
                epoch,
                last: last.epoch,
            });
        }
        if epoch >= relay {
            return Ok(ClockMove::Send);
        }
        if window_of(epoch) < window_of(relay) {
            return Err(ClockRefusal::EarlierDay { epoch, relay });
        }
        if window_of(epoch) > window_of(last.epoch) {
            return Err(ClockRefusal::DayNotMovedTo {
                epoch,
                last: last.epoch,
            });
        }
        Ok(ClockMove::AlreadyThere)
    }

    /// The relay took `epoch`, sent at `sent_at`.
    pub fn record(&self, epoch: u64, sent_at: u64) {
        *self.lock() = ClockSet { epoch, at: sent_at };
    }

    fn running(last: ClockSet, system_now: u64) -> u64 {
        last.epoch
            .saturating_add(system_now.saturating_sub(last.at))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ClockSet> {
        self.last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
