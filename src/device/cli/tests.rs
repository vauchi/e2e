// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

// INLINE_TEST_REQUIRED: tests depend on private CLI command helpers
use std::collections::HashMap;
use std::path::PathBuf;

use tokio::process::Command;

use super::sync_outcome::sync_result;
use super::{CliDevice, configure_command_environment, owner_state, rate_limit_retry_after};
use crate::device::{ContactFieldVisibility, LabelState, TagState, VisibilitySource};
use crate::error::E2eError;

// @internal
#[test]
fn sync_retry_delay_detects_rate_limit_warning_on_success_stdout() {
    let stdout = b"\xe2\x9c\x93 Connected\n\n\xe2\x84\xb9 Sync complete: No new messages or pending updates\n\
        \xe2\x9a\xa0 Sync error: incoming: Rate limited (retry after 10s)\n";

    assert_eq!(rate_limit_retry_after(stdout, b""), Some(10));
    assert_eq!(
        rate_limit_retry_after(b"", b"Rate limited (retry after 7s)"),
        Some(7)
    );
    assert_eq!(
        rate_limit_retry_after(b"Sync complete: No new messages", b""),
        None
    );
}

fn sync_exited(code: i32, stdout: &str, stderr: &str) -> std::process::Output {
    use std::os::unix::process::ExitStatusExt;
    std::process::Output {
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

// @internal
#[test]
fn a_sync_the_cli_completed_is_done() {
    sync_result(&sync_exited(
        0,
        "\n\u{2713} Sync complete: 1 received\n",
        "",
    ))
    .expect("a sync the CLI ran is done");
}

/// The CLI exits 0 when Core refuses a sync as too soon and says so on
/// stdout alone, without the wait; a test must not read it as a round
/// that synced (vauchi/private#1635).
// @internal
#[test]
fn a_sync_the_cli_skipped_as_too_soon_is_an_error() {
    assert_skipped_as_too_soon("\u{2139} Sync skipped: too soon since last sync\n");
}

fn assert_skipped_as_too_soon(stdout: &str) {
    let error = sync_result(&sync_exited(0, stdout, "")).expect_err("a skipped sync did nothing");

    assert!(
        matches!(
            error,
            E2eError::SyncTooSoon {
                retry_after_secs: None
            }
        ),
        "{error}"
    );
}

/// Only the CLI's own info line marks a skipped sync; a completed sync can
/// print rows of the contacts' data, which may hold the same words.
// @internal
#[test]
fn a_completed_sync_whose_output_quotes_the_skip_line_is_done() {
    sync_result(&sync_exited(
        0,
        "\n\u{2713} Sync complete: 1 received\n  Bob updated Note: Sync skipped: too soon since last sync\n",
        "",
    ))
    .expect("a sync that completed is done");
}

/// The CLI styles its info icon when colour is forced on it.
// @internal
#[test]
fn a_skip_line_with_a_styled_icon_is_still_a_skipped_sync() {
    assert_skipped_as_too_soon(
        "\u{1b}[34m\u{1b}[1m\u{2139}\u{1b}[0m Sync skipped: too soon since last sync\n",
    );
}

// @internal
#[test]
fn a_sync_the_cli_failed_is_an_error_carrying_its_stderr() {
    let error = sync_result(&sync_exited(1, "", "Sync failed: relay unreachable"))
        .expect_err("a failed sync");

    assert!(
        matches!(&error, E2eError::CliCommand { stderr, .. } if stderr.contains("relay unreachable")),
        "{error}"
    );
}

// @internal
#[test]
fn command_environment_removes_direct_transport_escape_hatch() {
    let mut command = Command::new("vauchi");
    let mut extra_env = HashMap::new();
    extra_env.insert("SAFE_TEST_VALUE".to_string(), "present".to_string());
    extra_env.insert("VAUCHI_ALLOW_DIRECT".to_string(), "1".to_string());

    configure_command_environment(&mut command, &extra_env);

    let environment: HashMap<_, _> = command.as_std().get_envs().collect();
    assert_eq!(
        environment.get(std::ffi::OsStr::new("SAFE_TEST_VALUE")),
        Some(&Some(std::ffi::OsStr::new("present")))
    );
    assert_eq!(
        environment.get(std::ffi::OsStr::new("VAUCHI_ALLOW_DIRECT")),
        Some(&None),
        "E2E subprocesses must remove the direct-transport escape hatch even when inherited or injected"
    );
}

// @internal
#[test]
fn test_parse_contacts_empty() {
    let output = "No contacts found.\n";
    let contacts = CliDevice::parse_contacts(output);
    assert!(contacts.is_empty());
}

// @internal
#[test]
fn test_parse_contacts_raw_preserves_full_contact_ids() {
    let contacts = CliDevice::parse_contacts_raw(
        r#"[{"id":"aabbccddeeff00112233445566778899","display_name":"Bob","fingerprint_verified":true,"recovery_trusted":false,"card":{"display_name":"Bob","fields":[]}}]"#,
    )
    .expect("raw contacts list should parse");

    assert_eq!(contacts.len(), 1);
    assert_eq!(
        contacts[0].id.as_deref(),
        Some("aabbccddeeff00112233445566778899")
    );
    assert!(contacts[0].verified);
}

// @internal
#[test]
fn test_parse_contacts_with_data() {
    let output = r#"
Contacts (2):

╭───┬─────────────┬─────────────┬──────────────╮
│ # │ Name        │ ID          │ Status       │
├───┼─────────────┼─────────────┼──────────────┤
│ 1 │ Alice Smith │ abc123...   │ ✓ verified   │
│ 2 │ Bob Jones   │ def456...   │ not verified │
╰───┴─────────────┴─────────────┴──────────────╯
"#;
    let contacts = CliDevice::parse_contacts(output);
    assert_eq!(contacts.len(), 2);
    assert_eq!(contacts[0].name, "Alice Smith");
    assert_eq!(contacts[0].id, Some("abc123".to_string()));
    assert!(contacts[0].verified);
    assert_eq!(contacts[1].name, "Bob Jones");
    assert!(!contacts[1].verified);
}

// @internal
#[test]
fn contact_parser_ignores_missing_localization_diagnostics() {
    let output = r#"
Missing: cli.contacts.list.header
╭───┬──────┬─────────────┬──────────────╮
│ # │ Name │ ID          │ Status       │
├───┼──────┼─────────────┼──────────────┤
│ 1 │ Bob  │ def456...   │ not verified │
╰───┴──────┴─────────────┴──────────────╯
"#;

    let contacts = CliDevice::parse_contacts(output);

    assert_eq!(contacts.len(), 1);
    assert_eq!(contacts[0].name, "Bob");
}

// @scenario: release_privacy_multidevice_certification.feature:Every active device can exchange and update
#[test]
fn device_list_parser_returns_only_numbered_device_rows() {
    let output = r#"
ℹ Current device: Alice_0 (index 0)
  Device ID: 0102030405060708

Linked devices:
──────────────────────────────────────────────────
  1. Alice_0 [active] (this device)
     ID: 0102030405060708...
  2. Alice_1 [active]
     ID: 1112131415161718...
  3. Alice_2 [active]
     ID: 2122232425262728...
──────────────────────────────────────────────────
Total: 3
"#;

    assert_eq!(
        CliDevice::parse_devices(output),
        vec!["Alice_0", "Alice_1", "Alice_2"]
    );
}

// @internal
#[test]
fn device_id_parser_selects_the_requested_linked_device() {
    let output = r#"
Linked devices:
  1. Alice_0 [active] (this device)
     ID: 0102030405060708...
  2. Alice_1 [active]
     ID: 1112131415161718...
"#;

    assert_eq!(
        CliDevice::device_id_for_name(output, "Alice_1"),
        Some("1112131415161718".to_string())
    );
    assert_eq!(CliDevice::device_id_for_name(output, "Alice_2"), None);
}

// @internal
#[test]
fn label_parser_ignores_missing_localization_diagnostics() {
    let output = r#"
Missing: cli.labels.list.header
╭───┬─────────┬──────────╮
│ # │ Name    │ Contacts │
├───┼─────────┼──────────┤
│ 1 │ Work    │ 1        │
│ 2 │ Friends │ 1        │
╰───┴─────────┴──────────╯
"#;

    assert_eq!(CliDevice::parse_labels(output), vec!["Work", "Friends"]);
}

// @internal
#[test]
fn test_extract_qr_data() {
    let output = r#"
Your exchange QR code:
█████████████
QR data:
abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ+/=
"#;
    let qr = CliDevice::extract_qr_data(output).unwrap();
    assert_eq!(
        qr,
        "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ+/="
    );
}

// @internal
#[test]
fn test_extract_qr_data_with_cohort_registry() {
    let output = "QR data:\nV0JFWAPq9jD34O4oIJHiEOY+rnamp97FOwNKiJA7zHUWoYVHm/3T7rkuPvvYe3U=|{\"version\":1}";
    assert_eq!(
        CliDevice::extract_qr_data(output).unwrap(),
        "V0JFWAPq9jD34O4oIJHiEOY+rnamp97FOwNKiJA7zHUWoYVHm/3T7rkuPvvYe3U=|{\"version\":1}"
    );
}

// @internal
#[test]
fn test_parse_card_empty() {
    let output = r#"
──────────────────────────────────────────────────
  Alice
──────────────────────────────────────────────────
  (no fields)
──────────────────────────────────────────────────
"#;
    let card = CliDevice::parse_card(output).unwrap();
    assert_eq!(card.name, "Alice");
    assert!(card.fields.is_empty());
}

// @internal
#[test]
fn test_parse_card_formatted_output() {
    // Regression guard for the human-readable parser: it must tolerate
    // current icon tokens and multi-word values. Labels >12 chars overflow
    // CLI's fixed column, so this test uses short labels.
    let output = r#"
──────────────────────────────────────────────────
  Alice
──────────────────────────────────────────────────
  envelope Public      alice@public.com
  phone    Mobile      +15550199
  globe    Web         https://example.com
  mappin   Home        123 Main St
  tag      Note        hello world
──────────────────────────────────────────────────
"#;
    let card = CliDevice::parse_card(output).unwrap();
    assert_eq!(card.name, "Alice");
    assert_eq!(card.fields.len(), 5);

    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "email" && f.value == "alice@public.com")
    );
    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "phone" && f.value == "+15550199")
    );
    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "website" && f.value == "https://example.com")
    );
    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "address" && f.value == "123 Main St")
    );
    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "custom" && f.value == "hello world")
    );
}

