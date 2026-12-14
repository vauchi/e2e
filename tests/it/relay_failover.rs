// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Relay Failover E2E Test
//!
//! Tests the scenario:
//! 1. All users connected to Relay A
//! 2. Stop Relay A
//! 3. Verify users failover to Relay B
//! 4. Updates continue to propagate
//! 5. Restart Relay A
//! 6. Verify recovery
//!
//! ## Test Tiers
//! - `smoke_*`: Fast tests for every push (< 5 min total)
//! - `integration_*`: Comprehensive tests for main branch

use std::time::Duration;

use tokio::time::sleep;
use vauchi_e2e_tests::prelude::*;

// @scenario: relay_network:Relay failover to backup server
/// Integration test: Relay failover and recovery.
/// Tags: integration, relay, failover
/// Feature: relay_network.feature
// @internal
#[tokio::test]
async fn integration_relay_failover() {
    let config = OrchestratorConfig::multi_relay_transport_isolation(2);

    let mut orch = Orchestrator::with_config(config);
    orch.start().await.expect("Failed to start orchestrator");

    orch.add_user("Alice", 1).expect("Failed to add Alice");
    orch.add_user("Bob", 1).expect("Failed to add Bob");

    orch.create_all_identities()
        .await
        .expect("Failed to create identities");

    // Initial exchange using primary relay
    orch.exchange("Alice", "Bob")
        .await
        .expect("Exchange failed");

    // Verify initial state
    orch.verify_contact_count("Alice", 1)
        .await
        .expect("Alice should have 1 contact");
    orch.verify_contact_count("Bob", 1)
        .await
        .expect("Bob should have 1 contact");

    let alice = orch.user("Alice").expect("Alice should exist");
    let bob = orch.user("Bob").expect("Bob should exist");

    // Stop primary relay (relay 0)
    orch.stop_relay(0).await.expect("Failed to stop relay 0");

    orch.advance_clocks_a_minute()
        .await
        .expect("every clock moves a minute on");
    // Work during the outage: Alice changes her card and attempts a sync,
    // which must fail gracefully rather than crash.
    {
        let alice = alice.read().await;
        alice
            .add_field("email", "Email", "alice@failover.com")
            .await
            .expect("Failed to add field during outage");
        let _ = alice.sync_all().await;
    }

    // Restart primary relay
    orch.restart_relay(0)
        .await
        .expect("Failed to restart relay 0");

    // Give time for recovery
    sleep(Duration::from_secs(2)).await;

    // Recovery: the queued update drains and both sides still see each other
    orch.advance_clocks_a_minute()
        .await
        .expect("every clock moves a minute on");
    {
        let alice = alice.read().await;
        alice
            .sync_all()
            .await
            .expect("Alice sync after relay recovery");
    }
    {
        let bob = bob.read().await;
        bob.sync_all().await.expect("Bob sync after relay recovery");
        let alice_contact = bob
            .get_contact("Alice")
            .await
            .expect("Failed to get Alice on Bob");
        assert!(
            alice_contact.is_some(),
            "Bob must still have Alice after relay failover"
        );
    }

    orch.verify_contact_count("Alice", 1)
        .await
        .expect("Alice should still have 1 contact");
    orch.verify_contact_count("Bob", 1)
        .await
        .expect("Bob should still have 1 contact");

    orch.stop().await.expect("Failed to stop orchestrator");
}

/// A client may sync through any relay of the test, so a clock step moves
/// each of them, not only the first (vauchi/private#1635).
// @internal
#[tokio::test]
async fn integration_a_clock_step_moves_every_relay() {
    let mut orch =
        Orchestrator::with_config(OrchestratorConfig::multi_relay_transport_isolation(2));
    orch.start().await.expect("Failed to start orchestrator");

    let epoch = orch
        .advance_clocks_a_minute()
        .await
        .expect("the clocks move a minute on");

    for index in 0..2 {
        let clock = orch.relay_ohttp_clock(index).expect("relay");
        assert!(
            clock >= epoch,
            "relay {index}'s clock {clock} was left behind the step to {epoch}"
        );
    }
    orch.stop().await.expect("Failed to stop orchestrator");
}

