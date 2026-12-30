// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Fresh full restore must preserve sharing choices and existing relationships.

use vauchi_e2e_tests::device::{CliDevice, Device, TEST_CLOCK_ENV};
use vauchi_e2e_tests::relay_manager::RelayManager;

use crate::ohttp_helpers::spawn_ohttp_stack;

fn device(name: &str, relay: &str, outer: &str, anchor: &[u8; 32]) -> CliDevice {
    let mut device = CliDevice::new(name, relay).unwrap();
    device
        .set_command_env("VAUCHI_OHTTP_RELAY_URL", outer)
        .unwrap();
    device
        .set_command_env("VAUCHI_RELAY_ANCHOR", &hex::encode(anchor))
        .unwrap();
    device
}

async fn sync_pair(
    alice: &mut CliDevice,
    bob: &mut CliDevice,
    relays: &RelayManager,
    epoch: &mut u64,
) {
    *epoch += 61;
    relays
        .relay(0)
        .unwrap()
        .set_ohttp_clock(*epoch)
        .await
        .unwrap();
    for device in [alice, bob] {
        device
            .set_command_env(TEST_CLOCK_ENV, &epoch.to_string())
            .unwrap();
        device.sync().await.unwrap();
    }
}

// @scenario: backup_format_versioning :: Restored contacts continue exchanging updates
#[tokio::test]
async fn integration_full_backup_restore_preserves_sharing_and_two_way_updates() {
    let (mut relays, mut outer, relay_url, outer_url) = spawn_ohttp_stack().await;
    let anchor = relays.relay(0).unwrap().ohttp_anchor().unwrap();
    let mut alice = device("Alice", &relay_url, &outer_url, &anchor);
    let mut bob = device("Bob", &relay_url, &outer_url, &anchor);
    let mut epoch = relays.relay(0).unwrap().ohttp_clock();
    alice.create_identity("Alice").await.unwrap();
    bob.create_identity("Bob").await.unwrap();
    let public_id = alice.get_public_id().await.unwrap();
    let alice_qr = alice.generate_qr().await.unwrap();
    let bob_qr = bob.generate_qr().await.unwrap();
    alice.complete_exchange(&bob_qr).await.unwrap();
    bob.complete_exchange(&alice_qr).await.unwrap();
    alice
        .add_field("email", "SharedEmail", "old@example.test")
        .await
        .unwrap();
    alice
        .add_field("phone", "PrivatePhone", "+12025550164")
        .await
        .unwrap();
    alice.create_label("Work").await.unwrap();
    alice.add_contact_to_label("Work", "Bob").await.unwrap();
    alice
        .show_field_to_label("Work", "SharedEmail")
        .await
        .unwrap();
    alice
        .show_field_to_label("Work", "PrivatePhone")
        .await
        .unwrap();
    alice
        .set_label_bio_override("Work", Some("Work biography"))
        .await
        .unwrap();
    alice
        .hide_field_from_contact("Bob", "PrivatePhone")
        .await
        .unwrap();
    bob.add_field("phone", "BobPhone", "+12025550264")
        .await
        .unwrap();
    bob.unhide_field_to_contact("Alice", "BobPhone")
        .await
        .unwrap();
    for _ in 0..3 {
        sync_pair(&mut alice, &mut bob, &relays, &mut epoch).await;
    }
    let choices = alice.label_state("Work").await.unwrap();
    assert_eq!(choices.visible_fields, ["PrivatePhone", "SharedEmail"]);
    assert_eq!(choices.bio_override.as_deref(), Some("Work biography"));
    let before = alice.get_card().await.unwrap();
    let backup = alice
        .export_full_backup("correct-horse-battery-staple")
        .await
        .unwrap();
    let saved = tempfile::tempdir().unwrap();
    let backup_path = saved.path().join("full.vauchi");
    std::fs::copy(backup, &backup_path).unwrap();
    drop(alice);

    let mut restored = device("Alice replacement", &relay_url, &outer_url, &anchor);
    restored
        .set_command_env(TEST_CLOCK_ENV, &epoch.to_string())
        .unwrap();
    let path = backup_path.to_str().unwrap();
    assert!(!restored.has_identity().await);
    let error = restored
        .import_full_backup(path, "wrong-password")
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Backup validation failed"),
        "{error}"
    );
    assert!(!restored.has_identity().await);
    restored
        .import_full_backup(path, "correct-horse-battery-staple")
        .await
        .unwrap();

    // Each adapter command launches a fresh CLI process and reopens storage.
    assert_eq!(restored.get_public_id().await.unwrap(), public_id);
    let card = restored.get_card().await.unwrap();
    assert_eq!(card.name, before.name);
    assert_eq!(card.fields.len(), before.fields.len());
    let actual_fields: Vec<_> = card
        .fields
        .iter()
        .map(|f| (&f.field_type, &f.label, &f.value))
        .collect();
    let expected_fields: Vec<_> = before
        .fields
        .iter()
        .map(|f| (&f.field_type, &f.label, &f.value))
        .collect();
    assert_eq!(actual_fields, expected_fields);
    assert_eq!(restored.list_contacts().await.unwrap().len(), 1);
    assert_eq!(restored.label_state("Work").await.unwrap(), choices);
    assert!(
        !restored
            .contact_field_visibility("Bob", "PrivatePhone")
            .await
            .unwrap()
            .visible
    );
    restored
        .edit_field("SharedEmail", "new@example.test")
        .await
        .unwrap();
    bob.edit_field("BobPhone", "+12025550364").await.unwrap();
    let mut arrived = false;
    for _ in 0..10 {
        sync_pair(&mut restored, &mut bob, &relays, &mut epoch).await;
        let from_alice = bob.get_contact_card("Alice").await.unwrap().unwrap();
        let from_bob = restored.get_contact_card("Bob").await.unwrap().unwrap();
        assert!(!from_alice.fields.iter().any(|f| f.label == "PrivatePhone"));
        arrived = from_alice
            .fields
            .iter()
            .any(|f| f.label == "SharedEmail" && f.value == "new@example.test")
            && from_bob
                .fields
                .iter()
                .any(|f| f.label == "BobPhone" && f.value == "+12025550364");
        if arrived {
            break;
        }
    }
    assert!(
        arrived,
        "fresh restore must resume both directions without exchanging again"
    );
    outer.stop().await;
    relays.stop_all().await;
}

