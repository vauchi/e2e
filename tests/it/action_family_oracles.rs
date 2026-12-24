// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Action-Family OHTTP Oracles (RG-8 follow-up)
//!
//! CLI-level oracles for the action families the fail-closed matrix
//! (`ohttp_fail_closed_matrix.rs`, sync path) does not cover — problem
//! record `2026-07-15-ohttp-dynamic-direct-fallback-regression`:
//!
//! 1. Device link: the full `link` → `join` → `complete` → `finish`
//!    chain passes request/response material out of band (QR + manual
//!    copy). Pin that every step completes against hostile plaintext
//!    relay endpoints while making ZERO requests to either hop — any
//!    direct dial is a fail-open regression.
//! 2. Panic shred: emergency erasure concerns this device only. It must
//!    complete locally even when the relay endpoints are hostile and
//!    dial neither hop — and WITH a staged contact it still sends
//!    nothing, so the contact keeps the identity (vauchi/private#910).
//! 3. Scheduled hard shred: after the 7-day grace period (pinned test
//!    clock), the execute-deletion fan-out must likewise traverse only
//!    the outer hop and the contact must observe the revocation.
//!
//! Claim boundary: the core-level recorder tests of core!1393/1396 pin
//! the transport construction for these families; these oracles pin
//! the externally observable CLI behavior.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;

use super::ohttp_fail_closed_matrix::{
    CLI_TIMEOUT, CliOutcome, HostileServer, KeyMode, cli_binary, init_probe_identity, run_cli,
};

/// Runs the CLI under a pty via script(1) so interactive confirmations
/// (e.g. "Type 'PANIC'") work. Exit status is not portable across
/// script(1) variants — assert on output markers, not `success`.
fn run_cli_pty(args: &[&str], stdin_text: &str, data_dir: &Path) -> CliOutcome {
    run_cli_pty_env(args, stdin_text, data_dir, &[])
}