// @internal
#[test]
fn test_parse_card_raw() {
    // `get_card()` uses `card show --raw`; this is the load-bearing parser
    // for field-level assertions. It must handle long labels and multi-word
    // values without being affected by icon/column changes.
    let output = r#"{
  "display_name": "Alice",
  "fields": [
{
  "field_type": "Email",
  "label": "Public Email",
  "value": "alice@public.com"
},
{
  "field_type": "Phone",
  "label": "Private Phone",
  "value": "+15550199"
},
{
  "field_type": "Website",
  "label": "Web",
  "value": "https://example.com"
},
{
  "field_type": "Address",
  "label": "Home",
  "value": "123 Main St"
},
{
  "field_type": "Custom",
  "label": "Note",
  "value": "hello world"
}
  ]
}"#;
    let card = CliDevice::parse_card_raw(output).unwrap();
    assert_eq!(card.name, "Alice");
    assert_eq!(card.fields.len(), 5);

    assert!(card.fields.iter().any(|f| f.field_type == "email"
        && f.label == "Public Email"
        && f.value == "alice@public.com"));
    assert!(
        card.fields.iter().any(|f| f.field_type == "phone"
            && f.label == "Private Phone"
            && f.value == "+15550199")
    );
    assert!(card.fields.iter().any(|f| f.field_type == "website"
        && f.label == "Web"
        && f.value == "https://example.com"));
    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "address" && f.label == "Home" && f.value == "123 Main St")
    );
    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "custom" && f.label == "Note" && f.value == "hello world")
    );
}

