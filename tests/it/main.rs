// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Consolidated integration test binary for vauchi-e2e.

/// Install the test tracing subscriber once at process start.
///
/// Always installs a fmt layer so subprocess stderr forwarded by the
/// orchestrator (`tracing::warn!(target = "relay", ...)`) reaches the
/// test output. With `--features flame`, also installs a tracing-flame
/// layer for `.folded` profile capture.
#[ctor::ctor]
fn tracing_init() {
    vauchi_e2e_tests::test_logging::init();
}

/// Install the rustls crypto provider once at process start.
///
/// reqwest's `rustls-tls-webpki-roots-no-provider` feature deliberately does
/// not pick a crypto provider, so tests must install one explicitly. Using
/// `aws-lc-rs` keeps the TLS stack consistent with the rest of the workspace
/// without pulling in the vulnerable `quinn-proto` HTTP/3 dependency that the
/// `rustls-tls-webpki-roots` feature would introduce.
#[ctor::ctor]
fn install_rustls_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

mod action_family_oracles;
mod backup_restore;
mod cli_link_exchange;
mod cli_signed_ohttp_key;
mod cohort_transport;
mod contact_actions;
mod cross_platform;
mod delivery_pipeline;
mod device_backend;
mod device_opt_out;
mod exchange_error_paths;
mod feature_driver;
mod five_user_exchange;
mod longitudinal_continuity;
mod multi_device_sync;
mod offline_catchup;
mod ohttp_advanced;
mod ohttp_delayed;
mod ohttp_fail_closed_matrix;
mod ohttp_fetch_size_ladder;
mod ohttp_helpers;
mod ohttp_integration;
mod ohttp_signed_key;
mod ohttp_source_address;
mod onboarding_flow;
mod orchestrator_default_ohttp;
mod previous_release_interop;
mod recovery_flow;
mod recovery_wire;
mod relay_failover;
mod resistance_features;
mod root_delegated_recovery_e2e;
mod seeded_contacts;
mod shred_purge_relay;
mod six_device;
mod sync_via_relay;
mod version_enforcement_tests;
mod visibility_labels;
mod yaml_scenarios;
