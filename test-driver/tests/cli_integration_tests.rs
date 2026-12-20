// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! CLI Integration Tests
//!
//! Tests trace to feature files:
//! - identity_management.feature
//! - contact_card_management.feature
//! - contact_exchange.feature
//! - visibility_labels.feature

use rstest::fixture;
use rstest::rstest;
use std::process::{Command, Output};
use tempfile::TempDir;

mod common;

#[path = "cli_integration/backup_default.rs"]
mod backup_default;
#[cfg(unix)]
#[path = "cli_integration/backup_overwrite.rs"]
mod backup_overwrite;

/// Helper to run CLI commands in an isolated data directory
struct CliTestContext {
    data_dir: TempDir,
    relay_url: String,
}

impl CliTestContext {
    fn new() -> Self {
        Self {
            data_dir: TempDir::new().expect("Failed to create temp dir"),
            relay_url: "ws://127.0.0.1:8080".to_string(),
        }
    }

    /// Run a CLI command and return the output.
    fn run(&self, args: &[&str]) -> Output {
        self.run_env(args, &[])
    }

    /// Run a CLI command with extra environment variables; secrets reach
    /// the CLI this way, never through argv (private#285).
    fn run_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vauchi"));
        cmd.arg("--data-dir")
            .arg(self.data_dir.path())
            .arg("--relay")
            .arg(&self.relay_url)
            .envs(envs.iter().copied());

        for arg in args {
            cmd.arg(arg);
        }

        cmd.output().expect("Failed to execute command")
    }

    /// Run a command and assert success
    fn run_success(&self, args: &[&str]) -> String {
        self.run_success_env(args, &[])
    }

    /// Run a command with extra environment variables and assert success.
    fn run_success_env(&self, args: &[&str], envs: &[(&str, &str)]) -> String {
        let output = self.run_env(args, envs);
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        assert!(
            output.status.success(),
            "Command {:?} failed.\nStdout: {}\nStderr: {}",
            args,
            stdout,
            stderr
        );
        stdout
    }

    /// Run a command with scripted stdin and assert success.
    ///
    /// Core-reducer commands read their input as plain lines, so a scripted
    /// run is the headless equivalent of an interactive session — an empty
    /// line activates the surface's primary action.
    fn run_success_with_stdin(&self, args: &[&str], stdin: &str) -> String {
        self.run_success_env_with_stdin(args, &[], stdin)
    }

    /// Run a command with extra environment variables and scripted stdin,
    /// and assert success.
    fn run_success_env_with_stdin(
        &self,
        args: &[&str],
        envs: &[(&str, &str)],
        stdin: &str,
    ) -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vauchi"));
        cmd.arg("--data-dir")
            .arg(self.data_dir.path())
            .arg("--relay")
            .arg(&self.relay_url)
            .envs(envs.iter().copied());
        for arg in args {
            cmd.arg(arg);
        }
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mut child = cmd.spawn().expect("Failed to spawn command");
        use std::io::Write as _;
        child
            .stdin
            .take()
            .expect("stdin piped")
            .write_all(stdin.as_bytes())
            .expect("write stdin");
        let output = child.wait_with_output().expect("Failed to await command");

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        assert!(
            output.status.success(),
            "Command {:?} failed.\nStdout: {}\nStderr: {}",
            args,
            stdout,
            stderr
        );
        stdout
    }

    /// Run a command and assert failure
    fn run_failure(&self, args: &[&str]) -> String {
        self.run_failure_env(args, &[])
    }

    /// Run a command with extra environment variables and assert failure.
    fn run_failure_env(&self, args: &[&str], envs: &[(&str, &str)]) -> String {
        let output = self.run_env(args, envs);
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        assert!(
            !output.status.success(),
            "Command {:?} should have failed but succeeded",
            args
        );
        stderr
    }

    /// Initialize identity with name
    fn init(&self, name: &str) -> String {
        self.run_success(&["init", name])
    }
}

/// rstest fixture: creates a fresh `CliTestContext` with an isolated temp dir.
#[fixture]
fn ctx() -> CliTestContext {
    CliTestContext::new()
}

// ===========================================================================
// Identity Management Tests
// Trace: features/identity_management.feature
// ===========================================================================

mod identity_management {
    use super::*;

    /// Trace: identity_management.feature - "Create new identity on first launch"
    // @scenario: identity_management:Create new identity on first launch
    #[test]
    fn test_init_creates_identity() {
        let ctx = CliTestContext::new();
        let output = ctx.init("Alice Smith");

        assert!(output.contains("Identity created: Alice Smith"));
        assert!(output.contains("Public ID:"));
    }

    /// Trace: identity_management.feature - "Set display name during identity setup"
    // @scenario: identity_management:Set display name during identity setup
    #[test]
    fn test_init_sets_display_name() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["card", "show"]);
        assert!(output.contains("Alice Smith"));
    }

    /// Trace: identity_management.feature - "Display name validation"
    // @scenario: identity_management:Display name validation
    /// M-1: Verify that empty-name init either fails or creates empty identity.
    #[test]
    fn test_init_empty_name_behavior() {
        let ctx = CliTestContext::new();
        let output = ctx.run(&["init", ""]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        if output.status.success() {
            // If accepted, the card should exist (even with empty name)
            let card = ctx.run_success(&["card", "show"]);
            assert!(
                !card.is_empty(),
                "Empty-name init succeeded but card show returned nothing"
            );
        } else {
            // If rejected, stderr should mention the name issue
            assert!(
                stderr.contains("empty")
                    || stderr.contains("name")
                    || stderr.contains("invalid")
                    || stderr.contains("required"),
                "Empty-name init failed but stderr is unclear: stdout={}, stderr={}",
                stdout,
                stderr
            );
        }
    }

    /// Trace: identity_management.feature - Cannot re-initialize
    // @scenario: identity_management:Cannot re-initialize without force
    #[test]
    fn test_init_already_initialized_fails() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let stderr = ctx.run_failure(&["init", "Bob Jones"]);
        assert!(stderr.contains("already initialized"));
    }

    /// Trace: identity_management.feature - Re-initialize with --force
    // @scenario: identity_management:Re-initialize with force flag
    #[test]
    fn test_init_force_overwrites_existing_identity() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["init", "--force", "Bob Jones"]);
        assert!(output.contains("Identity created: Bob Jones"));

        let card_output = ctx.run_success(&["card", "show"]);
        assert!(card_output.contains("Bob Jones"));
    }

    /// Trace: identity_management.feature - "Create encrypted identity backup"
    // @scenario: identity_management:Create encrypted identity backup
    #[test]
    fn test_export_creates_backup() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let backup_path = ctx.data_dir.path().join("backup.json");
        let output = ctx.run_success_env(
            &["export", backup_path.to_str().unwrap()],
            &[("VAUCHI_BACKUP_PASSWORD", "correct horse battery staple 42")],
        );

        assert!(output.contains("exported") || output.contains("Backup"));
        assert!(backup_path.exists());
    }

    /// Trace: identity_management.feature - "Restore identity from backup"
    // @scenario: identity_management:Restore identity from backup
    #[test]
    fn test_import_restores_identity() {
        let ctx1 = CliTestContext::new();
        ctx1.init("Alice Smith");

        let backup_path = ctx1.data_dir.path().join("backup.json");
        ctx1.run_success_env(
            &["export", backup_path.to_str().unwrap()],
            &[("VAUCHI_BACKUP_PASSWORD", "correct horse battery staple 42")],
        );

        let ctx2 = CliTestContext::new();
        let output = ctx2.run_success_env(
            &["import", backup_path.to_str().unwrap()],
            &[("VAUCHI_BACKUP_PASSWORD", "correct horse battery staple 42")],
        );

        assert!(
            output.contains("imported")
                || output.contains("restored")
                || output.contains("Identity")
        );

        let card_output = ctx2.run_success(&["card", "show"]);
        assert!(card_output.contains("Alice Smith"));
    }

    /// A failed overwrite restore (wrong password) must leave the existing
    /// install fully intact — validation happens before any local state is
    /// touched.
    // @internal
    #[test]
    fn test_import_wrong_password_preserves_existing_install() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let backup_path = ctx.data_dir.path().join("backup.json");
        ctx.run_success_env(
            &["export", backup_path.to_str().unwrap()],
            &[("VAUCHI_BACKUP_PASSWORD", "correct horse battery staple 42")],
        );

        let output = ctx.run_env(
            &["import", backup_path.to_str().unwrap(), "--yes"],
            &[("VAUCHI_BACKUP_PASSWORD", "definitely the wrong password")],
        );
        assert!(
            !output.status.success(),
            "import with wrong password should fail.\nStdout: {}",
            String::from_utf8_lossy(&output.stdout)
        );

        let card_output = ctx.run_success(&["card", "show"]);
        assert!(
            card_output.contains("Alice Smith"),
            "existing identity must survive a failed restore, got: {card_output}"
        );
    }

    /// Same guarantee for full backups: wrong password must not destroy
    /// contacts/labels/card along with the identity.
    // @internal
    #[test]
    fn test_import_full_wrong_password_preserves_existing_install() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let backup_path = ctx.data_dir.path().join("backup-full.json");
        ctx.run_success_env(
            &["export", backup_path.to_str().unwrap(), "--full"],
            &[("VAUCHI_BACKUP_PASSWORD", "correct horse battery staple 42")],
        );

        let output = ctx.run_env(
            &["import", backup_path.to_str().unwrap(), "--full", "--yes"],
            &[("VAUCHI_BACKUP_PASSWORD", "definitely the wrong password")],
        );
        assert!(
            !output.status.success(),
            "import --full with wrong password should fail.\nStdout: {}",
            String::from_utf8_lossy(&output.stdout)
        );

        let card_output = ctx.run_success(&["card", "show"]);
        assert!(
            card_output.contains("Alice Smith"),
            "existing identity must survive a failed full restore, got: {card_output}"
        );
    }

    /// A confirmed overwrite publishes a restored identity in place of the
    /// existing database, after restoring into fresh staged storage.
    // @internal
    #[test]
    fn test_import_full_confirmed_overwrite_replaces_identity() {
        let ctx1 = CliTestContext::new();
        ctx1.init("Alice Smith");
        let backup_path = ctx1.data_dir.path().join("backup-full.json");
        ctx1.run_success_env(
            &["export", backup_path.to_str().unwrap(), "--full"],
            &[("VAUCHI_BACKUP_PASSWORD", "correct horse battery staple 42")],
        );

        let ctx2 = CliTestContext::new();
        ctx2.init("Bob Jones");
        let output = ctx2.run_env(
            &["import", backup_path.to_str().unwrap(), "--full", "--yes"],
            &[("VAUCHI_BACKUP_PASSWORD", "correct horse battery staple 42")],
        );
        assert!(
            output.status.success(),
            "confirmed overwrite restore should succeed.\nStdout: {}\nStderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        let card_output = ctx2.run_success(&["card", "show"]);
        assert!(card_output.contains("Alice Smith"));
    }

    /// Identity state lives in core storage: no identity.json is written,
    /// and commands keep working without it.
    // @internal
    #[test]
    fn test_init_persists_identity_in_core_storage_only() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        assert!(
            !ctx.data_dir.path().join("identity.json").exists(),
            "identity.json must not be written — core storage owns identity"
        );
        let card_output = ctx.run_success(&["card", "show"]);
        assert!(card_output.contains("Alice Smith"));
    }

    /// Trace: identity_management.feature - "Identity verification via public key fingerprint"
    // @scenario: identity_management:Identity verification via public key fingerprint
    #[test]
    fn test_device_info_shows_fingerprint() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["device", "info"]);
        assert!(
            output.contains("Device") || output.contains("Public") || output.contains("ID"),
            "Expected device info, got: {}",
            output
        );
    }
}