/// A stopped relay has no clock to set; the step moves the ones that run.
// @internal
#[tokio::test]
async fn integration_a_clock_step_passes_over_a_stopped_relay() {
    let mut orch =
        Orchestrator::with_config(OrchestratorConfig::multi_relay_transport_isolation(2));
    orch.start().await.expect("Failed to start orchestrator");
    orch.stop_relay(0).await.expect("Failed to stop relay 0");

    let epoch = orch
        .advance_clocks_a_minute()
        .await
        .expect("the clocks of the running relay move a minute on");

    let clock = orch.relay_ohttp_clock(1).expect("relay 1");
    assert!(
        clock >= epoch,
        "relay 1's clock {clock} was left behind the step to {epoch}"
    );
    orch.stop().await.expect("Failed to stop orchestrator");
}

/// A restarted relay comes back on the system clock; the test's devices
/// stay on the last step, so the relay is put back on it, or a device asks
/// it for a cohort period it has not reached (vauchi/private#1635).
// @internal
#[tokio::test]
async fn integration_a_restarted_relay_is_back_on_the_last_clock_step() {
    let mut orch = Orchestrator::new();
    orch.start().await.expect("Failed to start orchestrator");
    orch.advance_clocks_a_minute()
        .await
        .expect("the clocks move a minute on");
    let epoch = orch
        .advance_clocks_a_minute()
        .await
        .expect("the clocks move another minute on");

    orch.restart_relay(0)
        .await
        .expect("Failed to restart relay 0");

    let clock = orch.relay_ohttp_clock(0).expect("relay 0");
    assert!(
        clock >= epoch,
        "the restarted relay's clock {clock} is behind the last step to {epoch}"
    );
    orch.stop().await.expect("Failed to stop orchestrator");
}

/// A restart made after real time ran past the last set does not move the
/// relay's clock back: the relay comes back on the clock it ran on, which
/// the system clock has not reached (vauchi/private#1635).
// @internal
#[tokio::test]
async fn integration_a_relay_restarted_after_time_ran_past_the_last_set_keeps_its_clock() {
    let mut orch = Orchestrator::new();
    orch.start().await.expect("Failed to start orchestrator");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the system clock is after 1970")
        .as_secs();
    orch.set_clocks(now + 1)
        .await
        .expect("the clocks are set a second ahead");
    sleep(Duration::from_secs(3)).await;
    let before = orch.relay_ohttp_clock(0).expect("relay 0");

    orch.restart_relay(0)
        .await
        .expect("a relay restarts after real time ran past the last set");

    let after = orch.relay_ohttp_clock(0).expect("relay 0");
    assert!(
        after >= before,
        "the restart moved the relay's clock back from {before} to {after}"
    );
    orch.stop().await.expect("Failed to stop orchestrator");
}

/// A user added after the clocks stepped joins them on the last step: on
/// the system clock its QR reads to the others as minutes old, and Core
/// expires a QR after 300 s (vauchi/private#1635).
// @internal
#[tokio::test]
async fn integration_a_user_added_after_clock_steps_exchanges_with_one_added_before() {
    let mut orch = Orchestrator::new();
    orch.start().await.expect("Failed to start orchestrator");
    orch.add_user("Alice", 1).expect("Failed to add Alice");
    orch.create_all_identities()
        .await
        .expect("Failed to create Alice's identity");
    for _ in 0..6 {
        orch.advance_clocks_a_minute()
            .await
            .expect("the clocks move a minute on");
    }

    let carol = orch.add_user("Carol", 1).expect("Failed to add Carol");
    carol
        .read()
        .await
        .create_identity()
        .await
        .expect("Failed to create Carol's identity");
    orch.exchange("Alice", "Carol")
        .await
        .expect("Alice and Carol exchange");

    orch.verify_contact_count("Alice", 1)
        .await
        .expect("Alice should have Carol");
    orch.verify_contact_count("Carol", 1)
        .await
        .expect("Carol should have Alice");
    orch.stop().await.expect("Failed to stop orchestrator");
}