/// `run_cli_pty` with extra environment (e.g. the pinned test clock).
fn run_cli_pty_env(
    args: &[&str],
    stdin_text: &str,
    data_dir: &Path,
    envs: &[(&str, &str)],
) -> CliOutcome {
    let bin = cli_binary();
    let mut full: Vec<String> = vec!["--data-dir".to_string(), data_dir.display().to_string()];
    full.extend(args.iter().map(|arg| arg.to_string()));

    let (program, pty_args): (&str, Vec<String>) = if cfg!(target_os = "macos") {
        let mut a = vec!["-q".to_string(), "/dev/null".to_string()];
        a.push(bin.display().to_string());
        a.extend(full.iter().cloned());
        ("script", a)
    } else {
        let line = std::iter::once(bin.display().to_string())
            .chain(full.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ");
        (
            "script",
            vec!["-qec".to_string(), line, "/dev/null".to_string()],
        )
    };

    let mut child = Command::new(program)
        .args(&pty_args)
        .envs(envs.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // The harness-wide rule: the retired escape hatch must never
        // leak in from the parent environment.
        .env_remove("VAUCHI_ALLOW_DIRECT")
        .spawn()
        .expect("pty wrapper should spawn");
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(stdin_text.as_bytes());
    }

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(CLI_TIMEOUT) {
        Ok(Ok(output)) => CliOutcome {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
            timed_out: false,
        },
        _ => CliOutcome {
            success: false,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
        },
    }
}

/// First long base64-ish token after `marker` in CLI output.
fn scrape_token(output: &str, marker: &str) -> String {
    let Some((_, tail)) = output.split_once(marker) else {
        panic!("marker {marker:?} not found in output: {output}");
    };
    for token in tail.split_whitespace() {
        let trimmed = token.trim();
        if trimmed.len() >= 40
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=')
        {
            return trimmed.to_string();
        }
    }
    panic!("no base64 token after marker {marker:?} in output: {output}");
}

fn device_link_qr(data_dir: &Path, relay: &str, ohttp: &str) -> String {
    let outcome = run_cli(
        &[
            "device",
            "link",
            "--raw",
            "--relay",
            relay,
            "--ohttp-relay",
            ohttp,
        ],
        &[],
        data_dir,
    );
    assert!(
        outcome.success,
        "device link should succeed: {}",
        outcome.stderr
    );
    scrape_token(&outcome.stdout, "Device link data")
}

fn device_join_request(qr: &str, data_dir: &Path, relay: &str, ohttp: &str) -> String {
    let outcome = run_cli(
        &[
            "device",
            "join",
            qr,
            "--device-name",
            "B2",
            "-y",
            "--relay",
            relay,
            "--ohttp-relay",
            ohttp,
        ],
        &[],
        data_dir,
    );
    assert!(
        outcome.success,
        "device join should succeed: {}",
        outcome.stderr
    );
    scrape_token(&outcome.stdout, "Send this request")
}

// @claim: S3
// @scenario: release_privacy_multidevice_certification.feature:Neither relay can decrypt or identify application users
/// The whole device-link chain completes against hostile plaintext
/// endpoints while recording ZERO requests on either hop.
// @internal
#[test]
fn device_link_chain_makes_zero_requests_to_either_hop() {
    let app = HostileServer::start(KeyMode::Garbage);
    let outer = HostileServer::start(KeyMode::Garbage);

    let d1 = tempfile::tempdir().expect("initiator data dir");
    init_probe_identity(d1.path());
    let d2 = tempfile::tempdir().expect("joiner data dir (pre-identity)");

    let qr = device_link_qr(d1.path(), &app.url(), &outer.url());
    let request = device_join_request(&qr, d2.path(), &app.url(), &outer.url());

    let complete = run_cli(
        &[
            "device",
            "complete",
            &request,
            "-y",
            "--relay",
            &app.url(),
            "--ohttp-relay",
            &outer.url(),
        ],
        &[],
        d1.path(),
    );
    assert!(
        complete.success,
        "device complete should succeed: {}",
        complete.stderr
    );
    let response = scrape_token(&complete.stdout, "vauchi device finish ");

    let finish = run_cli(
        &[
            "device",
            "finish",
            &response,
            "--relay",
            &app.url(),
            "--ohttp-relay",
            &outer.url(),
        ],
        &[],
        d2.path(),
    );
    assert!(
        finish.success,
        "device finish should succeed: {}",
        finish.stderr
    );

    assert!(
        app.recorded().is_empty(),
        "device link must not dial the application relay: {:?}",
        app.recorded()
    );
    assert!(
        outer.recorded().is_empty(),
        "device link must not dial the OHTTP outer relay: {:?}",
        outer.recorded()
    );
}

// @scenario: release_privacy_multidevice_certification.feature:Neither relay can decrypt or identify application users
/// Panic shred completes local erasure against hostile endpoints and
/// dials the application relay never. The outer relay may see only the
/// designed purge leg as an opaque OHTTP-encapsulated POST — any other
/// request line (direct API path, key fetch against the wrong origin,
/// plaintext action) is a fail-open regression.
// @internal
#[test]
fn panic_shred_completes_local_erasure_without_network() {
    let app = HostileServer::start(KeyMode::Garbage);
    let outer = HostileServer::start(KeyMode::Garbage);

    let data_dir = tempfile::tempdir().expect("probe data dir");
    init_probe_identity(data_dir.path());

    let outcome = run_cli_pty(
        &[
            "gdpr",
            "panic-shred",
            "--relay",
            &app.url(),
            "--ohttp-relay",
            &outer.url(),
        ],
        "PANIC\n",
        data_dir.path(),
    );
    assert!(
        !outcome.timed_out,
        "panic shred must complete bounded, not hang; stdout: {}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("Shred Report"),
        "panic shred should report completion, got stdout: {}",
        outcome.stdout
    );

    // Local erasure is the guarantee: the identity must be gone even
    // though every relay endpoint was hostile.
    let after = run_cli(&["contacts", "list"], &[], data_dir.path());
    assert!(
        !after.success && after.stderr.contains("not initialized"),
        "panic shred must erase the local identity, got: {}",
        after.stderr
    );

    assert!(
        app.recorded().is_empty(),
        "panic shred must not dial the application relay: {:?}",
        app.recorded()
    );
    assert!(
        outer.recorded().is_empty(),
        "panic shred must not dial the outer relay either: {:?}",
        outer.recorded()
    );
}

// ── Shred fan-out oracles (with staged contacts) ───────────────────

use crate::ohttp_helpers::spawn_ohttp_stack;

/// The endpoint flags of a CLI that reaches `relay` only through the
/// outer hop `ohttp`, anchored to the real relay behind it: an anchored
/// client reads only signed gateway keys (#288; the unsigned
/// `/v2/ohttp-key` is retired).
fn hop_args<'a>(relay: &'a str, anchor: &'a str, ohttp: &'a str) -> [&'a str; 6] {
    [
        "--relay",
        relay,
        "--relay-anchor",
        anchor,
        "--ohttp-relay",
        ohttp,
    ]
}