// ===========================================================================
// Contact Card Management Tests
// Trace: features/contact_card_management.feature
// ===========================================================================

mod contact_card_management {
    use super::*;

    /// Trace: contact_card_management.feature - "Add a field of each type"
    // @scenario: contact_card_management:Add a phone number field
    // @scenario: contact_card_management:Add an email field
    // @scenario: contact_card_management:Add a website field
    // @scenario: contact_card_management:Add social media fields
    #[rstest]
    #[case::phone("phone", "Mobile", "+1-555-123-4567")]
    #[case::email("email", "Work", "alice@company.com")]
    #[case::website("website", "Personal", "https://alice.example.com")]
    #[case::social("social", "GitHub", "alicesmith")]
    fn test_card_add_field(
        ctx: CliTestContext,
        #[case] field_type: &str,
        #[case] label: &str,
        #[case] value: &str,
    ) {
        ctx.init("Alice Smith");

        ctx.run_success(&["card", "add", field_type, label, value]);

        let card = ctx.run_success(&["card", "show"]);
        assert!(
            card.contains(label) || card.contains(&label.to_lowercase()),
            "Card should contain label '{}', got: {}",
            label,
            card,
        );
        assert!(
            card.contains(value),
            "Card should contain value '{}', got: {}",
            value,
            card,
        );
    }

    /// Trace: contact_card_management.feature - "Edit an existing field value"
    // @scenario: contact_card_management:Edit an existing field value
    #[test]
    fn test_card_edit_field() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        ctx.run_success(&["card", "add", "phone", "Mobile", "+1-555-123-4567"]);
        ctx.run_success(&["card", "edit", "Mobile", "+1-555-999-8888"]);

        let card = ctx.run_success(&["card", "show"]);
        assert!(card.contains("+1-555-999-8888"));
        assert!(!card.contains("+1-555-123-4567"));
    }

    /// Trace: contact_card_management.feature - "Remove a field from contact card"
    // @scenario: contact_card_management:Remove a field from contact card
    #[test]
    fn test_card_remove_field() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        ctx.run_success(&["card", "add", "phone", "Mobile", "+1-555-123-4567"]);
        ctx.run_success(&["card", "remove", "Mobile"]);

        let card = ctx.run_success(&["card", "show"]);
        assert!(!card.contains("Mobile") || card.contains("No fields"));
    }

    /// Trace: contact_card_management.feature - "Update display name"
    // @scenario: contact_card_management:Update display name
    #[test]
    fn test_card_edit_name() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        ctx.run_success(&["card", "edit-name", "Alice S."]);

        let card = ctx.run_success(&["card", "show"]);
        assert!(card.contains("Alice S."));
    }

    /// Trace: contact_card_management.feature - Multiple fields
    // @scenario: contact_card_management:Add multiple fields to contact card
    #[test]
    fn test_card_multiple_fields() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        ctx.run_success(&["card", "add", "phone", "Mobile", "+1-555-123-4567"]);
        ctx.run_success(&["card", "add", "email", "Work", "alice@work.com"]);
        ctx.run_success(&["card", "add", "email", "Personal", "alice@personal.com"]);

        let card = ctx.run_success(&["card", "show"]);
        assert!(card.contains("Mobile"));
        assert!(card.contains("Work"));
        assert!(card.contains("Personal"));
    }
}

// ===========================================================================
// Contact Exchange Tests
// Trace: features/contact_exchange.feature
// ===========================================================================

mod contact_exchange {
    use super::*;

    fn exchange_data(output: &str) -> String {
        output
            .lines()
            .map(str::trim)
            .find(|line| {
                line.len() >= 20
                    && line
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '+' | '/' | '='))
            })
            .expect("exchange output contains QR data")
            .to_string()
    }

    /// Trace: contact_exchange.feature - "Generate exchange QR code"
    // @scenario: contact_exchange:Generate exchange QR code
    #[test]
    fn test_exchange_start_generates_data() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["exchange", "start"]);
        assert!(
            output.contains("wb://") || output.len() > 50,
            "Expected exchange data, got: {}",
            output
        );
    }

    /// Trace: contact_exchange.feature - "Successful QR code exchange"
    // @scenario: contact_exchange:Successful QR code exchange
    #[test]
    fn test_exchange_complete_flow() {
        let alice = CliTestContext::new();
        alice.init("Alice Smith");
        alice.run_success(&["card", "add", "email", "Work", "alice@work.com"]);

        let alice_exchange = alice.run_success(&["exchange", "start"]);
        let alice_data = exchange_data(&alice_exchange);

        let bob = CliTestContext::new();
        bob.init("Bob Jones");
        bob.run_success(&["card", "add", "phone", "Mobile", "+1-555-262-1234"]);

        let bob_exchange = bob.run_success(&["exchange", "start"]);
        let bob_data = exchange_data(&bob_exchange);

        assert!(alice.data_dir.path().join(".pending_qr_exchange").is_file());
        assert!(bob.data_dir.path().join(".pending_qr_exchange").is_file());

        bob.run_success(&["exchange", "complete", &alice_data]);
        alice.run_success(&["exchange", "complete", &bob_data]);

        assert!(!alice.data_dir.path().join(".pending_qr_exchange").exists());
        assert!(!bob.data_dir.path().join(".pending_qr_exchange").exists());

        assert!(
            alice
                .run_success(&["contacts", "list"])
                .contains("Bob Jones")
        );
        assert!(
            bob.run_success(&["contacts", "list"])
                .contains("Alice Smith")
        );
    }

    /// A second in-person exchange refreshes the pair's channel instead of
    /// leaving the newly-created QR exchange pending.
    // @scenario: contact_exchange:Repeat in-person exchange of the same pair
    #[test]
    fn test_exchange_complete_rekeys_existing_contact() {
        let alice = CliTestContext::new();
        alice.init("Alice Smith");
        let bob = CliTestContext::new();
        bob.init("Bob Jones");

        let alice_data = exchange_data(&alice.run_success(&["exchange", "start"]));
        let bob_data = exchange_data(&bob.run_success(&["exchange", "start"]));
        bob.run_success(&["exchange", "complete", &alice_data]);
        alice.run_success(&["exchange", "complete", &bob_data]);

        let alice_repeat = exchange_data(&alice.run_success(&["exchange", "start"]));
        let bob_repeat = exchange_data(&bob.run_success(&["exchange", "start"]));
        let bob_output = bob.run_success(&["exchange", "complete", &alice_repeat]);
        let alice_output = alice.run_success(&["exchange", "complete", &bob_repeat]);

        assert!(
            !bob_output.contains("already have this contact")
                && !alice_output.contains("already have this contact"),
            "repeat exchange must rekey rather than exit early: bob={bob_output:?}, alice={alice_output:?}"
        );
        assert!(
            !alice.data_dir.path().join(".pending_qr_exchange").exists()
                && !bob.data_dir.path().join(".pending_qr_exchange").exists(),
            "a completed repeat exchange must clear both pending QR sessions"
        );
    }

    /// Raw contact lists are a machine-readable CLI contract, so they must not
    /// include the human-facing list header.
    // @scenario: contact_exchange:Raw contact lists are valid JSON
    #[test]
    fn test_contacts_list_raw_is_json_only() {
        let alice = CliTestContext::new();
        alice.init("Alice Smith");
        let alice_data = exchange_data(&alice.run_success(&["exchange", "start"]));

        let bob = CliTestContext::new();
        bob.init("Bob Jones");
        let bob_data = exchange_data(&bob.run_success(&["exchange", "start"]));

        bob.run_success(&["exchange", "complete", &alice_data]);
        alice.run_success(&["exchange", "complete", &bob_data]);

        let raw = alice.run_success(&["--raw", "contacts", "list"]);
        let contacts: serde_json::Value =
            serde_json::from_str(&raw).expect("raw contacts list must be valid JSON");
        assert!(contacts.is_array());
        assert_eq!(contacts.as_array().expect("contacts is an array").len(), 1);
    }

    /// Trace: contact_exchange.feature - "Handle malformed QR code"
    // @scenario: contact_exchange:Handle malformed QR code
    #[test]
    fn test_exchange_complete_invalid_data() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let stderr = ctx.run_failure(&["exchange", "complete", "not-valid-exchange-data"]);
        assert!(
            stderr.contains("invalid")
                || stderr.contains("Invalid")
                || stderr.contains("failed")
                || stderr.contains("error"),
            "Expected error for invalid data, got: {}",
            stderr
        );
    }
}

// ===========================================================================
// Contacts Management Tests
// Trace: features/contacts_management.feature
// ===========================================================================

mod contacts_management {
    use super::*;

    /// Trace: contacts_management.feature - "List all contacts"
    // @scenario: contacts_management:View all contacts
    #[test]
    fn test_contacts_list_empty() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run(&["contacts", "list"]);
        let stdout = String::from_utf8_lossy(&output.stdout);