// @internal
#[test]
fn test_parse_card_legacy_icons() {
    // Older CLI builds still emit legacy icons; the parser must handle both.
    let output = r#"
──────────────────────────────────────────────────
  Alice
──────────────────────────────────────────────────
  mail   Work Email   alice@work.com
  web    Personal     https://example.org
  home   Home         123 Main St
  note   Memo         remember this
──────────────────────────────────────────────────
"#;
    let card = CliDevice::parse_card(output).unwrap();
    assert_eq!(card.fields.len(), 4);
    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "email" && f.value == "alice@work.com")
    );
    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "website" && f.value == "https://example.org")
    );
    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "address" && f.value == "123 Main St")
    );
    assert!(
        card.fields
            .iter()
            .any(|f| f.field_type == "custom" && f.value == "remember this")
    );
}

// @internal
#[test]
fn command_timeout_resolution_defaults_to_contention_headroom() {
    assert_eq!(
        CliDevice::resolve_command_timeout(None),
        std::time::Duration::from_secs(180),
        "default CLI command budget must clear the relay 60s idle cutoff \
         with p99 runner-contention headroom (problem \
         2026-05-04-e2e-smoke-cli-timeout-flake, option A)"
    );
}

// @internal
#[test]
fn command_timeout_resolution_honours_env_override() {
    assert_eq!(
        CliDevice::resolve_command_timeout(Some("2")),
        std::time::Duration::from_secs(2)
    );
    assert_eq!(
        CliDevice::resolve_command_timeout(Some("not-a-number")),
        std::time::Duration::from_secs(180),
        "unparsable override must fall back to the default, not panic"
    );
}