/// The test anchor of the stack's relay, as the CLI takes it.
fn relay_anchor_hex(relay_mgr: &vauchi_e2e_tests::relay_manager::RelayManager) -> String {
    hex::encode(
        relay_mgr
            .relay(0)
            .expect("relay")
            .ohttp_anchor()
            .expect("the harness gave the relay a test anchor"),
    )
}

fn with_hop<'a>(command: &[&'a str], hop: &[&'a str]) -> Vec<&'a str> {
    command.iter().chain(hop).copied().collect()
}

/// Initialize a named identity against explicit endpoints.
fn init_named_identity(data_dir: &Path, name: &str, hop: &[&str]) {
    let outcome = run_cli(&with_hop(&["init", name], hop), &[], data_dir);
    assert!(
        outcome.success,
        "init {name} should succeed: {}",
        outcome.stderr
    );
}

/// First long base64-ish token in CLI output (QR payload line).
fn qr_token(output: &str) -> String {
    for line in output.lines() {
        let trimmed = line.trim();
        let (qr, registry) = trimmed.split_once('|').unwrap_or((trimmed, ""));
        if qr.len() >= 40
            && (registry.is_empty() || registry.starts_with('{'))
            && !qr.contains(['█', '▀', '▄'])
            && qr
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=')
        {
            return trimmed.to_string();
        }
    }
    panic!("no QR token in output: {output}");
}

// @internal
#[test]
fn qr_token_keeps_the_cohort_registry_with_the_payload() {
    let payload = format!("{}|{{\"version\":2}}", "A".repeat(320));
    assert_eq!(qr_token(&payload), payload);
}

fn exchange_start(data_dir: &Path, hop: &[&str]) -> String {
    let outcome = run_cli(&with_hop(&["exchange", "start"], hop), &[], data_dir);
    assert!(
        outcome.success,
        "exchange start should succeed: {}",
        outcome.stderr
    );
    qr_token(&outcome.stdout)
}

fn exchange_complete(data_dir: &Path, qr: &str, hop: &[&str]) {
    let outcome = run_cli(&with_hop(&["exchange", "complete", qr], hop), &[], data_dir);
    assert!(
        outcome.success,
        "exchange complete should succeed: {}",
        outcome.stderr
    );
}

fn sync_cli(data_dir: &Path, hop: &[&str]) -> CliOutcome {
    let outcome = run_cli(&with_hop(&["sync"], hop), &[], data_dir);
    assert!(outcome.success, "sync should succeed: {}", outcome.stderr);
    outcome
}

fn contacts_list(data_dir: &Path, hop: &[&str]) -> String {
    let outcome = run_cli(&with_hop(&["contacts", "list"], hop), &[], data_dir);
    assert!(
        outcome.success,
        "contacts list should succeed: {}",
        outcome.stderr
    );
    outcome.stdout
}

// @scenario: release_privacy_multidevice_certification.feature:Neither relay can decrypt or identify application users
/// Panic shred WITH a staged contact sends nothing: no relay purge, no
/// revocation (vauchi/private#910). Alice's identity may live on in her
/// other devices, so Bob keeps her after his next sync. The
/// application-relay endpoint the CLI is configured with is a hostile
/// recorder — any direct dial trips the oracle.
// @scenario: privacy_compliance :: Panic shred destroys this device's data and tells no one
#[tokio::test]
async fn panic_shred_with_contacts_sends_nothing_and_the_contact_keeps_me() {
    let (mut relay_mgr, mut ohttp_mgr, _relay_http_url, ohttp_url) = spawn_ohttp_stack().await;
    let app = HostileServer::start(KeyMode::Garbage);
    let app_url = app.url();
    let anchor = relay_anchor_hex(&relay_mgr);
    let hop = hop_args(&app_url, &anchor, &ohttp_url);

    let alice = tempfile::tempdir().expect("alice data dir");
    let bob = tempfile::tempdir().expect("bob data dir");
    init_named_identity(alice.path(), "Alice", &hop);
    init_named_identity(bob.path(), "Bob", &hop);

    // Stage the contact through the OHTTP path: both sides start, both
    // complete, both sync — exactly the harness's mutual-exchange flow.
    let alice_qr = exchange_start(alice.path(), &hop);
    let bob_qr = exchange_start(bob.path(), &hop);
    exchange_complete(bob.path(), &alice_qr, &hop);
    exchange_complete(alice.path(), &bob_qr, &hop);
    sync_cli(alice.path(), &hop);
    sync_cli(bob.path(), &hop);
    assert!(
        contacts_list(alice.path(), &hop).contains("Bob"),
        "Alice should have Bob staged as a contact"
    );

    // Alice panic-shreds; the report must show that nothing was sent.
    let outcome = run_cli_pty(
        &with_hop(&["gdpr", "panic-shred"], &hop),
        "PANIC\n",
        alice.path(),
    );
    assert!(
        !outcome.timed_out,
        "panic shred must complete bounded, not hang; stdout: {}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("Shred Report"),
        "panic shred should report completion, got stdout: {}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("Relay purge sent:       false"),
        "a panic shred must not purge the relay, got stdout: {}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("Contacts notified:      0"),
        "a panic shred must not revoke Alice to her contacts, got stdout: {}",
        outcome.stdout
    );

    // Bob syncs and still has Alice: nothing told him she is gone.
    sync_cli(bob.path(), &hop);
    let bob_contacts = contacts_list(bob.path(), &hop);
    assert!(
        bob_contacts.contains("Alice"),
        "Bob must keep Alice after her device's panic shred, got: {bob_contacts}"
    );

    // Privacy leg: nothing may have dialed the application-relay
    // endpoint the devices were configured with.
    assert!(
        app.recorded().is_empty(),
        "no action may dial the application relay directly: {:?}",
        app.recorded()
    );

    ohttp_mgr.stop().await;
    relay_mgr.stop_all().await;
}

// @claim: S12
// @scenario: privacy_compliance.feature:Execute deletion after grace period sends revocations and purge
/// Scheduled hard shred WITH a staged contact: after the 7-day grace
/// period, `execute-deletion` must deliver Bob's revocation and the
/// relay purge through the OHTTP outer hop only, and Bob must observe
/// the revocation. The grace period is crossed by pinning the test
/// clock (`VAUCHI_TEST_CLOCK_EPOCH`) places scheduling eight days in the
/// past and execution plus Bob's sync one minute after the exchange syncs,
/// so Core accepts the deletion fan-out and the oracle validates OHTTP key
/// handling as well. The variable is compiled into the dedicated E2E CLI
/// binary only; release binaries ignore it.
// @internal
#[tokio::test]
async fn hard_shred_after_grace_fanout_over_outer_hop_only() {
    let (mut relay_mgr, mut ohttp_mgr, _relay_http_url, ohttp_url) = spawn_ohttp_stack().await;
    let app = HostileServer::start(KeyMode::Garbage);
    let app_url = app.url();
    let anchor = relay_anchor_hex(&relay_mgr);
    let hop = hop_args(&app_url, &anchor, &ohttp_url);

    let alice = tempfile::tempdir().expect("alice data dir");
    let bob = tempfile::tempdir().expect("bob data dir");
    init_named_identity(alice.path(), "Alice", &hop);
    init_named_identity(bob.path(), "Bob", &hop);

    // Stage the contact through the OHTTP path — same mutual-exchange
    // flow as the panic-shred oracle.
    let alice_qr = exchange_start(alice.path(), &hop);
    let bob_qr = exchange_start(bob.path(), &hop);
    exchange_complete(bob.path(), &alice_qr, &hop);
    exchange_complete(alice.path(), &bob_qr, &hop);
    sync_cli(alice.path(), &hop);
    sync_cli(bob.path(), &hop);
    assert!(
        contacts_list(alice.path(), &hop).contains("Bob"),
        "Alice should have Bob staged as a contact"
    );

    // Schedule eight days in the past with the dedicated E2E binary. The
    // destructive action and receiver sync share the next cohort minute,
    // after the exchange-sync minute, so Core accepts the revocation flush.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs();
    let scheduled_at = now.saturating_sub(8 * 24 * 60 * 60).to_string();

    let outcome = run_cli_pty_env(
        &with_hop(&["gdpr", "schedule-deletion"], &hop),
        "delete\n",
        alice.path(),
        &[("VAUCHI_TEST_CLOCK_EPOCH", &scheduled_at)],
    );
    assert!(
        outcome.stdout.contains("Identity deletion scheduled"),
        "schedule-deletion should confirm, got stdout: {}",
        outcome.stdout
    );

    // Alice executes after the elapsed grace period. The fan-out (relay
    // purge + Bob's revocation delivery) must go through the outer hop;
    // the report must show both legs.
    let delivered_epoch = now.saturating_add(61);
    relay_mgr
        .relay(0)
        .expect("test relay")
        .set_ohttp_clock(delivered_epoch)
        .await
        .expect("relay clock should advance with the clients");
    let delivered_at = delivered_epoch.to_string();
    let outcome = run_cli_pty_env(
        &with_hop(&["gdpr", "execute-deletion"], &hop),
        "EXECUTE\n",
        alice.path(),
        &[("VAUCHI_TEST_CLOCK_EPOCH", &delivered_at)],
    );
    assert!(
        !outcome.timed_out,
        "execute deletion must complete bounded, not hang; stdout: {}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("Shred Report"),
        "execute deletion should report completion, got stdout: {}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("Relay purge sent:       true"),
        "relay purge must be sent through the OHTTP path, got stdout: {}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("Contacts notified:      1"),
        "Bob's revocation delivery must be sent through the OHTTP path, got stdout: {}",
        outcome.stdout
    );

    // Bob's sync crypto-shreds Alice's CEK and removes her contact row
    // after the delivered revocation arrives.
    let mut bob_contacts = String::new();
    for round in 0..6 {
        let receive_epoch = delivered_epoch + round * 61;
        relay_mgr
            .relay(0)
            .expect("test relay")
            .set_ohttp_clock(receive_epoch)
            .await
            .expect("relay clock should advance with Bob");
        let receive_at = receive_epoch.to_string();
        let sync = run_cli(
            &with_hop(&["sync"], &hop),
            &[("VAUCHI_TEST_CLOCK_EPOCH", &receive_at)],
            bob.path(),
        );
        assert!(sync.success, "pinned sync should succeed: {}", sync.stderr);
        bob_contacts = contacts_list(bob.path(), &hop);
        if !bob_contacts.contains("Alice") {
            break;
        }
    }
    assert!(
        !bob_contacts.contains("Alice"),
        "Bob must observe Alice's revocation (contact removed), got: {bob_contacts}"
    );

    // Privacy leg: nothing may have dialed the application-relay
    // endpoint the devices were configured with.
    assert!(
        app.recorded().is_empty(),
        "no action may dial the application relay directly: {:?}",
        app.recorded()
    );

    ohttp_mgr.stop().await;
    relay_mgr.stop_all().await;
}