        assert_eq!(output.status.code(), Some(0));
        assert!(
            stdout.contains("No contacts yet. Exchange with someone using:"),
            "empty list must explain itself, got: {stdout}"
        );
        assert!(stdout.contains("vauchi exchange start"), "got: {stdout}");
    }

    /// The text listing is the Core-prepared surface rendered once:
    /// localized header, verification status, success exit.
    // @scenario: contacts_management:View all contacts
    #[test]
    fn test_contacts_list_text_is_the_prepared_surface() {
        let (alice, _bob) = super::contact_tags::exchanged_pair();

        let output = alice.run(&["contacts", "list"]);
        let stdout = String::from_utf8_lossy(&output.stdout);

        assert_eq!(output.status.code(), Some(0));
        assert!(stdout.contains("Contacts (1):"), "got: {stdout}");
        assert!(stdout.contains("Bob Jones"), "got: {stdout}");
        assert!(stdout.contains("Not verified"), "got: {stdout}");
    }

    /// `--json` is the Core-prepared vauchi.contacts.v1 document, identical
    /// to `--raw`, with nothing else on stdout.
    // @scenario: contact_exchange:Raw contact lists are valid JSON
    #[test]
    fn test_contacts_list_json_is_the_core_document() {
        let (alice, _bob) = super::contact_tags::exchanged_pair();

        let json = alice.run(&["--json", "contacts", "list"]);
        let raw = alice.run_success(&["--raw", "contacts", "list"]);
        let stdout = String::from_utf8_lossy(&json.stdout);

        assert_eq!(json.status.code(), Some(0));
        assert_eq!(stdout, raw);
        let contacts: serde_json::Value =
            serde_json::from_str(&stdout).expect("stdout is only the JSON document");
        let bob = &contacts.as_array().expect("array")[0];
        assert_eq!(bob["display_name"], "Bob Jones");
        assert_eq!(bob["fingerprint_verified"], false);
        assert_eq!(bob["recovery_trusted"], false);
        assert_eq!(bob["card"]["display_name"], "Bob Jones");
        // Bob's phone field was never made visible to Alice: new fields
        // default to hidden (ADR-054), so her copy of his card has none.
        assert_eq!(bob["card"]["fields"], serde_json::json!([]));
    }

    fn archive_only_contact(ctx: &CliTestContext) -> String {
        let listed: serde_json::Value =
            serde_json::from_str(&ctx.run_success(&["--json", "contacts", "list"]))
                .expect("contact document");
        let id = listed[0]["id"].as_str().expect("contact id").to_string();
        ctx.run_success(&["contacts", "archive", &id]);
        id
    }

    /// `--archived` is Core's archived invocation: the same v1 document,
    /// holding only archived contacts.
    // @scenario: contacts_management:View all contacts
    #[test]
    fn test_contacts_list_archived_json_is_the_core_document() {
        let (alice, _bob) = super::contact_tags::exchanged_pair();
        let bob_id = archive_only_contact(&alice);

        let archived = alice.run(&["--json", "contacts", "list", "--archived"]);
        let active = alice.run_success(&["--json", "contacts", "list"]);
        let document: serde_json::Value =
            serde_json::from_slice(&archived.stdout).expect("stdout is only the JSON document");

        assert_eq!(archived.status.code(), Some(0));
        assert_eq!(document.as_array().expect("array").len(), 1);
        assert_eq!(document[0]["id"], bob_id.as_str());
        assert_eq!(document[0]["display_name"], "Bob Jones");
        assert_eq!(
            active.trim(),
            "[]",
            "archived contacts leave the active list"
        );
    }

    // @scenario: contacts_management:View all contacts
    #[test]
    fn test_contacts_list_archived_text_uses_the_archived_header() {
        let (alice, _bob) = super::contact_tags::exchanged_pair();
        archive_only_contact(&alice);

        let output = alice.run(&["contacts", "list", "--archived"]);
        let stdout = String::from_utf8_lossy(&output.stdout);

        assert_eq!(output.status.code(), Some(0));
        assert!(stdout.contains("Archived contacts (1):"), "got: {stdout}");
        assert!(stdout.contains("Bob Jones"), "got: {stdout}");
    }

    /// #387: with an app password configured, the archived listing is as
    /// gated as the active one.
    // @scenario: contacts_management:View all contacts
    #[test]
    fn test_contacts_list_archived_requires_the_app_password() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success_with_stdin(&["duress", "setup"], common::DURESS_SETUP_ANSWERS);

        let refused = ctx.run(&["contacts", "list", "--archived"]);
        let allowed = ctx.run_env(
            &["contacts", "list", "--archived"],
            &[("VAUCHI_PIN", common::APP_PASSWORD)],
        );

        assert_eq!(refused.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("App password is configured"),
            "got: {}",
            String::from_utf8_lossy(&refused.stderr)
        );
        assert_eq!(allowed.status.code(), Some(0));
        assert!(
            String::from_utf8_lossy(&allowed.stdout).contains("Archived contacts (0):"),
            "got: {}",
            String::from_utf8_lossy(&allowed.stdout)
        );
    }

    /// Trace: contacts_management.feature - "Search contacts"
    // @scenario: contacts_management:Search contacts by name
    #[test]
    fn test_contacts_search() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["contacts", "search", "Bob"]);
        // With no contacts, should return empty or "not found"
        assert!(
            output.contains("No")
                || output.contains("not found")
                || output.is_empty()
                || output.contains("0"),
            "Unexpected search result: {}",
            output
        );
    }
}

// ===========================================================================
// Visibility Labels Tests
// Trace: features/visibility_labels.feature
// ===========================================================================

mod visibility_labels {
    use super::*;

