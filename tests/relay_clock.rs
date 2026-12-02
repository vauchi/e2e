// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! The rule by which e2e sets a relay's running e2e test clock
//! (vauchi/private#1375).

use vauchi_e2e_tests::relay_clock::{ClockMove, ClockRefusal, RelayClock};

/// One OHTTP key window.
const DAY: u64 = 86_400;
const DAY_START: u64 = 20_000 * DAY;

// @internal
#[test]
fn test_now_before_any_set_follows_the_system_clock() {
    let clock = RelayClock::started(1_000);

    assert_eq!(clock.now(1_005), 1_005);
}

// @internal
#[test]
fn test_now_runs_on_with_the_system_clock_after_a_set() {
    let clock = RelayClock::started(1_000);
    clock.record(DAY_START + 100, 1_000);

    assert_eq!(clock.now(1_030), DAY_START + 130);
}

// @internal
#[test]
fn test_restarted_clock_is_the_system_clock_again() {
    let clock = RelayClock::started(1_000);
    clock.record(DAY_START, 1_000);
    clock.restarted(2_000);

    assert_eq!(clock.now(2_010), 2_010);
    assert_eq!(clock.plan(2_010, 2_010), Ok(ClockMove::Send));
}

// @internal
#[test]
fn test_plan_epoch_at_or_ahead_of_the_running_clock_is_sent() {
    let clock = RelayClock::started(1_000);
    clock.record(DAY_START, 1_000);

    assert_eq!(clock.plan(DAY_START + 90, 1_090), Ok(ClockMove::Send));
    assert_eq!(clock.plan(DAY_START + DAY, 1_090), Ok(ClockMove::Send));
}

/// A test sets a day, works for longer than a minute, then sets the
/// same day a minute on; the relay's clock has run past that minute.
// @internal
#[test]
fn test_plan_epoch_the_relay_ran_past_on_its_day_is_already_there() {
    let clock = RelayClock::started(1_000);
    clock.record(DAY_START, 1_000);

    assert_eq!(
        clock.plan(DAY_START + 60, 1_090),
        Ok(ClockMove::AlreadyThere)
    );
    assert_eq!(clock.plan(DAY_START, 1_090), Ok(ClockMove::AlreadyThere));
}

// @internal
#[test]
fn test_plan_epoch_before_the_last_set_is_refused() {
    let clock = RelayClock::started(1_000);
    clock.record(DAY_START + 100, 1_000);

    assert_eq!(
        clock.plan(DAY_START + 99, 1_090),
        Err(ClockRefusal::BeforeLastSet {
            epoch: DAY_START + 99,
            last: DAY_START + 100,
        })
    );
}

// @internal
#[test]
fn test_plan_epoch_on_an_earlier_day_than_the_relay_is_refused() {
    let clock = RelayClock::started(1_000);
    clock.record(DAY_START - 30, 1_000);

    assert_eq!(
        clock.plan(DAY_START - 10, 1_060),
        Err(ClockRefusal::EarlierDay {
            epoch: DAY_START - 10,
            relay: DAY_START + 30,
        })
    );
}

// @internal
#[test]
fn test_plan_day_the_relay_ran_into_on_its_own_is_refused() {
    let clock = RelayClock::started(1_000);
    clock.record(DAY_START - 30, 1_000);

    assert_eq!(
        clock.plan(DAY_START + 10, 1_060),
        Err(ClockRefusal::DayNotMovedTo {
            epoch: DAY_START + 10,
            last: DAY_START - 30,
        })
    );
}
