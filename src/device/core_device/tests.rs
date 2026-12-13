// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

// INLINE_TEST_REQUIRED: tests read the time the device's own Vauchi holds
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use super::CoreDevice;
use crate::device::{Device, TEST_CLOCK_ENV};
use crate::error::E2eError;

/// Years before any run of these tests, so a read of the system clock can
/// never pass for it, and a device-link QR stamped then has long expired
/// on the system clock.
const EPOCH: u64 = 1_700_000_000;

/// No test here reaches a relay: nothing listens on the discard port.
fn offline_device(name: &str) -> CoreDevice {
    CoreDevice::new(name, "http://127.0.0.1:9", &HashMap::new()).expect("Core device")
}

fn device_at(name: &str, epoch: u64) -> CoreDevice {
    let mut device = offline_device(name);
    device
        .set_command_env(TEST_CLOCK_ENV, &epoch.to_string())
        .expect("the Core device takes a test clock");
    device
}

async fn clock_of(device: &CoreDevice) -> u64 {
    device
        .with_vauchi(|vauchi| Ok(vauchi.clock().unix_seconds()))
        .await
        .expect("open the device's Vauchi")
}

fn system_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after 1970")
        .as_secs()
}

/// The CLI's `e2e-test-clock` build holds a command at the epoch it is
/// given; the Core device holds every call at it the same way.
// @internal
#[tokio::test]
async fn the_core_device_reads_the_test_clock_it_is_set_to() {
    let device = device_at("clocked", EPOCH);
    device.create_identity("Alice").await.expect("identity");

    assert_eq!(clock_of(&device).await, EPOCH);
    assert_eq!(
        clock_of(&device).await,
        EPOCH,
        "the test clock stays where it was set, as the CLI's does"
    );
}

// @internal
#[tokio::test]
async fn a_removed_test_clock_gives_the_system_clock_back() {
    let mut device = device_at("unclocked", EPOCH);
    device
        .remove_command_env(TEST_CLOCK_ENV)
        .expect("the test clock can be removed");

    let before = system_seconds();
    let read = clock_of(&device).await;
    let after = system_seconds();
    assert!(
        (before..=after).contains(&read),
        "{read} is outside the system clock's [{before}, {after}]"
    );
}

// @internal
#[test]
fn a_malformed_test_clock_is_refused_naming_its_value() {
    let mut device = offline_device("malformed");

    let error = device
        .set_command_env(TEST_CLOCK_ENV, "soon")
        .expect_err("a test clock that is not epoch seconds");

    assert!(
        matches!(&error, E2eError::Device(message)
            if message.contains(TEST_CLOCK_ENV) && message.contains("\"soon\"")),
        "{error}"
    );
}

/// The device keeps refusing what it cannot honour, so a test that sets
/// another variable learns the Core device ignores it.
// @internal
#[test]
fn other_command_variables_stay_unsupported() {
    let mut device = offline_device("other");

    let error = device
        .set_command_env("VAUCHI_OHTTP_RELAY_URL", "http://127.0.0.1:9")
        .expect_err("the Core device has no command environment");

    assert!(matches!(error, E2eError::DeviceNotSupported(_)), "{error}");
}

/// The joining device checks the QR's age on its own clock: on the system
/// clock a QR stamped at [`EPOCH`] has expired.
// @internal
#[tokio::test]
async fn a_device_link_reads_the_test_clock_on_both_sides() {
    let primary = device_at("primary", EPOCH);
    let joiner = device_at("joiner", EPOCH);
    primary.create_identity("Alice").await.expect("identity");

    let qr = primary.start_device_link().await.expect("link QR");
    let request = joiner
        .join_identity(&qr, "Alice_1")
        .await
        .expect("the joiner reads the QR on the test clock");
    let response = primary
        .complete_device_link(&request)
        .await
        .expect("the primary approves");
    joiner
        .finish_device_join(&response)
        .await
        .expect("the joiner adopts the identity");

    assert!(joiner.has_identity().await);
    assert!(
        primary
            .list_devices()
            .await
            .expect("devices")
            .contains(&"Alice_1".to_string())
    );
}

// @internal
#[tokio::test]
async fn an_exchange_is_stamped_on_the_test_clock() {
    let alice = device_at("alice", EPOCH);
    let bob = device_at("bob", EPOCH);
    alice.create_identity("Alice").await.expect("identity");
    bob.create_identity("Bob").await.expect("identity");

    let alice_qr = alice.generate_qr().await.expect("Alice's QR");
    let bob_qr = bob.generate_qr().await.expect("Bob's QR");
    bob.complete_exchange(&alice_qr)
        .await
        .expect("Bob completes");
    alice
        .complete_exchange(&bob_qr)
        .await
        .expect("Alice completes");

    let stamps = bob
        .with_vauchi(|vauchi| {
            Ok(vauchi
                .list_contacts()
                .map_err(super::support::core_error)?
                .iter()
                .map(|contact| contact.exchange_timestamp())
                .collect::<Vec<_>>())
        })
        .await
        .expect("Bob's contacts");
    assert_eq!(stamps, vec![Some(EPOCH)]);
}