    /// Trace: visibility_labels.feature - "Create a new visibility label"
    // @scenario: visibility_control:Create a new visibility label
    #[test]
    fn test_labels_create() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["labels", "create", "Family"]);
        assert!(
            output.contains("created") || output.contains("Family"),
            "Expected label created, got: {}",
            output
        );
    }

    /// Trace: visibility_labels.feature - "List labels"
    // @scenario: visibility_control:List visibility labels
    #[test]
    fn test_labels_list() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        ctx.run_success(&["labels", "create", "Family"]);
        ctx.run_success(&["labels", "create", "Friends"]);

        let output = ctx.run_success(&["labels", "list"]);
        assert!(output.contains("Family"));
        assert!(output.contains("Friends"));
    }

    /// Trace: visibility_labels.feature - "Cannot create duplicate label names"
    // @scenario: visibility_control:Cannot create duplicate label names
    #[test]
    fn test_labels_create_duplicate_fails() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        ctx.run_success(&["labels", "create", "Family"]);
        let stderr = ctx.run_failure(&["labels", "create", "Family"]);

        assert!(
            stderr.contains("exists") || stderr.contains("duplicate") || stderr.contains("already"),
            "Expected duplicate error, got: {}",
            stderr
        );
    }

    /// Trace: visibility_labels.feature - "Rename an existing label"
    // @scenario: visibility_control:Rename an existing label
    #[test]
    fn test_labels_rename() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        ctx.run_success(&["labels", "create", "Work"]);
        ctx.run_success(&["labels", "rename", "Work", "Colleagues"]);

        let output = ctx.run_success(&["labels", "list"]);
        assert!(output.contains("Colleagues"));
        assert!(!output.contains("Work") || output.contains("Colleagues"));
    }

    /// Trace: visibility_labels.feature - "Delete a label"
    // @scenario: visibility_control:Delete a label
    #[test]
    fn test_labels_delete() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        ctx.run_success(&["labels", "create", "Temporary"]);
        ctx.run_success(&["labels", "delete", "Temporary"]);

        let output = ctx.run_success(&["labels", "list"]);
        assert!(
            !output.contains("Temporary") || output.contains("No labels"),
            "Label should be deleted, got: {}",
            output
        );
    }

    /// Trace: visibility_labels.feature - "Show label details"
    // @scenario: visibility_control:Show label details
    #[test]
    fn test_labels_show() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        ctx.run_success(&["labels", "create", "Family"]);

        let output = ctx.run_success(&["labels", "show", "Family"]);
        assert!(output.contains("Family"));
    }

    /// Trace: visibility_labels.feature - "Per-group display name override"
    // @scenario: visibility_control:Per-group display name override
    #[test]
    fn test_labels_show_reports_unset_presentation_overrides_as_dash() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success(&["labels", "create", "Business"]);

        let output = ctx.run_success(&["labels", "show", "Business"]);

        assert!(output.contains("Presentation overrides:"), "got: {output}");
        assert!(output.contains("  Name: -\n"), "got: {output}");
        assert!(output.contains("  Bio: -\n"), "got: {output}");
        assert!(output.contains("  Avatar: -\n"), "got: {output}");
    }

    /// Trace: visibility_labels.feature - "Per-group display name override"
    // @scenario: visibility_control:Per-group display name override
    #[test]
    fn test_labels_set_name_then_clear_is_reflected_by_show() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success(&["labels", "create", "Business"]);

        ctx.run_success(&["labels", "set-name", "Business", "Dr. Egloff"]);
        let set = ctx.run_success(&["labels", "show", "Business"]);
        assert!(set.contains("  Name: Dr. Egloff\n"), "got: {set}");

        ctx.run_success(&["labels", "set-name", "Business", "--clear"]);
        let cleared = ctx.run_success(&["labels", "show", "Business"]);
        assert!(cleared.contains("  Name: -\n"), "got: {cleared}");
    }

    /// Trace: visibility_labels.feature - "Per-group display name override"
    // @scenario: visibility_control:Per-group display name override
    #[test]
    fn test_labels_set_name_rejects_blank_override() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success(&["labels", "create", "Business"]);

        let stderr = ctx.run_failure(&["labels", "set-name", "Business", "   "]);
        assert!(stderr.contains("empty"), "got: {stderr}");
    }

    /// Trace: visibility_labels.feature - "Per-group display name override"
    // @scenario: visibility_control:Per-group display name override
    #[test]
    fn test_labels_set_bio_then_clear_is_reflected_by_show() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success(&["labels", "create", "Business"]);

        ctx.run_success(&["labels", "set-bio", "Business", "Consultant"]);
        let set = ctx.run_success(&["labels", "show", "Business"]);
        assert!(set.contains("  Bio: Consultant\n"), "got: {set}");

        ctx.run_success(&["labels", "set-bio", "Business", "--clear"]);
        let cleared = ctx.run_success(&["labels", "show", "Business"]);
        assert!(cleared.contains("  Bio: -\n"), "got: {cleared}");
    }

    /// Trace: visibility_labels.feature - "Per-group display name override"
    // @scenario: visibility_control:Per-group display name override
    #[test]
    fn test_labels_set_avatar_from_file_then_clear_is_reflected_by_show() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success(&["labels", "create", "Business"]);
        let png_path = ctx.data_dir.path().join("avatar.png");
        std::fs::write(&png_path, ONE_PIXEL_PNG).expect("write avatar fixture");

        ctx.run_success(&[
            "labels",
            "set-avatar",
            "Business",
            png_path.to_str().unwrap(),
        ]);
        let set = ctx.run_success(&["labels", "show", "Business"]);
        let avatar_line = set
            .lines()
            .find(|l| l.starts_with("  Avatar: "))
            .unwrap_or_else(|| panic!("no avatar line, got: {set}"));
        let bytes: usize = avatar_line
            .trim_start_matches("  Avatar: ")
            .trim_end_matches(" bytes")
            .parse()
            .unwrap_or_else(|_| panic!("unparsable avatar line: {avatar_line}"));
        assert!(
            bytes > 0 && bytes <= 32_768,
            "normalized WebP must be 1..=32 KB, got {bytes}"
        );

        ctx.run_success(&["labels", "set-avatar", "Business", "--clear"]);
        let cleared = ctx.run_success(&["labels", "show", "Business"]);
        assert!(cleared.contains("  Avatar: -\n"), "got: {cleared}");
    }

    /// Trace: visibility_labels.feature - "Per-group display name override"
    // @scenario: visibility_control:Per-group display name override
    #[rstest]
    #[case::missing("missing.png", None)]
    #[case::empty("empty.png", Some(&[][..]))]
    #[case::not_an_image("text.png", Some(&b"not an image"[..]))]
    fn test_labels_set_avatar_rejects_unusable_file(
        #[case] file_name: &str,
        #[case] contents: Option<&[u8]>,
    ) {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success(&["labels", "create", "Business"]);
        let path = ctx.data_dir.path().join(file_name);
        if let Some(bytes) = contents {
            std::fs::write(&path, bytes).expect("write fixture");
        }

        let stderr = ctx.run_failure(&["labels", "set-avatar", "Business", path.to_str().unwrap()]);

        assert!(stderr.contains("avatar"), "got: {stderr}");
        let shown = ctx.run_success(&["labels", "show", "Business"]);
        assert!(
            shown.contains("  Avatar: -\n"),
            "override must stay unset, got: {shown}"
        );
    }

    /// A valid 1x1 RGB PNG; core normalizes it to WebP (ADR-042).
    const ONE_PIXEL_PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xd0,
        0x6a, 0x38, 0x01, 0x00, 0x02, 0x4a, 0x01, 0x73, 0x83, 0xc8, 0xd9, 0x65, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn exchange_data(output: &str) -> String {
        output
            .lines()
            .map(str::trim)
            .find(|line| {
                line.len() >= 20
                    && line
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '+' | '/' | '='))
            })
            .expect("exchange output contains QR data")
            .to_string()
    }

    /// Two initialized contexts that have completed an exchange, so each has
    /// the other as a contact and a "Work" card field to hold visibility
    /// overrides on.
    fn exchanged_pair_with_field() -> (CliTestContext, CliTestContext) {
        let alice = CliTestContext::new();
        alice.init("Alice Smith");
        alice.run_success(&["card", "add", "email", "Work", "alice@work.com"]);
        let alice_data = exchange_data(&alice.run_success(&["exchange", "start"]));

        let bob = CliTestContext::new();
        bob.init("Bob Jones");
        bob.run_success(&["card", "add", "email", "Work", "bob@work.com"]);
        let bob_data = exchange_data(&bob.run_success(&["exchange", "start"]));

        bob.run_success(&["exchange", "complete", &alice_data]);
        alice.run_success(&["exchange", "complete", &bob_data]);
        (alice, bob)
    }

    /// Symmetric in-person exchange assigns the X3DH initiator/responder
    /// roles deterministically by comparing the two (randomly generated)
    /// identity keys — "smaller = initiator"
    /// (`ExchangeSession::build_exchange_ratchet` in vauchi-core). Only the
    /// initiator can send right away; the responder's sending chain unblocks
    /// only once it receives the initiator's first message, which never
    /// happens here since these tests run no relay. Which of Alice/Bob wins
    /// that tiebreak is therefore unpredictable from the CLI, so this probes
    /// both sides with a real `hide` call and drives the rest of the test
    /// through whichever one can actually send.
    fn hide_work_field<'a>(
        alice: &'a CliTestContext,
        bob: &'a CliTestContext,
    ) -> (&'a CliTestContext, &'static str, String) {
        let attempt = alice.run(&["contacts", "hide", "Bob Jones", "Work"]);
        if attempt.status.success() {
            return (
                alice,
                "Bob Jones",
                String::from_utf8_lossy(&attempt.stdout).to_string(),
            );
        }
        let hidden = bob.run_success(&["contacts", "hide", "Alice Smith", "Work"]);
        (bob, "Alice Smith", hidden)
    }

    /// A per-contact hide sets an override; `clear-override` removes it so
    /// the field falls back to reporting as inherited (RG-10 harness need:
    /// `remove_contact_visibility_override` must be reachable from the CLI).
    // @scenario: visibility_control:Clear a per-contact visibility override
    #[test]
    fn test_contacts_clear_override_falls_back_to_inherited() {
        let (alice, bob) = exchanged_pair_with_field();
        let (actor, peer_name, hidden) = hide_work_field(&alice, &bob);

        assert!(
            hidden.contains(&format!("Hidden 'Work' field from {}", peer_name)),
            "Expected hide confirmation, got: {}",
            hidden
        );

        let visibility = actor.run_success(&["contacts", "visibility", peer_name]);
        assert!(
            visibility.contains("[override]") && visibility.contains("✗ hidden"),
            "Expected the override to be reported, got: {}",
            visibility
        );

        let cleared = actor.run_success(&["contacts", "clear-override", peer_name, "Work"]);
        assert!(
            cleared.contains(&format!(
                "Cleared visibility override for 'Work' on {}",
                peer_name
            )),
            "Expected clear-override confirmation, got: {}",
            cleared
        );

        let visibility = actor.run_success(&["contacts", "visibility", peer_name]);
        assert!(
            visibility.contains("[inherited]") && !visibility.contains("[override]"),
            "Expected the field to fall back to inherited visibility, got: {}",
            visibility
        );
    }
}

// ===========================================================================
// Device Management Tests
// Trace: features/device_management.feature
// ===========================================================================

mod device_management {
    use super::*;

    /// Trace: device_management.feature - "List linked devices"
    // @scenario: device_management:View linked devices
    #[test]
    fn test_device_list() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["device", "list"]);
        assert!(
            output.contains("Device") || output.contains("device") || output.contains("1"),
            "Expected device list, got: {}",
            output
        );
    }

    /// #469: linking hands the new device the identity, so `device link`
    /// needs the app PIN like any protected command.
    // @scenario: duress_pin:Enable duress mode
    #[test]
    fn test_device_link_requires_the_app_password() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success_with_stdin(&["duress", "setup"], common::DURESS_SETUP_ANSWERS);

        let refused = ctx.run(&["device", "link"]);
        let allowed = ctx.run_env(&["device", "link"], &[("VAUCHI_PIN", common::APP_PASSWORD)]);

        assert_eq!(refused.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("App password is configured"),
            "got: {}",
            String::from_utf8_lossy(&refused.stderr)
        );
        assert_eq!(allowed.status.code(), Some(0));
        assert!(
            String::from_utf8_lossy(&allowed.stdout).contains("Device link data"),
            "got: {}",
            String::from_utf8_lossy(&allowed.stdout)
        );
    }

    /// #469: with the duress PIN, linking fails like any failed link and no
    /// link data is printed or saved, so the identity never leaves.
    // @scenario: duress_pin:Enable duress mode
    #[test]
    fn test_device_link_with_the_duress_pin_fails_like_any_failed_link() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success_with_stdin(&["duress", "setup"], common::DURESS_SETUP_ANSWERS);

        let link = ctx.run_env(
            &["device", "link"],
            &[("VAUCHI_PIN", common::DURESS_PASSWORD)],
        );
        let complete = ctx.run_env(
            &["device", "complete", "request", "--yes"],
            &[("VAUCHI_PIN", common::DURESS_PASSWORD)],
        );
        let revoke = ctx.run_env(
            &["device", "revoke", "ab", "--yes"],
            &[("VAUCHI_PIN", common::DURESS_PASSWORD)],
        );

        assert_eq!(link.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&link.stderr)
                .contains("Device linking failed. Please try again."),
            "got: {}",
            String::from_utf8_lossy(&link.stderr)
        );
        assert!(!String::from_utf8_lossy(&link.stdout).contains("Device link data"));
        assert!(!ctx.data_dir.path().join(".pending_device_link").exists());
        assert_eq!(complete.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&complete.stderr)
                .contains("Device linking failed. Please try again."),
            "got: {}",
            String::from_utf8_lossy(&complete.stderr)
        );
        assert_eq!(revoke.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&revoke.stderr).contains("Device not found: ab"),
            "got: {}",
            String::from_utf8_lossy(&revoke.stderr)
        );
    }

    /// Trace: device_management.feature - "Generate device linking code"
    // @scenario: device_management:Generate device linking code
    /// M-5: Verify QR data structure, not just length.
    #[test]
    fn test_device_link_generates_qr() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["device", "link"]);
        let last_line = output.lines().last().unwrap_or("").trim();
        assert!(
            last_line.contains("wb://") || last_line.contains("vdl://") || last_line.len() > 50,
            "Expected device link data with protocol prefix or substantial base64, got: {}",
            output
        );
    }

    /// Trace: device_management.feature - "Lost device revocation"
    /// Scripted revocation (E2E harness, release-gate device-lifecycle
    /// matrix) needs a non-interactive confirmation like the other
    /// destructive device commands (`complete --yes`, `decommission
    /// --yes`); without it `device revoke` fails with "not a terminal".
    // @scenario: device_management:Lost device revocation
    #[test]
    fn test_device_revoke_yes_skips_confirmation() {
        /// Extract the base64 payload line from QR-ish command output
        /// (mirrors the e2e harness's `extract_qr_data`).
        fn payload_of(output: &str) -> &str {
            output
                .lines()
                .map(str::trim)
                .find(|line| {
                    line.len() >= 20
                        && !line.contains('█')
                        && !line.contains('▀')
                        && !line.contains('▄')
                        && line
                            .chars()
                            .all(|c| c.is_alphanumeric() || c == '+' || c == '/' || c == '=')
                })
                .expect("output should contain a base64 payload line")
        }

        let old = CliTestContext::new();
        old.init("Alice Smith");
        let new = CliTestContext::new();

        let link_qr = payload_of(&old.run_success(&["device", "link"])).to_string();
        let request = payload_of(&new.run_success(&[
            "device",
            "join",
            &link_qr,
            "--device-name",
            "Second",
            "--yes",
        ]))
        .to_string();
        let response =
            payload_of(&old.run_success(&["device", "complete", "--yes", &request])).to_string();
        new.run_success(&["device", "finish", &response]);

        let list = old.run_success(&["device", "list"]);
        let id_line = list
            .lines()
            .map(str::trim)
            .skip_while(|line| !line.starts_with("2. "))
            .find(|line| line.starts_with("ID: "))
            .expect("second device should have an ID line");
        let prefix = id_line
            .trim_start_matches("ID: ")
            .trim_end_matches('.')
            .to_string();

        let revoked = old.run_success(&["device", "revoke", &prefix, "--yes"]);
        assert!(
            revoked.contains("revoked") || revoked.contains("Revoked"),
            "Expected revocation confirmation, got: {revoked}"
        );

        let after = old.run_success(&["device", "list"]);
        assert!(
            after.contains("[revoked]"),
            "Revoked device must show revoked status, got: {after}"
        );
    }
}