// @internal
#[tokio::test]
async fn command_timeout_fires_with_command_description() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let sleeper = dir.path().join("sleeper.sh");
    std::fs::write(&sleeper, "#!/bin/sh\nsleep 5\n").expect("write sleeper");
    let mut perms = std::fs::metadata(&sleeper).expect("metadata").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&sleeper, perms).expect("chmod sleeper");

    let data_dir = tempfile::tempdir().expect("data dir");
    let device = CliDevice {
        name: "timeout-probe".to_string(),
        data_dir,
        relay_url: "https://127.0.0.1:1".to_string(),
        cli_path: sleeper,
        public_id: std::sync::Mutex::new(None),
        extra_env: HashMap::new(),
        command_timeout: std::time::Duration::from_secs(1),
        link_initiator: tokio::sync::Mutex::new(None),
    };

    let error = device
        .run_command(&["card", "show"])
        .await
        .expect_err("a 5s command must exceed the 1s budget");
    let message = error.to_string();
    assert!(
        message.contains("card show"),
        "timeout error must keep the command description for triage: {message}"
    );
    assert!(
        message.contains("1s"),
        "timeout error must state the configured budget: {message}"
    );
}

// @internal
#[test]
fn label_state_parses_members_fields_and_presentation_overrides() {
    let output = "Label: Work\n\
        ID: 17ed905b-dcc5-451c-89f7-6b66471a5415\n\
        Created: just now\n\
        Modified: just now\n\
        \n\
        Contacts:\n  - Bob (5f3a9c1d)\n  - Carol (0a1b2c3d)\n\
        \n\
        Visible fields:\n  - Work\n  - Office\n\
        \n\
        Presentation overrides:\n  Name: Alice W\n  Bio: bio text\n  Avatar: 34 bytes\n";

    let state = owner_state::parse_label_state(output).expect("label show output parses");

    assert_eq!(
        state,
        LabelState {
            name: "Work".to_string(),
            members: vec!["Bob".to_string(), "Carol".to_string()],
            visible_fields: vec!["Office".to_string(), "Work".to_string()],
            name_override: Some("Alice W".to_string()),
            bio_override: Some("bio text".to_string()),
            avatar_override_bytes: Some(34),
        }
    );
}

// @internal
#[test]
fn label_state_parses_empty_sections_and_cleared_overrides() {
    let output = "Label: Work\n\
        ID: 17ed905b-dcc5-451c-89f7-6b66471a5415\n\
        Created: just now\n\
        Modified: just now\n\
        \n\
        Contacts: (none)\n\
        \n\
        Visible fields: (none)\n\
        \n\
        Presentation overrides:\n  Name: -\n  Bio: -\n  Avatar: -\n";

    let state = owner_state::parse_label_state(output).expect("label show output parses");

    assert_eq!(
        state,
        LabelState {
            name: "Work".to_string(),
            members: Vec::new(),
            visible_fields: Vec::new(),
            name_override: None,
            bio_override: None,
            avatar_override_bytes: None,
        }
    );
}

// @internal
#[test]
fn label_state_rejects_output_without_presentation_overrides() {
    let output = "Label: Work\nID: 17ed905b\n\nContacts: (none)\n\nVisible fields: (none)\n";

    let error = owner_state::parse_label_state(output).expect_err("missing overrides block");

    assert!(
        error.to_string().contains("Presentation overrides"),
        "error must name the missing block: {error}"
    );
}