// @scenario: relay_network:Updates queued during outage delivered after recovery
/// Integration test: Updates during relay outage sync after recovery.
/// Tags: integration, relay, offline
/// Feature: relay_network.feature
// @internal
#[tokio::test]
async fn integration_updates_during_outage() {
    let config = OrchestratorConfig::multi_relay_transport_isolation(2);

    let mut orch = Orchestrator::with_config(config);
    orch.start().await.expect("Failed to start orchestrator");

    orch.add_user("Alice", 1).expect("Failed to add Alice");
    orch.add_user("Bob", 1).expect("Failed to add Bob");

    orch.create_all_identities()
        .await
        .expect("Failed to create identities");
    orch.exchange("Alice", "Bob")
        .await
        .expect("Exchange failed");

    let alice = orch.user("Alice").unwrap();
    let bob = orch.user("Bob").unwrap();

    // Stop primary relay
    orch.stop_relay(0).await.expect("Failed to stop relay 0");

    // Alice updates her card while relay is down
    {
        let alice = alice.read().await;
        alice
            .add_field("email", "Email", "alice@offline.com")
            .await
            .expect("Failed to add field");
    }

    // Try to sync (will fail, but shouldn't crash)
    orch.advance_clocks_a_minute()
        .await
        .expect("every clock moves a minute on");
    {
        let alice = alice.read().await;
        let _ = alice.sync_all().await; // Might fail, expected
    }

    // Restart relay
    orch.restart_relay(0)
        .await
        .expect("Failed to restart relay");

    // Give time for recovery
    sleep(Duration::from_secs(2)).await;

    // Sync after recovery
    orch.advance_clocks_a_minute()
        .await
        .expect("every clock moves a minute on");
    {
        let alice = alice.read().await;
        alice.sync_all().await.expect("Failed to sync Alice");
    }

    // Bob syncs to receive update
    {
        let bob = bob.read().await;
        bob.sync_all().await.expect("Failed to sync Bob");
    }

    // Verify Bob still has Alice as a contact after relay outage + recovery
    {
        let bob = bob.read().await;
        let alice_contact = bob
            .get_contact("Alice")
            .await
            .expect("Failed to get Alice on Bob");
        assert!(
            alice_contact.is_some(),
            "Bob must still have Alice as a contact after relay outage recovery"
        );
    }

    // Verify contacts survived the outage
    orch.verify_contact_count("Alice", 1)
        .await
        .expect("Alice should have 1 contact after outage recovery");
    orch.verify_contact_count("Bob", 1)
        .await
        .expect("Bob should have 1 contact after outage recovery");
    // TODO: Once Device trait gains get_contact_card(), verify Bob received
    // Alice's email field update queued during the relay outage.

    orch.stop().await.expect("Failed to stop orchestrator");
}

// @scenario: relay_network:Graceful degradation when all relays unavailable
/// Integration test: Graceful degradation when all relays unavailable.
/// Tags: integration, relay, edge-case
/// Feature: relay_network.feature
// @internal
#[tokio::test]
async fn integration_no_relays() {
    let config = OrchestratorConfig::multi_relay_transport_isolation(2);

    let mut orch = Orchestrator::with_config(config);
    orch.start().await.expect("Failed to start orchestrator");

    orch.add_user("Alice", 1).expect("Failed to add Alice");
    orch.add_user("Bob", 1).expect("Failed to add Bob");

    orch.create_all_identities()
        .await
        .expect("Failed to create identities");
    orch.exchange("Alice", "Bob")
        .await
        .expect("Exchange failed");

    let alice = orch.user("Alice").unwrap();

    // Stop all relays
    orch.stop_relay(0).await.expect("Failed to stop relay 0");
    orch.stop_relay(1).await.expect("Failed to stop relay 1");

    // Try to sync (should fail gracefully)
    orch.advance_clocks_a_minute()
        .await
        .expect("every clock moves a minute on");
    {
        let alice = alice.read().await;
        let result = alice.sync_all().await;
        // Sync should fail when no relays are available, not for being in
        // a minute that already had its sync.
        assert!(
            matches!(&result, Err(error) if !matches!(error, E2eError::SyncTooSoon { .. })),
            "Sync should fail when no relays are available: {result:?}"
        );
    }

    // Restart both relays
    orch.restart_relay(0)
        .await
        .expect("Failed to restart relay 0");
    orch.restart_relay(1)
        .await
        .expect("Failed to restart relay 1");

    // Give time for recovery
    sleep(Duration::from_secs(2)).await;

    // Sync should work now
    orch.advance_clocks_a_minute()
        .await
        .expect("every clock moves a minute on");
    {
        let alice = alice.read().await;
        alice
            .sync_all()
            .await
            .expect("Failed to sync after relay recovery");
    }

    orch.stop().await.expect("Failed to stop orchestrator");
}