// ===========================================================================
// Recovery Tests
// Trace: features/identity_management.feature (recovery scenarios)
// ===========================================================================

mod recovery {
    use super::*;

    /// Trace: Recovery settings
    // @scenario: identity_management:Configure recovery settings
    #[test]
    fn test_recovery_settings_show() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["recovery", "settings", "show"]);
        assert!(
            output.contains("recovery")
                || output.contains("Recovery")
                || output.contains("threshold")
                || output.contains("voucher"),
            "Expected recovery settings, got: {}",
            output
        );
    }

    /// Trace: Recovery settings can be configured
    // @scenario: identity_management:Configure recovery settings
    #[test]
    fn test_recovery_settings_set() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&[
            "recovery",
            "settings",
            "set",
            "--recovery",
            "3",
            "--verification",
            "2",
        ]);
        assert!(
            output.contains("updated") || output.contains("set") || output.contains("3"),
            "Expected settings update confirmation, got: {}",
            output
        );
    }

    /// Trace: Recovery status shows pending state
    // @scenario: identity_management:View recovery status
    #[test]
    fn test_recovery_status_no_claim() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["recovery", "status"]);
        assert!(
            output.contains("No")
                || output.contains("none")
                || output.contains("active")
                || output.contains("claim"),
            "Expected no active recovery, got: {}",
            output
        );
    }
}

// ===========================================================================
// Social Network Tests
// Trace: features/contact_card_management.feature (social registry)
// ===========================================================================

mod social {
    use super::*;

    /// Trace: contact_card_management.feature - "List available social networks"
    // @scenario: contact_card_management:List available social networks
    #[test]
    fn test_social_list() {
        let ctx = CliTestContext::new();

        let output = ctx.run_success(&["social", "list"]);
        assert!(
            output.contains("twitter")
                || output.contains("Twitter")
                || output.contains("github")
                || output.contains("GitHub")
        );
    }

    /// Trace: contact_card_management.feature - "Generate profile URL"
    // @scenario: contact_card_management:Generate social profile URL
    #[test]
    fn test_social_url() {
        let ctx = CliTestContext::new();

        let output = ctx.run_success(&["social", "url", "github", "octocat"]);
        assert!(output.contains("github.com") && output.contains("octocat"));
    }

    /// Trace: contact_card_management.feature - Search social networks
    // @scenario: contact_card_management:Search social networks
    #[test]
    fn test_social_list_search() {
        let ctx = CliTestContext::new();

        let output = ctx.run_success(&["social", "list", "git"]);
        assert!(
            output.contains("GitHub")
                || output.contains("github")
                || output.contains("GitLab")
                || output.contains("gitlab")
        );
    }
}

// ===========================================================================
// Sync Tests
// Trace: features/sync_updates.feature
// ===========================================================================

mod sync {
    use super::*;

    /// Trace: sync_updates.feature - Sync command runs (may fail without relay)
    // @scenario: sync_updates:Client initiates sync with relay
    /// M-3: Tightened assertion — must show sync-specific or relay-specific output.
    #[test]
    fn test_sync_command_executes() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        // Sync will fail without a running relay, but should execute and report
        let output = ctx.run(&["sync"]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let combined_lower = format!("{}{}", stdout, stderr).to_lowercase();

        // Must mention sync, relay, or connection — not just any English word
        assert!(
            combined_lower.contains("sync")
                || combined_lower.contains("relay")
                || combined_lower.contains("connect")
                || combined_lower.contains("websocket"),
            "Sync output should mention sync/relay/connection, got: stdout={}, stderr={}",
            stdout,
            stderr
        );
    }
}

// ===========================================================================
// Shell Completions Test
// ===========================================================================

mod completions {
    use super::*;

    /// Test completions generation works
    // @internal
    #[test]
    fn test_completions_bash() {
        let ctx = CliTestContext::new();
        let output = ctx.run_success(&["completions", "bash"]);
        assert!(output.contains("complete") || output.contains("_vauchi"));
    }

    /// Test completions for different shells
    // @internal
    #[test]
    fn test_completions_zsh() {
        let ctx = CliTestContext::new();
        let output = ctx.run_success(&["completions", "zsh"]);
        assert!(output.contains("compdef") || output.contains("_vauchi"));
    }
}

// ===========================================================================
// Contact Recovery Trust Tests
// Trace: features/contact_recovery.feature
// ===========================================================================

mod contact_recovery_trust {
    use super::*;

    /// Trace: contact_recovery.feature line 57 - "Mark contact as trusted for recovery"
    /// Tests that the trust command requires initialization.
    // @internal
    #[test]
    fn test_trust_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "trust", "some-id"]);
        assert!(stderr.contains("not initialized"));
    }

    /// Trace: contact_recovery.feature line 64 - "Remove recovery trust"
    /// Tests that the untrust command requires initialization.
    // @internal
    #[test]
    fn test_untrust_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "untrust", "some-id"]);
        assert!(stderr.contains("not initialized"));
    }

    /// Trace: contact_recovery.feature line 57 - "Mark contact as trusted"
    /// Tests that trust reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_trust_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "trust", "nonexistent"]);
        assert!(stderr.contains("not found"));
    }

    /// Trace: contact_recovery.feature line 64 - "Remove recovery trust"
    /// Tests that untrust reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_untrust_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "untrust", "nonexistent"]);
        assert!(stderr.contains("not found"));
    }

    /// Trace: contact_recovery.feature line 119 - "Warning when trusted contacts below threshold"
    /// Tests that recovery settings show displays trusted count.
    // @internal
    #[test]
    fn test_recovery_settings_shows_trusted_count() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let output = ctx.run_success(&["recovery", "settings", "show"]);
        assert!(output.contains("Trusted Contacts:"));
        assert!(output.contains("0"));
    }

    /// Tests that the help includes the trust/untrust subcommands.
    // @internal
    #[test]
    fn test_trust_untrust_in_help() {
        let ctx = CliTestContext::new();
        let output = ctx.run_success(&["contacts", "help"]);
        assert!(output.contains("trust") || output.contains("Trust"));
        assert!(output.contains("untrust") || output.contains("Untrust"));
    }
}

// ===========================================================================
// GDPR Commands Tests (Tracker #210)
// Trace: features/privacy_compliance.feature
// ===========================================================================

mod gdpr {
    use super::*;

    /// Trace: privacy_compliance.feature - "View consent status"
    // @internal
    #[test]
    fn test_gdpr_consent_status() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["gdpr", "consent-status"]);
        assert!(
            output.contains("consent")
                || output.contains("Consent")
                || output.contains("No consent"),
            "Expected consent status output, got: {}",
            output
        );
    }

    /// Trace: privacy_compliance.feature - "Grant consent for data processing"
    // @internal
    #[test]
    fn test_gdpr_grant_and_revoke_consent() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["gdpr", "grant-consent", "data_processing"]);
        assert!(
            output.contains("granted") || output.contains("Granted"),
            "Expected grant confirmation, got: {}",
            output
        );

        let revoke = ctx.run_success(&["gdpr", "revoke-consent", "data_processing"]);
        assert!(
            revoke.contains("revoked") || revoke.contains("Revoked"),
            "Expected revoke confirmation, got: {}",
            revoke
        );
    }

    /// Trace: privacy_compliance.feature - "View deletion status"
    // @internal
    #[test]
    fn test_gdpr_deletion_status() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["gdpr", "deletion-status"]);
        assert!(
            output.contains("No deletion") || output.contains("deletion"),
            "Expected deletion status, got: {}",
            output
        );
    }

    /// Trace: privacy_compliance.feature - "Export personal data"
    // @internal
    #[test]
    fn test_gdpr_export_data() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let export_path = ctx.data_dir.path().join("gdpr-export.json");
        let output = ctx.run_success(&["gdpr", "export", export_path.to_str().unwrap()]);
        assert!(
            output.contains("export") || output.contains("Export"),
            "Expected export confirmation, got: {}",
            output
        );
        assert!(export_path.exists(), "Export file should be created");

        let contents = std::fs::read_to_string(&export_path).unwrap();
        let parsed: serde_json::Value =
            serde_json::from_str(&contents).expect("Export should be valid JSON");
        assert!(parsed.is_object(), "Export should be a JSON object");
    }

    /// Trace: privacy_compliance.feature - "Export encrypted personal data"
    // @internal
    #[test]
    fn test_gdpr_export_encrypted() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let export_path = ctx.data_dir.path().join("gdpr-export.enc");
        let output = ctx.run_success_env(
            &["gdpr", "export", export_path.to_str().unwrap()],
            &[("VAUCHI_EXPORT_PASSWORD", "MyStr0ngP@ssword!")],
        );
        assert!(
            output.contains("export") || output.contains("Export"),
            "Expected export confirmation, got: {}",
            output
        );
        assert!(export_path.exists(), "Export file should be created");

        // Verify it's NOT plain JSON (it's encrypted binary)
        let contents = std::fs::read(&export_path).unwrap();
        assert_eq!(contents[0], 0x01, "First byte should be version 0x01");
        assert!(
            serde_json::from_slice::<serde_json::Value>(&contents).is_err(),
            "Encrypted export should not be valid JSON"
        );
    }

    /// Trace: privacy_compliance.feature - "Export personal data without encryption"
    /// SP-9: Verify that exporting without --password prints a security warning.
    // @internal
    #[test]
    fn test_export_data_without_password_prints_warning() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let export_path = ctx.data_dir.path().join("gdpr-unencrypted.json");
        let output = ctx.run_success(&["gdpr", "export", export_path.to_str().unwrap()]);

        assert!(
            output.contains("without encryption") || output.contains("--encrypt"),
            "Expected unencrypted export warning mentioning '--encrypt', got: {}",
            output
        );
    }

    /// Trace: privacy_compliance.feature - "Invalid consent type"
    // @internal
    #[test]
    fn test_gdpr_grant_invalid_consent_type() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let stderr = ctx.run_failure(&["gdpr", "grant-consent", "nonexistent_type"]);
        assert!(
            stderr.contains("Unknown") || stderr.contains("unknown") || stderr.contains("invalid"),
            "Expected unknown type error, got: {}",
            stderr
        );
    }

    /// Trace: privacy_compliance.feature - "Cancel deletion without scheduling"
    // @internal
    #[test]
    fn test_gdpr_cancel_deletion_not_scheduled() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        // Cancel when nothing scheduled — should fail or warn
        let output = ctx.run(&["gdpr", "cancel-deletion"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let combined = format!("{}{}", stdout, stderr).to_lowercase();
        assert!(
            combined.contains("no deletion")
                || combined.contains("not scheduled")
                || combined.contains("cancelled")
                || combined.contains("no active"),
            "Expected no-deletion message, got: {}",
            combined
        );
    }
}