// @internal
#[test]
fn tags_parse_names_and_sorted_member_ids() {
    let output = "  Friends (4bcc0fe4)\n    Contacts: 2\n    - bbbb\n    - aaaa\n  Work (11223344)\n    Contacts: 0\n";

    let tags = owner_state::parse_tags(output);

    assert_eq!(
        tags,
        vec![
            TagState {
                name: "Friends".to_string(),
                members: vec!["aaaa".to_string(), "bbbb".to_string()],
            },
            TagState {
                name: "Work".to_string(),
                members: Vec::new(),
            },
        ]
    );
}

// @internal
#[test]
fn tags_parse_empty_listing() {
    let output = "\u{2139} No tags defined. Create one with 'vauchi tags create <name>'\n";

    assert_eq!(owner_state::parse_tags(output), Vec::<TagState>::new());
}

// Output shape of `vauchi contacts visibility <contact>` (cli
// src/commands/contacts/show_cmd.rs, show_visibility).
const CONTACT_VISIBILITY_OUTPUT: &str = "\n\
    Visibility rules for Bob:\n\
    \n  \u{2713} visible Direct [override]: alice-direct@example.com\n  \
    \u{2717} hidden Home [inherited]: +41 00 000 00 00\n  \
    \u{2713} visible (restricted) Work [inherited]: alice@work.example\n  \
    \u{2717} hidden Private [override]: secret\n";

// @internal
#[test]
fn contact_visibility_reports_an_explicit_override() {
    assert_eq!(
        owner_state::parse_contact_field_visibility(CONTACT_VISIBILITY_OUTPUT, "Direct")
            .expect("Direct is listed"),
        ContactFieldVisibility {
            visible: true,
            source: VisibilitySource::Override
        }
    );
    assert_eq!(
        owner_state::parse_contact_field_visibility(CONTACT_VISIBILITY_OUTPUT, "Private")
            .expect("Private is listed"),
        ContactFieldVisibility {
            visible: false,
            source: VisibilitySource::Override
        }
    );
}

// @internal
#[test]
fn contact_visibility_reports_inherited_rules_including_restricted() {
    assert_eq!(
        owner_state::parse_contact_field_visibility(CONTACT_VISIBILITY_OUTPUT, "Home")
            .expect("Home is listed"),
        ContactFieldVisibility {
            visible: false,
            source: VisibilitySource::Inherited
        }
    );
    assert_eq!(
        owner_state::parse_contact_field_visibility(CONTACT_VISIBILITY_OUTPUT, "Work")
            .expect("Work is listed"),
        ContactFieldVisibility {
            visible: true,
            source: VisibilitySource::Inherited
        }
    );
}

// @internal
#[test]
fn contact_visibility_fails_closed_on_a_missing_field_or_unknown_status() {
    let missing = owner_state::parse_contact_field_visibility(CONTACT_VISIBILITY_OUTPUT, "Direc")
        .expect_err("a label that is only a prefix must not match");
    assert!(missing.to_string().contains("Direc"), "{missing}");

    let unknown = "  ? unknown Direct [inherited]: x\n";
    let error = owner_state::parse_contact_field_visibility(unknown, "Direct")
        .expect_err("an unknown status is not a visibility");
    assert!(error.to_string().contains("unknown"), "{error}");
}

/// Only `just e2e-build` builds the CLI with `--features e2e-test-clock`; a
/// plain debug CLI ignores `VAUCHI_TEST_CLOCK_EPOCH`, which turned the
/// bounded-skew certification into a same-second device-id tie-break (#395).
// @internal
#[test]
fn recipe_built_cli_is_tried_before_a_plain_debug_build() {
    let candidates = CliDevice::cli_binary_candidates(None);

    let recipe_built = candidates
        .iter()
        .position(|path| path.ends_with("target/e2e-bin/vauchi"));
    let plain_debug = candidates
        .iter()
        .position(|path| path.ends_with("cli/target/debug/vauchi"));

    assert_eq!(recipe_built, Some(0), "got {candidates:?}");
    assert_eq!(plain_debug, Some(1), "got {candidates:?}");
}

/// `E2E_BIN_DIR` is how CI hands over its binaries; it wins over the
/// working tree and adds to, never replaces, the fallbacks.
// @internal
#[test]
fn env_bin_dir_is_tried_first() {
    let with_env = CliDevice::cli_binary_candidates(Some("/opt/prebuilt"));
    let without = CliDevice::cli_binary_candidates(None);

    assert_eq!(
        with_env.first(),
        Some(&PathBuf::from("/opt/prebuilt/vauchi"))
    );
    assert_eq!(&with_env[1..], &without[..]);
}