// @scenario: backup_format_versioning :: Full backup refuses a weak password
#[tokio::test]
async fn integration_full_backup_refuses_weak_password() {
    let alice = CliDevice::new("Alice", "http://127.0.0.1:1").unwrap();
    alice.create_identity("Alice").await.unwrap();
    let err = alice.export_full_backup("password1").await.unwrap_err();
    assert!(
        !err.to_string().is_empty(),
        "weak password must be rejected with a clear error"
    );
    let strong_path = alice
        .export_full_backup("correct-horse-battery-staple")
        .await
        .unwrap();
    assert!(
        std::path::Path::new(&strong_path).is_file(),
        "strong password backup must still succeed after weak password refusal"
    );
}

// @scenario: backup_format_versioning :: Unknown version byte is rejected
// @scenario: backup_format_versioning :: Corrupted backup is detected
// @scenario: backup_format_versioning :: Full backup import is atomic
#[tokio::test]
async fn integration_full_backup_rejects_bad_files_atomically_and_allows_retry() {
    let alice = CliDevice::new("Alice", "http://127.0.0.1:1").unwrap();
    alice.create_identity("Alice").await.unwrap();
    let public_id = alice.get_public_id().await.unwrap();
    let good_backup = alice
        .export_full_backup("correct-horse-battery-staple")
        .await
        .unwrap();
    let bytes = std::fs::read(&good_backup).unwrap();
    let scratch = tempfile::tempdir().unwrap();

    let unknown_version_path = scratch.path().join("unknown_version.vauchi");
    let mut unknown = bytes.clone();
    unknown[0] = 0xFF;
    std::fs::write(&unknown_version_path, &unknown).unwrap();

    let corrupt_path = scratch.path().join("corrupt.vauchi");
    let mut corrupt = bytes.clone();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0xAA;
    std::fs::write(&corrupt_path, &corrupt).unwrap();

    let truncated_path = scratch.path().join("truncated.vauchi");
    std::fs::write(&truncated_path, &bytes[..bytes.len() / 2]).unwrap();

    let missing_path = scratch.path().join("does_not_exist.vauchi");

    let target = CliDevice::new("Alice restored", "http://127.0.0.1:1").unwrap();
    assert!(!target.has_identity().await);

    for (label, bad_path) in [
        ("missing", &missing_path),
        ("unknown version", &unknown_version_path),
        ("corrupted", &corrupt_path),
        ("truncated", &truncated_path),
    ] {
        let err = target
            .import_full_backup(bad_path.to_str().unwrap(), "correct-horse-battery-staple")
            .await
            .unwrap_err();
        assert!(!err.to_string().is_empty(), "{label} backup must fail");
        assert!(
            !target.has_identity().await,
            "{label} backup must leave no partial identity"
        );
    }

    target
        .import_full_backup(&good_backup, "correct-horse-battery-staple")
        .await
        .unwrap();
    assert_eq!(target.get_public_id().await.unwrap(), public_id);
}

// @scenario: backup_recovery :: Full backup and restore work while Offline mode is enabled
#[test]
fn integration_offline_mode_blocks_all_relay_traffic() {
    use super::ohttp_fail_closed_matrix::{HostileServer, KeyMode, run_cli};

    let inner = HostileServer::start(KeyMode::Empty);
    let outer = HostileServer::start(KeyMode::Empty);
    let inner_url = inner.url();
    let outer_url = outer.url();

    let alice_dir = tempfile::tempdir().unwrap();
    let restore_dir = tempfile::tempdir().unwrap();
    let backup_path = alice_dir.path().join("offline.vauchi");
    let backup_str = backup_path.to_str().unwrap();

    let envs = [
        ("VAUCHI_OFFLINE", "true"),
        ("VAUCHI_RELAY_URL", inner_url.as_str()),
        ("VAUCHI_OHTTP_RELAY_URL", outer_url.as_str()),
        ("VAUCHI_BACKUP_PASSWORD", "correct-horse-battery-staple"),
    ];

    let init = run_cli(&["init", "Alice"], &envs, alice_dir.path());
    assert!(
        init.success,
        "init must work offline: stdout={} stderr={}",
        init.stdout, init.stderr
    );

    let export = run_cli(&["export", backup_str, "--full"], &envs, alice_dir.path());
    assert!(
        export.success,
        "full backup export must work offline: stdout={} stderr={}",
        export.stdout, export.stderr
    );

    let import = run_cli(&["import", backup_str, "--full"], &envs, restore_dir.path());
    assert!(
        import.success,
        "full backup import must work offline: stdout={} stderr={}",
        import.stdout, import.stderr
    );

    let sync = run_cli(&["sync"], &envs, restore_dir.path());
    assert!(
        !sync.success,
        "sync must be refused while Offline mode is enabled"
    );

    assert!(
        inner.recorded().is_empty(),
        "Offline mode must send zero requests to the relay: {:?}",
        inner.recorded()
    );
    assert!(
        outer.recorded().is_empty(),
        "Offline mode must send zero requests to the outer OHTTP hop: {:?}",
        outer.recorded()
    );
}