// ===========================================================================
// Duress PIN Tests
// Trace: features/duress_mode.feature
// ===========================================================================

mod duress {
    use super::*;

    /// Trace: duress_mode.feature - "View duress status"
    // @scenario: duress_pin:View duress PIN status
    #[test]
    fn test_duress_status_default() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["duress", "status"]);
        assert!(
            output.contains("NOT SET"),
            "Duress should not be set by default, got: {}",
            output
        );
    }

    /// Trace: aha_moments.feature - "Milestones already seen are not replayed"
    // @scenario: aha_moments:Aha moment shows only once
    #[test]
    fn test_legacy_aha_tracker_is_adopted_not_replayed() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        // A pre-ADR-069 install recorded FirstContactAdded in its own file.
        let legacy = ctx.data_dir.path().join("aha_tracker.json");
        std::fs::write(&legacy, r#"{"seen":["FirstContactAdded"]}"#).expect("write legacy tracker");

        ctx.run_success(&["duress", "status"]);

        assert!(
            !legacy.exists(),
            "the legacy tracker must be consumed, or it is re-adopted on every command"
        );
        let output = ctx.run_success(&["contacts", "list"]);
        assert!(
            !output.contains('★'),
            "a milestone the user already saw must not replay after the migration, got: {}",
            output
        );
    }

    /// Trace: duress_mode.feature - "Enable duress password (requires app password)"
    // @scenario: duress_pin:Enable duress mode
    #[test]
    fn test_duress_setup_enables_duress_headlessly() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        // Core drives the step order; a blank line takes the primary action.
        // Without biometrics it is the password branch: app password,
        // confirm, save, set up, the app password again, the duress
        // password, its confirmation.
        ctx.run_success_with_stdin(&["duress", "setup"], common::DURESS_SETUP_ANSWERS);

        let output = ctx.run_success_env(
            &["duress", "status"],
            &[("VAUCHI_PIN", common::APP_PASSWORD)],
        );
        assert!(
            output.contains("Duress PIN:    ENABLED"),
            "duress setup must persist through the Core reducer, got: {}",
            output
        );
        assert!(
            output.contains("App Password:  ENABLED"),
            "the app-password precondition must have been satisfied first, got: {}",
            output
        );
    }

    /// Turning the duress PIN off runs Core's duress screen like setup does,
    /// so Core asks for the app password again before it changes anything
    /// (private#777).
    // @scenario: duress_mode :: Disable duress mode from settings
    #[test]
    fn test_duress_disable_turns_it_off_through_core_after_the_password() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success_with_stdin(&["duress", "setup"], common::DURESS_SETUP_ANSWERS);
        let pin = [("VAUCHI_PIN", common::APP_PASSWORD)];

        let disable = ctx.run_success_env_with_stdin(
            &["duress", "disable"],
            &pin,
            // Turn off, Disable, the app password at the step, confirm.
            &format!("4\n5\n{}\n\n", common::APP_PASSWORD),
        );

        assert!(
            disable.contains("Enter your password to change the duress PIN."),
            "Core's password step must run before the change, got: {}",
            disable
        );
        let output = ctx.run_success_env(&["duress", "status"], &pin);
        assert!(
            output.contains("Duress PIN:    NOT SET"),
            "disable must turn the duress PIN off, got: {}",
            output
        );
    }

    /// Trace: duress_mode.feature - "Disable when not enabled"
    // @scenario: duress_pin:Disable duress mode when not enabled
    #[test]
    fn test_duress_disable_when_not_enabled() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["duress", "disable"]);
        assert!(
            output.contains("not enabled") || output.contains("Not"),
            "Expected not-enabled message, got: {}",
            output
        );
    }

    /// Trace: duress_mode.feature - "Test auth without password"
    // @scenario: duress_pin:Test duress authentication
    #[test]
    fn test_duress_test_without_password() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let stderr = ctx.run_failure_env(&["duress", "test"], &[("VAUCHI_PIN", "1234")]);
        assert!(
            stderr.contains("password") || stderr.contains("Password"),
            "Expected password-required error, got: {}",
            stderr
        );
    }
}

// ===========================================================================
// Emergency Broadcast Tests
// Trace: features/emergency_broadcast.feature
// ===========================================================================

mod emergency {
    use super::*;

    /// Trace: emergency_broadcast.feature - "View emergency status"
    // @scenario: emergency_broadcast:View emergency broadcast status
    #[test]
    fn test_emergency_status_default() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["emergency", "status"]);
        assert!(
            output.contains("NOT CONFIGURED"),
            "Emergency should not be configured by default, got: {}",
            output
        );
    }

    /// Non-interactive configure: the e2e certification harness drives the
    /// CLI as a subprocess with no tty, so the flags must bypass every
    /// dialoguer prompt (record:
    /// 2026-07-24-duress-alert-e2e-coverage-gap).
    /// Trace: emergency_broadcast.feature - "Configure emergency broadcast contacts"
    // @scenario: emergency_broadcast:Configure emergency broadcast contacts
    #[test]
    fn test_emergency_configure_noninteractive_flags() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&[
            "emergency",
            "configure",
            "--contacts",
            "contact-under-test",
            "--message",
            "check on me",
        ]);
        assert!(
            output.contains("configured"),
            "non-interactive configure must succeed, got: {}",
            output
        );

        let status = ctx.run_success(&["emergency", "status"]);
        assert!(
            status.contains("CONFIGURED") && !status.contains("NOT CONFIGURED"),
            "status must be configured, got: {}",
            status
        );
        assert!(
            status.contains("1 contact(s)"),
            "status must count the configured contact, got: {}",
            status
        );
    }

    /// Trace: emergency_broadcast.feature - "Send emergency broadcast"
    // @scenario: emergency_broadcast:Send emergency broadcast
    #[test]
    fn test_emergency_send_defers_without_a_cohort_carrier() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");
        ctx.run_success(&[
            "emergency",
            "configure",
            "--contacts",
            "no-such-contact",
            "--message",
            "check on me",
        ]);

        let output = ctx.run(&["emergency", "send", "--yes"]);
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("send deferred"),
            "the retired mailbox carrier must not report a send: {error}"
        );
    }

    /// Trace: emergency_broadcast.feature - "View received alerts"
    // @scenario: duress_mode:Duress unlock sends silent alert to trusted contacts
    #[test]
    fn test_alerts_empty_when_none_received() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["alerts"]);
        assert!(
            output.contains("No pending alerts"),
            "alerts with none received must say so, got: {}",
            output
        );
    }

    /// Trace: emergency_broadcast.feature - "Disable when not configured"
    // @scenario: emergency_broadcast:Disable emergency broadcast
    #[test]
    fn test_emergency_disable_when_not_configured() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let output = ctx.run_success(&["emergency", "disable"]);
        assert!(
            output.contains("not configured") || output.contains("Not"),
            "Expected not-configured message, got: {}",
            output
        );
    }
}

// ===========================================================================
// CRIT-08: "Not Initialized" Guard — Parameterized Tests
// All command groups should fail gracefully when identity is not initialized.
// ===========================================================================

mod not_initialized_guard {
    use super::*;

    fn assert_not_initialized(ctx: &CliTestContext, args: &[&str]) {
        let output = ctx.run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "Command {:?} should fail when not initialized, but succeeded",
            args
        );
        assert!(
            stderr.contains("not initialized") || stderr.contains("Not initialized"),
            "Command {:?} should mention 'not initialized', got stderr: {}",
            args,
            stderr
        );
    }

    // @internal
    #[test]
    fn test_card_requires_init() {
        let ctx = CliTestContext::new();
        assert_not_initialized(&ctx, &["card", "show"]);
    }

    // @internal
    #[test]
    fn test_contacts_requires_init() {
        let ctx = CliTestContext::new();
        assert_not_initialized(&ctx, &["contacts", "list"]);
    }

    // @internal
    #[test]
    fn test_exchange_requires_init() {
        let ctx = CliTestContext::new();
        assert_not_initialized(&ctx, &["exchange", "start"]);
    }

    // @internal
    #[test]
    fn test_device_requires_init() {
        let ctx = CliTestContext::new();
        assert_not_initialized(&ctx, &["device", "list"]);
    }

    // @internal
    #[test]
    fn test_labels_requires_init() {
        let ctx = CliTestContext::new();
        assert_not_initialized(&ctx, &["labels", "list"]);
    }

    // @internal
    #[test]
    fn test_sync_requires_init() {
        let ctx = CliTestContext::new();
        assert_not_initialized(&ctx, &["sync"]);
    }

    // @internal
    #[test]
    fn test_gdpr_requires_init() {
        let ctx = CliTestContext::new();
        assert_not_initialized(&ctx, &["gdpr", "consent-status"]);
    }

    // @internal
    #[test]
    fn test_duress_requires_init() {
        let ctx = CliTestContext::new();
        assert_not_initialized(&ctx, &["duress", "status"]);
    }

    // @internal
    #[test]
    fn test_emergency_requires_init() {
        let ctx = CliTestContext::new();
        assert_not_initialized(&ctx, &["emergency", "status"]);
    }

    // @internal
    #[test]
    fn test_recovery_requires_init() {
        let ctx = CliTestContext::new();
        assert_not_initialized(&ctx, &["recovery", "status"]);
    }
}