/// The previous release's CLI sits in `previous/` beside the current one
/// (private#1111), so one `E2E_BIN_DIR` hands over both.
// @internal
#[test]
fn the_previous_release_cli_is_looked_up_beside_the_current_one() {
    let with_env = CliDevice::previous_release_cli_candidates(Some("/opt/prebuilt"));
    let without = CliDevice::previous_release_cli_candidates(None);

    assert_eq!(
        with_env.first(),
        Some(&PathBuf::from("/opt/prebuilt/previous/vauchi"))
    );
    assert_eq!(&with_env[1..], &without[..]);
    assert_eq!(without.len(), 1, "got {without:?}");
    assert!(
        without[0].ends_with("target/e2e-bin/previous/vauchi"),
        "got {without:?}"
    );
}

/// Until the first store release `ci/pins.env` says `PREVIOUS_CLI_SHA=none`
/// and the current CLI stands in, locally as in CI (private#1111); a pinned
/// commit must be built.
// @internal
#[test]
fn the_pins_say_whether_a_previous_release_exists() {
    assert_eq!(
        CliDevice::previous_release_pin("CLI_SHA=abc\nPREVIOUS_CLI_SHA=none\n"),
        None
    );
    assert_eq!(
        CliDevice::previous_release_pin("PREVIOUS_CLI_SHA=0123abcd\n"),
        Some("0123abcd".to_string())
    );
    assert_eq!(
        CliDevice::previous_release_pin("# PREVIOUS_CLI_SHA=none\nCLI_SHA=abc\n"),
        Some(String::new()),
        "a missing pin is not `none`"
    );
}

/// A device given its own binary runs that binary, not the one the search
/// finds: the interop lane puts two releases side by side (private#1111).
// @internal
#[test]
fn a_device_given_a_cli_runs_that_cli() {
    let device = CliDevice::with_cli(
        "Old",
        "https://relay.invalid",
        PathBuf::from("/opt/prebuilt/previous/vauchi"),
    )
    .expect("device");

    assert_eq!(
        device.cli_path(),
        std::path::Path::new("/opt/prebuilt/previous/vauchi")
    );
}

/// A stand-in CLI: with `honors_clock` it rejects a malformed test-clock
/// epoch on a timestamping command, as the `e2e-test-clock` build does.
fn stand_in_cli(dir: &tempfile::TempDir, honors_clock: bool) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.path().join("vauchi");
    let reject = if honors_clock {
        r#"case "$*" in *card*) if [ "$VAUCHI_TEST_CLOCK_EPOCH" = "not-a-number" ]; then echo "VAUCHI_TEST_CLOCK_EPOCH is set but malformed" >&2; exit 101; fi;; esac"#
    } else {
        ""
    };
    std::fs::write(&path, format!("#!/bin/sh\n{reject}\nexit 0\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

// @internal
#[test]
fn a_cli_built_with_the_test_clock_is_recognised() {
    let dir = tempfile::TempDir::new().unwrap();

    assert!(CliDevice::cli_honors_test_clock(&stand_in_cli(&dir, true)));
}

/// #395: a plain build accepts any epoch and silently uses the real clock.
// @internal
#[test]
fn a_cli_that_ignores_the_test_clock_is_recognised() {
    let dir = tempfile::TempDir::new().unwrap();

    assert!(!CliDevice::cli_honors_test_clock(&stand_in_cli(
        &dir, false
    )));
}

/// A CLI on Core 0.101.0 prints the code it shares in two groups of three
/// (`code.grouped()`); the other side types the six digits (private#727).
// @internal
#[test]
fn the_shared_link_code_is_read_as_six_digits() {
    assert_eq!(
        CliDevice::shared_link_code("Confirmation code: 123 456"),
        Some("123456".to_string())
    );
    for not_a_code in [
        "Confirmation code: 12 345",
        "Confirmation code: 123 45a",
        "Send this code another way than the link.",
        "https://vauchi.app/x#pk=abc",
    ] {
        assert_eq!(
            CliDevice::shared_link_code(not_a_code),
            None,
            "{not_a_code}"
        );
    }
}
