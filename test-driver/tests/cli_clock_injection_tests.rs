// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for the `VAUCHI_TEST_CLOCK_EPOCH` seam: persisted
//! CLI state must follow the injected clock.

#![cfg(feature = "e2e-test-clock")]

mod common;

use std::process::{Command, Output};
use tempfile::TempDir;

/// Spawn the CLI against `data_dir` with extra environment, returning raw output.
fn vauchi_env(data_dir: &TempDir, env: &[(&str, &str)], args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_vauchi"));
    cmd.arg("--data-dir").arg(data_dir.path());
    cmd.arg("--relay").arg("ws://127.0.0.1:8080");
    for (key, value) in env {
        cmd.env(key, value);
    }
    cmd.args(args);
    cmd.output().expect("Failed to execute command")
}

/// Assert the command succeeds and return stdout.
fn vauchi_ok(data_dir: &TempDir, env: &[(&str, &str)], args: &[&str]) -> String {
    let output = vauchi_env(data_dir, env, args);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    assert!(
        output.status.success(),
        "Command {args:?} failed.\nStdout: {stdout}\nStderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
}

/// The E2E harness runs each CLI command as a separate process and pins
/// `VAUCHI_TEST_CLOCK_EPOCH` per invocation (clock-skew / longitudinal
/// scenarios). Persisted timestamps — here an activity-log row's
/// `created_at`, stamped by `drain_activity_log` — must reflect the
/// injected epoch, and the `activity` read window must filter against it.
// @internal
#[test]
fn activity_log_uses_injected_clock() {
    let data_dir = TempDir::new().expect("temp dir");
    vauchi_ok(&data_dir, &[], &["init", "Alice"]);

    // 1_700_000_000 = 2023-11-14T22:13:20Z.
    vauchi_ok(
        &data_dir,
        &[("VAUCHI_TEST_CLOCK_EPOCH", "1700000000")],
        &["card", "add", "email", "work", "alice@example.com"],
    );

    // Read the log with the clock pinned 100s after the write so the
    // row falls inside the `--since 60` window.
    let output = vauchi_ok(
        &data_dir,
        &[("VAUCHI_TEST_CLOCK_EPOCH", "1700000100")],
        &["activity", "--since", "60"],
    );
    assert!(
        output.contains("2023-11-14 22:13:20"),
        "activity should display the injected timestamp, got: {output}"
    );

    // Control: with the real clock the 2023 row is far outside the
    // 60-minute window, so nothing is shown.
    let output = vauchi_ok(&data_dir, &[], &["activity", "--since", "60"]);
    assert!(
        output.contains("No activity in the last 60 minutes"),
        "activity without injected clock should hide the 2023 row, got: {output}"
    );
}

/// The fixture reads the storage key from the files the default build
/// writes; a `secure-storage` build keeps it in the OS keychain instead.
#[cfg(not(feature = "secure-storage"))]
mod device_link {
    use super::common;
    use vauchi_core::crypto::SymmetricKey;
    use vauchi_core::{Vauchi, VauchiConfig};

    /// A day past the host clock: a registry stamped then is refused as
    /// being in the future (Core allows 60 s) unless the injected clock reads.
    fn a_day_ahead() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("host clock after 1970")
            .as_secs()
            + 86_400
    }

    struct PinnedClock(u64);

    impl vauchi_core::clock::Clock for PinnedClock {
        fn now(&self) -> std::time::SystemTime {
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(self.0)
        }
    }

    /// The storage key the default (file-key) build keeps in `data_dir`.
    fn file_storage_key(data_dir: &std::path::Path) -> SymmetricKey {
        use vauchi_core::storage::{FileKeyStorage, SecureStorage as _};

        let fallback: [u8; 32] = std::fs::read(data_dir.join(".fallback-key"))
            .expect("fallback key")
            .try_into()
            .expect("32-byte fallback key");
        let stored = FileKeyStorage::new(data_dir.join("keys"), SymmetricKey::from_bytes(fallback))
            .load_key("storage_key")
            .expect("read storage key")
            .expect("storage key present");
        SymmetricKey::from_bytes(stored.as_slice().try_into().expect("32-byte storage key"))
    }

    /// The CLI's database, opened in-process on a clock pinned to `at`.
    fn open_storage(cli: &common::Cli, at: u64) -> Vauchi {
        let config = VauchiConfig::with_storage_path(cli.data_dir().join("vauchi.db"))
            .with_storage_key(file_storage_key(cli.data_dir()));
        Vauchi::new_with(
            config,
            std::sync::Arc::new(PinnedClock(at)),
            vauchi_core::rng::OsSecureRng::shared(),
            None,
        )
        .expect("open CLI storage")
    }

    /// Gives the host a contact holding a device registry signed at `at`, as
    /// the relay would deliver it; the CLI has no offline path that stores
    /// one. Returns the contact's id and the registry's signing device.
    fn hold_contact_registry_signed_at(host: &common::Cli, at: u64) -> (String, [u8; 32]) {
        use vauchi_core::SigningKeyPair;
        use vauchi_core::card::ContactCard;
        use vauchi_core::contact::Contact;
        use vauchi_core::identity::{Identity, RegistryBroadcast};

        let vauchi = open_storage(host, at);
        let bob = Identity::create("Bob", at);
        let bob_device_key = SigningKeyPair::generate();
        let registry = bob.initial_device_registry_naming(*bob_device_key.public_key().as_bytes());
        let contact = Contact::from_exchange(
            *bob.signing_public_key(),
            ContactCard::new("Bob"),
            SymmetricKey::generate(),
            at,
        );
        let contact_id = contact.id().to_string();
        vauchi
            .storage()
            .contacts()
            .save_contact(&contact)
            .expect("save contact");
        let broadcast = RegistryBroadcast::signed_by_device(
            &registry,
            bob.signing_keypair(),
            *bob.device_id(),
            &bob_device_key,
            at,
        );
        vauchi
            .storage()
            .device()
            .save_contact_device_registry(
                &contact_id,
                &broadcast,
                bob.signing_public_key(),
                u64::MAX,
            )
            .expect("save contact device registry");
        (contact_id, *bob.device_id())
    }

    /// `device finish` opens a fresh database for the joining device and
    /// applies the host's sync payload there. The contact registries in that
    /// payload are checked against the joiner's clock, so the replacement must
    /// read the injected clock like every other command (vauchi/private#1636).
    // @internal
    #[test]
    fn device_finish_checks_synced_registries_against_injected_clock() {
        let at = a_day_ahead();
        let pinned = at.to_string();
        let env = [("VAUCHI_TEST_CLOCK_EPOCH", pinned.as_str())];
        let host = common::Cli::new();
        host.stdout_env(&["init", "Alice"], &env);
        let (bob_id, bob_device) = hold_contact_registry_signed_at(&host, at);
        let joiner = common::Cli::new();

        let qr = common::exchange_data(&host.stdout_env(&["device", "link"], &env));
        let request = common::exchange_data(&joiner.stdout_env(
            &["device", "join", &qr, "--device-name", "Second", "--yes"],
            &env,
        ));
        let response = common::exchange_data(
            &host.stdout_env(&["device", "complete", "--yes", &request], &env),
        );
        joiner.stdout_env(&["device", "finish", &response], &env);

        let contacts = joiner.stdout_env(&["contacts", "list"], &env);
        assert!(
            contacts.contains("Bob"),
            "the joined device must hold the synced contact, got: {contacts}"
        );
        let registry = open_storage(&joiner, at)
            .storage()
            .device()
            .load_contact_device_registry(&bob_id)
            .expect("read Bob's device registry")
            .expect("the joined device must hold Bob's device registry");
        assert_eq!(registry.signer_device_id(), Some(bob_device));
        assert_eq!(registry.timestamp(), at);
    }
}