// ===========================================================================
// Recovery Additional Tests
// Trace: features/contact_recovery.feature
// ===========================================================================

mod recovery_additional {
    use super::*;

    /// Trace: contact_recovery.feature - "Show recovery proof when none exists"
    // @internal
    #[test]
    fn test_recovery_proof_no_proof() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        // No proof exists — command should fail with informative message
        let stderr = ctx.run_failure(&["recovery", "proof"]);
        assert!(
            stderr.contains("No recovery proof")
                || stderr.contains("not found")
                || stderr.contains("claim"),
            "Expected no-proof message, got: {}",
            stderr
        );
    }

    /// Trace: contact_recovery.feature - "Claim with invalid hex"
    // @internal
    #[test]
    fn test_recovery_claim_invalid_hex() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let stderr = ctx.run_failure(&["recovery", "claim", "not-valid-hex"]);
        assert!(
            stderr.contains("invalid")
                || stderr.contains("Invalid")
                || stderr.contains("hex")
                || stderr.contains("Odd")
                || stderr.contains("error"),
            "Expected hex decode error, got: {}",
            stderr
        );
    }

    /// Trace: contact_recovery.feature - "Add invalid voucher data"
    // @internal
    #[test]
    fn test_recovery_add_voucher_invalid() {
        let ctx = CliTestContext::new();
        ctx.init("Alice Smith");

        let stderr = ctx.run_failure(&["recovery", "add-voucher", "invalid-base64-data"]);
        assert!(
            stderr.contains("invalid")
                || stderr.contains("Invalid")
                || stderr.contains("decode")
                || stderr.contains("error"),
            "Expected decode error, got: {}",
            stderr
        );
    }
}

// ===========================================================================
// Block/Unblock Contact Tests
// Trace: features/contacts_management.feature
// ===========================================================================

mod block_unblock {
    use super::*;

    /// Trace: contacts_management.feature - "Block a contact"
    /// Tests that the block command requires initialization.
    // @internal
    #[test]
    fn test_block_contact_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "block", "some-id"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Block a contact"
    /// Tests that block reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_block_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "block", "nonexistent"]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Unblock a contact"
    /// Tests that the unblock command requires initialization.
    // @internal
    #[test]
    fn test_unblock_contact_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "unblock", "some-id"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Unblock a contact"
    /// Tests that unblock reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_unblock_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "unblock", "nonexistent"]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "View blocked contacts"
    /// Tests that list-blocked requires initialization.
    // @internal
    #[test]
    fn test_list_blocked_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "list-blocked"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "View blocked contacts"
    /// Tests that list-blocked shows empty message when no contacts are blocked.
    // @internal
    #[test]
    fn test_list_blocked_shows_empty_when_none_blocked() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let output = ctx.run_success(&["contacts", "list-blocked"]);
        assert!(
            output.contains("No blocked contacts"),
            "Expected 'No blocked contacts' message, got: {}",
            output
        );
    }

    /// Tests that the help includes block/unblock/list-blocked subcommands.
    // @internal
    #[test]
    fn test_block_unblock_in_help() {
        let ctx = CliTestContext::new();
        let output = ctx.run_success(&["contacts", "help"]);
        assert!(
            output.contains("block") || output.contains("Block"),
            "Help should mention block, got: {}",
            output
        );
        assert!(
            output.contains("unblock") || output.contains("Unblock"),
            "Help should mention unblock, got: {}",
            output
        );
        assert!(
            output.contains("list-blocked") || output.contains("ListBlocked"),
            "Help should mention list-blocked, got: {}",
            output
        );
    }
}

// ===========================================================================
// Favorite/Unfavorite Contact Tests
// Trace: features/contacts_management.feature
// ===========================================================================

mod favorite_unfavorite {
    use super::*;

    /// Trace: contacts_management.feature - "Favorite a contact"
    /// Tests that the favorite command requires initialization.
    // @internal
    #[test]
    fn test_favorite_contact_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "favorite", "some-id"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Favorite a contact"
    /// Tests that favorite reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_favorite_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "favorite", "nonexistent"]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Unfavorite a contact"
    /// Tests that the unfavorite command requires initialization.
    // @internal
    #[test]
    fn test_unfavorite_contact_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "unfavorite", "some-id"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Unfavorite a contact"
    /// Tests that unfavorite reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_unfavorite_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "unfavorite", "nonexistent"]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Tests that the help includes favorite/unfavorite subcommands.
    // @internal
    #[test]
    fn test_favorite_unfavorite_in_help() {
        let ctx = CliTestContext::new();
        let output = ctx.run_success(&["contacts", "help"]);
        assert!(
            output.contains("favorite") || output.contains("Favorite"),
            "Help should mention favorite, got: {}",
            output
        );
        assert!(
            output.contains("unfavorite") || output.contains("Unfavorite"),
            "Help should mention unfavorite, got: {}",
            output
        );
    }
}

// ===========================================================================
// Export Contact vCard Tests
// Trace: contacts_management.feature lines 277-282
// ===========================================================================

mod export_vcard {
    use super::*;
    #[allow(unused_imports)]
    use std::fs;
    #[allow(unused_imports)]
    use std::path::Path;

    /// Trace: contacts_management.feature - "Export contact to vCard"
    /// Tests that the export command requires initialization.
    // @internal
    #[test]
    fn test_export_contact_requires_init() {
        let ctx = CliTestContext::new();
        let output_path = ctx.data_dir.path().join("contact.vcf");
        let stderr = ctx.run_failure(&[
            "contacts",
            "export",
            "some-id",
            output_path.to_str().unwrap(),
        ]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Export contact to vCard"
    /// Tests that export reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_export_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let output_path = ctx.data_dir.path().join("contact.vcf");
        let stderr = ctx.run_failure(&[
            "contacts",
            "export",
            "nonexistent",
            output_path.to_str().unwrap(),
        ]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Tests that the help includes export subcommand.
    // @internal
    #[test]
    fn test_export_in_help() {
        let ctx = CliTestContext::new();
        let output = ctx.run_success(&["contacts", "help"]);
        assert!(
            output.contains("export") || output.contains("Export"),
            "Help should mention export, got: {}",
            output
        );
    }
}

// ===========================================================================
// Personal Notes Tests
// Trace: features/contacts_management.feature @notes @implemented
// ===========================================================================

mod personal_notes {
    use super::*;

    /// Trace: contacts_management.feature - "Add personal note to contact"
    /// Tests that add-note requires initialization.
    // @internal
    #[test]
    fn test_add_note_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "add-note", "some-id", "My note"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Add personal note to contact"
    /// Tests that add-note reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_add_note_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "add-note", "nonexistent", "My note"]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Show personal note for contact"
    /// Tests that show-note requires initialization.
    // @internal
    #[test]
    fn test_show_note_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "show-note", "some-id"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Show personal note for contact"
    /// Tests that show-note reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_show_note_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "show-note", "nonexistent"]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Edit contact note"
    /// Tests that edit-note requires initialization.
    // @internal
    #[test]
    fn test_edit_note_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "edit-note", "some-id", "New note"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Edit contact note"
    /// Tests that edit-note reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_edit_note_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "edit-note", "nonexistent", "New note"]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Delete contact note"
    /// Tests that delete-note requires initialization.
    // @internal
    #[test]
    fn test_delete_note_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "delete-note", "some-id"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Trace: contacts_management.feature - "Delete contact note"
    /// Tests that delete-note reports contact not found for unknown ID.
    // @internal
    #[test]
    fn test_delete_note_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "delete-note", "nonexistent"]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Tests that the help includes personal note subcommands.
    // @internal
    #[test]
    fn test_personal_notes_in_help() {
        let ctx = CliTestContext::new();
        let output = ctx.run_success(&["contacts", "help"]);
        assert!(
            output.contains("add-note") || output.contains("AddNote"),
            "Help should mention add-note, got: {}",
            output
        );
        assert!(
            output.contains("show-note") || output.contains("ShowNote"),
            "Help should mention show-note, got: {}",
            output
        );
        assert!(
            output.contains("edit-note") || output.contains("EditNote"),
            "Help should mention edit-note, got: {}",
            output
        );
        assert!(
            output.contains("delete-note") || output.contains("DeleteNote"),
            "Help should mention delete-note, got: {}",
            output
        );
    }
}

// ===========================================================================
// Contact Merge, Duplicates & Limit Tests (SP-12a)
// Trace: features/contacts_management.feature
// ===========================================================================

mod contact_merge_duplicates_limit {
    use super::*;

    /// Tests that the merge command requires initialization.
    // @internal
    #[test]
    fn test_merge_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "merge", "Alice", "Bob"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Tests that merge reports contact not found for unknown contacts.
    // @internal
    #[test]
    fn test_merge_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "merge", "nonexistent1", "nonexistent2"]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Tests that the duplicates command requires initialization.
    // @internal
    #[test]
    fn test_duplicates_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "duplicates"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Tests that duplicates with no contacts returns helpful message.
    // @internal
    #[test]
    fn test_duplicates_no_contacts() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let output = ctx.run_success(&["contacts", "duplicates"]);
        assert!(
            output.contains("at least 2") || output.contains("No potential"),
            "Expected helpful message about needing contacts, got: {}",
            output
        );
    }

    /// Tests that dismiss-duplicate requires initialization.
    // @internal
    #[test]
    fn test_dismiss_duplicate_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "dismiss-duplicate", "contact1", "contact2"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Tests that dismiss-duplicate reports contact not found.
    // @internal
    #[test]
    fn test_dismiss_duplicate_contact_not_found() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&[
            "contacts",
            "dismiss-duplicate",
            "nonexistent1",
            "nonexistent2",
        ]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Tests that undismiss-duplicate requires initialization.
    // @internal
    #[test]
    fn test_undismiss_duplicate_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "undismiss-duplicate", "contact1", "contact2"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Tests that the limit command requires initialization.
    // @internal
    #[test]
    fn test_limit_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["contacts", "limit"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Tests that limit shows current limit after initialization.
    // @internal
    #[test]
    fn test_limit_show_default() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let output = ctx.run_success(&["contacts", "limit"]);
        assert!(
            output.contains("10000") || output.contains("0 / 10000") || output.contains("limit"),
            "Expected contact limit info, got: {}",
            output
        );
    }

    /// Tests that limit --set updates the limit.
    // @internal
    #[test]
    fn test_limit_set_value() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let output = ctx.run_success(&["contacts", "limit", "--set", "500"]);
        assert!(
            output.contains("500") || output.contains("set"),
            "Expected confirmation of new limit, got: {}",
            output
        );
    }

    /// Tests that limit --set 0 is rejected.
    // @internal
    #[test]
    fn test_limit_set_zero_rejected() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "limit", "--set", "0"]);
        assert!(
            stderr.contains("at least 1") || stderr.contains("must be"),
            "Expected validation error for limit=0, got: {}",
            stderr
        );
    }

    /// Tests that help includes the new SP-12a subcommands.
    // @internal
    #[test]
    fn test_sp12a_commands_in_help() {
        let ctx = CliTestContext::new();
        let output = ctx.run_success(&["contacts", "help"]);

        assert!(
            output.contains("merge") || output.contains("Merge"),
            "Help should mention merge, got: {}",
            output
        );
        assert!(
            output.contains("duplicates") || output.contains("Duplicates"),
            "Help should mention duplicates, got: {}",
            output
        );
        assert!(
            output.contains("dismiss-duplicate") || output.contains("DismissDuplicate"),
            "Help should mention dismiss-duplicate, got: {}",
            output
        );
        assert!(
            output.contains("limit") || output.contains("Limit"),
            "Help should mention limit, got: {}",
            output
        );
    }
}

// ===========================================================================
// Contact Tags Tests
// Tags are owner-private vocabulary: they sync to linked devices but are
// never shared with contacts (ADR-051, RG-10 certification leg).
// ===========================================================================

mod contact_tags {
    use super::*;

    fn exchange_data(output: &str) -> String {
        output
            .lines()
            .map(str::trim)
            .find(|line| {
                line.len() >= 20
                    && line
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '+' | '/' | '='))
            })
            .expect("exchange output contains QR data")
            .to_string()
    }

    /// Two initialized contexts that have completed an exchange, so Alice
    /// has Bob as a contact to tag.
    pub(super) fn exchanged_pair() -> (CliTestContext, CliTestContext) {
        let alice = CliTestContext::new();
        alice.init("Alice Smith");
        alice.run_success(&["card", "add", "email", "Work", "alice@work.com"]);
        let alice_data = exchange_data(&alice.run_success(&["exchange", "start"]));

        let bob = CliTestContext::new();
        bob.init("Bob Jones");
        bob.run_success(&["card", "add", "phone", "Mobile", "+1-555-262-1234"]);
        let bob_data = exchange_data(&bob.run_success(&["exchange", "start"]));

        bob.run_success(&["exchange", "complete", &alice_data]);
        alice.run_success(&["exchange", "complete", &bob_data]);
        (alice, bob)
    }

    /// Tests that tags create requires initialization.
    // @internal
    #[test]
    fn test_tags_create_requires_init() {
        let ctx = CliTestContext::new();
        let stderr = ctx.run_failure(&["tags", "create", "work"]);
        assert!(
            stderr.contains("not initialized"),
            "Expected 'not initialized' message, got: {}",
            stderr
        );
    }

    /// Tests that listing tags on a fresh identity reports none.
    // @internal
    #[test]
    fn test_tags_list_empty() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");
        let output = ctx.run_success(&["tags", "list"]);
        assert!(
            output.contains("No tags defined"),
            "Expected empty-tags hint, got: {}",
            output
        );
    }

    /// Tests create-then-list roundtrip.
    // @internal
    #[test]
    fn test_tags_create_and_list() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");
        let output = ctx.run_success(&["tags", "create", "work"]);
        assert!(
            output.contains("Created tag 'work'"),
            "Expected creation confirmation, got: {}",
            output
        );
        let list = ctx.run_success(&["tags", "list"]);
        assert!(list.contains("work"), "Expected tag in list, got: {}", list);
        assert!(
            list.contains("Contacts: 0"),
            "Expected empty membership, got: {}",
            list
        );
    }

    /// Tests tagging a contact updates the membership listing.
    // @internal
    #[test]
    fn test_tags_add_and_remove_contact() {
        let (alice, _bob) = exchanged_pair();

        let output = alice.run_success(&["tags", "add-contact", "climbing", "Bob Jones"]);
        assert!(
            output.contains("Added tag 'climbing' to Bob Jones"),
            "Expected add confirmation, got: {}",
            output
        );
        let list = alice.run_success(&["tags", "list"]);
        assert!(
            list.contains("Contacts: 1"),
            "Expected one member, got: {}",
            list
        );

        let output = alice.run_success(&["tags", "remove-contact", "climbing", "Bob Jones"]);
        assert!(
            output.contains("Removed tag 'climbing' from Bob Jones"),
            "Expected removal confirmation, got: {}",
            output
        );
        let list = alice.run_success(&["tags", "list"]);
        assert!(
            list.contains("Contacts: 0"),
            "Expected empty membership after removal, got: {}",
            list
        );
    }

    /// Tests that adding a tag to an unknown contact fails.
    // @internal
    #[test]
    fn test_tags_add_contact_unknown_contact_fails() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");
        let stderr = ctx.run_failure(&["tags", "add-contact", "work", "nonexistent"]);
        assert!(
            stderr.contains("not found"),
            "Expected 'not found' message, got: {}",
            stderr
        );
    }

    /// Tests delete removes the tag from the listing.
    // @internal
    #[test]
    fn test_tags_delete() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");
        ctx.run_success(&["tags", "create", "temp"]);
        let output = ctx.run_success(&["tags", "delete", "temp"]);
        assert!(
            output.contains("Deleted tag 'temp'"),
            "Expected deletion confirmation, got: {}",
            output
        );
        let list = ctx.run_success(&["tags", "list"]);
        assert!(
            list.contains("No tags defined"),
            "Expected no tags after deletion, got: {}",
            list
        );
    }

    /// Tests that deleting an unknown tag fails.
    // @internal
    #[test]
    fn test_tags_delete_unknown_fails() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");
        let stderr = ctx.run_failure(&["tags", "delete", "nope"]);
        assert!(
            stderr.contains("Tag not found"),
            "Expected 'Tag not found' message, got: {}",
            stderr
        );
    }

    /// `--locale` must reach FAQ *content*, not only the surrounding chrome.
    ///
    /// Asserts the English source string is absent rather than pinning the
    /// German copy, so re-wording a translation cannot fail this test.
    // @internal
    #[test]
    fn test_faq_list_content_honours_locale() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let english_question = "What happens if I lose my phone?";
        let en = ctx.run_success(&["--locale", "en", "faq", "list"]);
        assert!(
            en.contains(english_question),
            "English run should show the English question, got: {}",
            en
        );

        let de = ctx.run_success(&["--locale", "de", "faq", "list"]);
        assert!(
            !de.contains(english_question),
            "German run still renders the English question, so --locale never \
             reached the FAQ content: {}",
            de
        );
    }
}

mod ignore_unignore {
    use super::*;

    fn only_contact_id(ctx: &CliTestContext) -> String {
        let listed: serde_json::Value =
            serde_json::from_str(&ctx.run_success(&["--json", "contacts", "list"]))
                .expect("contact document");
        listed[0]["id"].as_str().expect("contact id").to_string()
    }

    fn raw_contact(ctx: &CliTestContext, id: &str) -> serde_json::Value {
        let stdout = ctx.run_success(&["--raw", "contacts", "show", id]);
        serde_json::from_str(&stdout)
            .unwrap_or_else(|e| panic!("raw contact document: {e}; got: {stdout}"))
    }

    // @scenario: release_privacy_multidevice_certification :: Ignoring a contact removes attention but keeps continuity
    #[test]
    fn test_ignored_contact_stays_listed_and_reports_ignored() {
        let (alice, _bob) = super::contact_tags::exchanged_pair();
        let bob_id = only_contact_id(&alice);

        let stdout = alice.run_success(&["contacts", "ignore", &bob_id]);
        let listed: serde_json::Value =
            serde_json::from_str(&alice.run_success(&["--json", "contacts", "list"]))
                .expect("contact document");
        let bob = raw_contact(&alice, &bob_id);

        assert!(
            stdout.contains("Ignored contact: Bob Jones"),
            "got: {stdout}"
        );
        assert_eq!(listed[0]["display_name"], "Bob Jones");
        assert_eq!(bob["ignored"], true);
        assert_eq!(bob["archived"], false);
        assert_eq!(bob["blocked"], false);
    }

    // @scenario: release_privacy_multidevice_certification :: Ignoring a contact removes attention but keeps continuity
    #[test]
    fn test_unignore_restores_the_contact() {
        let (alice, _bob) = super::contact_tags::exchanged_pair();
        let bob_id = only_contact_id(&alice);
        alice.run_success(&["contacts", "ignore", &bob_id]);

        let stdout = alice.run_success(&["contacts", "unignore", &bob_id]);

        assert!(
            stdout.contains("Unignored contact: Bob Jones"),
            "got: {stdout}"
        );
        assert_eq!(raw_contact(&alice, &bob_id)["ignored"], false);
    }

    // @scenario: release_privacy_multidevice_certification :: Ignoring a contact removes attention but keeps continuity
    #[test]
    fn test_ignore_unknown_contact_fails() {
        let ctx = CliTestContext::new();
        ctx.init("Alice");

        let stderr = ctx.run_failure(&["contacts", "ignore", "nonexistent"]);

        assert!(stderr.contains("not found"), "got: {stderr}");
    }

    // @scenario: contacts_management:View all contacts
    #[test]
    fn test_raw_contact_reports_archived_and_blocked_state() {
        let (alice, _bob) = super::contact_tags::exchanged_pair();
        let bob_id = only_contact_id(&alice);
        let fresh = raw_contact(&alice, &bob_id);

        alice.run_success(&["contacts", "archive", &bob_id]);
        let archived = raw_contact(&alice, &bob_id);
        alice.run_success(&["contacts", "block", &bob_id]);
        let blocked = raw_contact(&alice, &bob_id);

        assert_eq!(fresh["archived"], false);
        assert_eq!(fresh["blocked"], false);
        assert_eq!(archived["archived"], true);
        assert_eq!(blocked["blocked"], true);
    }
}
