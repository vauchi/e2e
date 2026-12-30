// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Real-relay + on-disk SQLite E2E regression tests for ADR-089 root-delegated
//! device recovery (vauchi/private#1664).
//!
//! Gated behind `#[cfg(core_checkout)]` until `e2e/ci/pins.env` bumps `CORE_TAG`
//! to a release containing ADR-089.

#![cfg(core_checkout)]

use vauchi_core::crypto::hybrid_kem::{HybridKemKeyPair, seal_hybrid};
use vauchi_core::recovery::root_delegated_certificates::CertificateApplyOutcome;
use vauchi_core::recovery::root_delegated_certificates::issue::build_device_kem_key;
use vauchi_core::recovery::root_delegated_setup::{
    NewOrdinaryDeviceKeys, RootAuthorizationSession,
};
use vauchi_core::recovery::root_delegated_wire::emergency_pk_fingerprint;
use vauchi_core::{Contact, ContactCard, SymmetricKey, Vauchi, VauchiConfig};

use crate::ohttp_helpers::spawn_ohttp_stack;

fn open_disk_vauchi(
    path: std::path::PathBuf,
    key: SymmetricKey,
    relay_url: &str,
    anchor: [u8; 32],
    ohttp_url: &str,
) -> Vauchi {
    let config = VauchiConfig::with_storage_path(path)
        .with_storage_key(key)
        .with_relay(relay_url, anchor)
        .with_ohttp_relay_url(ohttp_url.to_string());
    Vauchi::new(config).expect("open disk Vauchi")
}

fn add_contact(v: &Vauchi, name: &str, seed: u8) -> String {
    let contact = Contact::from_exchange(
        [seed; 32],
        ContactCard::new(name),
        SymmetricKey::generate(),
        v.clock().unix_seconds(),
    );
    let id = contact.id().to_string();
    v.storage().contacts().save_contact(&contact).unwrap();
    id
}

// @claim: S16
// @claim: S17
// @claim: S20
// @scenario: root_delegated_recovery :: Recovery preserves contact privacy rules and avoids recovery-specific relay bursts
// @scenario: root_delegated_recovery :: Routine device replacement with the root preserves retained devices and retires the lost phone
// @scenario: root_delegated_recovery :: Two-of-three guardian recovery rotates both recovery roots atomically
#[tokio::test(flavor = "multi_thread")]
async fn root_delegated_multi_device_lifecycle_survives_restarts_with_zero_relay_traffic() {
    let (mut relays, mut forwarder, relay_url, ohttp_url) = spawn_ohttp_stack().await;
    let anchor = relays.relay(0).unwrap().ohttp_anchor().unwrap();
    let dir = tempfile::tempdir().unwrap();

    // Persistent keys so each SQLite database can be closed and reopened across restarts.
    let k_p1 = SymmetricKey::generate();
    let k_tab = SymmetricKey::generate();
    let k_p2 = SymmetricKey::generate();
    let k_p3 = SymmetricKey::generate();
    let k_bob = SymmetricKey::generate();
    let k_g = [
        SymmetricKey::generate(),
        SymmetricKey::generate(),
        SymmetricKey::generate(),
    ];

    let p1_path = dir.path().join("alice_phone1.db");
    let tab_path = dir.path().join("alice_tablet.db");
    let p2_path = dir.path().join("alice_phone2.db");
    let p3_path = dir.path().join("alice_phone3.db");
    let bob_path = dir.path().join("bob.db");
    let g_paths = [
        dir.path().join("g1.db"),
        dir.path().join("g2.db"),
        dir.path().join("g3.db"),
    ];

    // 1. Setup on Phone 1 + local 2-of-3 guardians (even with OHTTP forwarder stopped!).
    forwarder.stop().await;

    let mut alice_p1 = open_disk_vauchi(
        p1_path.clone(),
        k_p1.clone(),
        &relay_url,
        anchor,
        &ohttp_url,
    );
    let setup = alice_p1
        .create_root_delegated_identity("Alice", "Phone 1")
        .unwrap();
    let root_seed = *setup.paper_root().seed_payload().seed();
    let emerg_seed = *setup.emergency_seed_payload().seed();
    let emerg_fp = emergency_pk_fingerprint(setup.emergency_pk().as_bytes()).unwrap();

    let g_ids = [
        add_contact(&alice_p1, "G1", 0x11),
        add_contact(&alice_p1, "G2", 0x12),
        add_contact(&alice_p1, "G3", 0x13),
    ];
    let ceremony_1 = [0xC1; 16];
    let g_kems = [
        HybridKemKeyPair::generate(),
        HybridKemKeyPair::generate(),
        HybridKemKeyPair::generate(),
    ];
    alice_p1
        .designate_root_delegated_guardians(ceremony_1, [&g_ids[0], &g_ids[1], &g_ids[2]])
        .unwrap();
    let pkgs = alice_p1
        .prepare_local_guardian_distribution(
            &emerg_seed,
            ceremony_1,
            [
                (&g_ids[0], &g_kems[0].public_key()),
                (&g_ids[1], &g_kems[1].public_key()),
                (&g_ids[2], &g_kems[2].public_key()),
            ],
        )
        .unwrap();
    for i in 0..3 {
        let mut g = open_disk_vauchi(
            g_paths[i].clone(),
            k_g[i].clone(),
            &relay_url,
            anchor,
            &ohttp_url,
        );
        g.create_root_delegated_identity(&format!("G{}", i + 1), "Phone")
            .unwrap();
        g.store_kept_guardian_share(&g_kems[i], &pkgs[i].envelope)
            .unwrap();
        assert!(
            g.storage()
                .pending()
                .get_all_pending_updates()
                .unwrap()
                .is_empty()
        );
        alice_p1
            .record_guardian_local_delivery(&g_ids[i], ceremony_1)
            .unwrap();
    }

    // Add Tablet, join on disk, then close & reopen BOTH Phone 1 and Tablet from disk.
    let tab_keys = NewOrdinaryDeviceKeys::generate();
    let tab_pub = tab_keys.public_bundle();
    let tab_id = tab_pub.device_id;
    let s_add = RootAuthorizationSession::unlock_from_seed(root_seed, setup.root_pk()).unwrap();
    let add_res = alice_p1
        .authorize_device_add_with_root(s_add, tab_pub.clone(), None)
        .unwrap();
    let tab_cert_g0 = add_res.added_device_cert().unwrap().clone();
    let certs_s2 = vec![setup.initial_device_cert().clone(), tab_cert_g0.clone()];
    drop(alice_p1);

    // Raw encrypted DB file on disk must never contain plaintext R or E seeds.
    let p1_disk_bytes = std::fs::read(&p1_path).unwrap();
    assert!(!p1_disk_bytes.windows(32).any(|w| w == root_seed));
    assert!(!p1_disk_bytes.windows(32).any(|w| w == emerg_seed));

    {
        let mut tab = open_disk_vauchi(
            tab_path.clone(),
            k_tab.clone(),
            &relay_url,
            anchor,
            &ohttp_url,
        );
        tab.join_root_delegated_as_ordinary_device(
            tab_keys,
            setup.root_pk().clone(),
            setup.emergency_pk().clone(),
            add_res.registry_cert(),
            &certs_s2,
            "Alice",
        )
        .unwrap();
    }

    // Bob pins Alice on disk, closes, and reopens.
    let alice_on_bob = {
        let mut bob = open_disk_vauchi(
            bob_path.clone(),
            k_bob.clone(),
            &relay_url,
            anchor,
            &ohttp_url,
        );
        bob.create_root_delegated_identity("Bob", "Phone").unwrap();
        let cid = add_contact(&bob, "Alice", 0xA1);
        bob.pin_contact_root_delegated_identity(
            &cid,
            *setup.identity_id(),
            setup.root_pk().clone(),
            setup.emergency_pk().clone(),
            add_res.registry_cert(),
            &certs_s2,
        )
        .unwrap();
        cid
    };

    // 2. Phone 1 stolen -> reopened Tablet replaces Phone 1 with Phone 2; Phone 1 retires cleanly.
    let alice_tab = open_disk_vauchi(
        tab_path.clone(),
        k_tab.clone(),
        &relay_url,
        anchor,
        &ohttp_url,
    );
    let p2_keys = NewOrdinaryDeviceKeys::generate();
    let p2_id = *p2_keys.device_id();
    let s_rep = RootAuthorizationSession::unlock_from_seed(root_seed, setup.root_pk()).unwrap();
    let rep_res = alice_tab
        .authorize_device_replace_with_root(
            s_rep,
            *setup.device_id(),
            p2_keys.public_bundle(),
            None,
        )
        .unwrap();
    let p2_cert = rep_res.added_device_cert().unwrap().clone();
    let certs_s3 = vec![tab_cert_g0, p2_cert.clone()];

    {
        let mut p2 = open_disk_vauchi(
            p2_path.clone(),
            k_p2.clone(),
            &relay_url,
            anchor,
            &ohttp_url,
        );
        p2.join_root_delegated_as_ordinary_device(
            p2_keys,
            setup.root_pk().clone(),
            setup.emergency_pk().clone(),
            rep_res.registry_cert(),
            &certs_s3,
            "Alice",
        )
        .unwrap();
    }

    let alice_p1_reopened = open_disk_vauchi(
        p1_path.clone(),
        k_p1.clone(),
        &relay_url,
        anchor,
        &ohttp_url,
    );
    alice_p1_reopened
        .adopt_own_registry_certificate(rep_res.registry_cert(), std::slice::from_ref(&p2_cert))
        .unwrap();
    assert!(
        alice_p1_reopened
            .sign_daily_update_with_device_key(1, b"retired")
            .is_err()
    );
    assert!(
        alice_p1_reopened
            .storage()
            .pending()
            .get_all_pending_updates()
            .unwrap()
            .is_empty()
    );
    drop(alice_p1_reopened);

    // 3. Total loss of Phone 2 + paper R compromised -> clean Phone 3 recovers via reopened G1 + G3
    //    while retaining Tablet (all offline with OHTTP forwarder still stopped!).
    let g1_reopened = open_disk_vauchi(
        g_paths[0].clone(),
        k_g[0].clone(),
        &relay_url,
        anchor,
        &ohttp_url,
    );
    let g3_reopened = open_disk_vauchi(
        g_paths[2].clone(),
        k_g[2].clone(),
        &relay_url,
        anchor,
        &ohttp_url,
    );
    let mut alice_p3 = open_disk_vauchi(
        p3_path.clone(),
        k_p3.clone(),
        &relay_url,
        anchor,
        &ohttp_url,
    );
    let sess = alice_p3.start_guardian_recovery_challenge(600).unwrap();
    let rel1 = g1_reopened
        .approve_and_release_guardian_share(&ceremony_1, sess.challenge(), sess.sas())
        .unwrap();
    let rel3 = g3_reopened
        .approve_and_release_guardian_share(&ceremony_1, sess.challenge(), sess.sas())
        .unwrap();
    let rotated = alice_p3
        .complete_guardian_emergency_rotation(
            sess,
            *setup.identity_id(),
            Some(emerg_fp),
            0,
            std::slice::from_ref(&tab_pub),
            vec![*setup.device_id(), p2_id],
            &[rel1, rel3],
            "Alice",
        )
        .unwrap();
    let mut gen1_certs = vec![rotated.new_device_cert().clone()];
    gen1_certs.extend(rotated.retained_device_certs().iter().cloned());
    drop(alice_p3);

    // Retained Tablet adopts EmergencyRotationCertificate, closes, and reopens from disk.
    alice_tab
        .adopt_own_emergency_rotation(rotated.rotation_cert(), &gen1_certs)
        .unwrap();
    drop(alice_tab);

    // 4. Reopened Bob accepts seq 3 + gen 1 emergency rotation, verifies daily updates + hybrid KEM
    //    from reopened Phone 3 and reopened retained Tablet!
    let bob = open_disk_vauchi(
        bob_path.clone(),
        k_bob.clone(),
        &relay_url,
        anchor,
        &ohttp_url,
    );
    assert_eq!(
        bob.accept_contact_registry_certificate(
            &alice_on_bob,
            rep_res.registry_cert(),
            std::slice::from_ref(&p2_cert),
        )
        .unwrap(),
        CertificateApplyOutcome::Applied
    );
    assert_eq!(
        bob.accept_contact_emergency_rotation(&alice_on_bob, rotated.rotation_cert(), &gen1_certs)
            .unwrap(),
        CertificateApplyOutcome::Applied
    );
    drop(bob);

    let bob_reopened = open_disk_vauchi(bob_path, k_bob, &relay_url, anchor, &ohttp_url);
    let alice_p3_reopened = open_disk_vauchi(p3_path, k_p3, &relay_url, anchor, &ohttp_url);
    let alice_tab_reopened = open_disk_vauchi(tab_path, k_tab, &relay_url, anchor, &ohttp_url);

    let p3_upd = alice_p3_reopened
        .sign_daily_update_with_device_key(1, b"reopened-p3")
        .unwrap();
    let tab_upd = alice_tab_reopened
        .sign_daily_update_with_device_key(1, b"reopened-tab")
        .unwrap();
    bob_reopened
        .verify_contact_daily_update(&alice_on_bob, &p3_upd)
        .unwrap();
    bob_reopened
        .verify_contact_daily_update(&alice_on_bob, &tab_upd)
        .unwrap();

    let tab_kem = build_device_kem_key(tab_id, &tab_pub.device_kem_pk).unwrap();
    let verified_tab_kem = bob_reopened
        .verify_contact_device_kem_key(&alice_on_bob, &tab_kem)
        .unwrap();
    let (encap, nonce, ct) = seal_hybrid(
        verified_tab_kem.hybrid_kem_pk(),
        b"disk-reopened-rekey",
        b"aad",
        b"vauchi-e2e-rekey",
    )
    .unwrap();
    assert_eq!(
        alice_tab_reopened
            .open_hybrid_for_this_device(&encap, &nonce, &ct, b"aad", b"vauchi-e2e-rekey")
            .unwrap()
            .as_slice(),
        b"disk-reopened-rekey"
    );

    // 5. Real relay must hold ZERO recovery proof uploads for Alice's identity.
    let id_hex = hex::encode(setup.identity_id());
    let resp = reqwest::Client::new()
        .post(format!("{relay_url}/v2/recovery/query"))
        .json(&serde_json::json!({ "key_hashes": [id_hex] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert!(
        body["proofs"].as_array().unwrap().is_empty(),
        "ADR-089 guardian setup & recovery must upload zero recovery metadata to the relay"
    );

    relays.stop_all().await;
}

// @claim: S17
// @scenario: root_delegated_recovery :: Invalid, single, duplicate, expired, or mixed-ceremony guardian releases are rejected
#[tokio::test(flavor = "multi_thread")]
async fn root_delegated_recovery_refuses_single_guardian_share_and_leaves_no_state() {
    let dir = tempfile::tempdir().unwrap();
    let p1_path = dir.path().join("alice_p1.db");
    let p3_path = dir.path().join("alice_p3.db");
    let g_paths = [
        dir.path().join("g1.db"),
        dir.path().join("g2.db"),
        dir.path().join("g3.db"),
    ];
    let k_p1 = SymmetricKey::generate();
    let k_p3 = SymmetricKey::generate();
    let k_g = [
        SymmetricKey::generate(),
        SymmetricKey::generate(),
        SymmetricKey::generate(),
    ];

    let mut alice =
        Vauchi::new(VauchiConfig::with_storage_path(p1_path).with_storage_key(k_p1)).unwrap();
    let setup = alice
        .create_root_delegated_identity("Alice", "Phone 1")
        .unwrap();
    let emerg_seed = *setup.emergency_seed_payload().seed();
    let emerg_fp = emergency_pk_fingerprint(setup.emergency_pk().as_bytes()).unwrap();
    let g_ids = [
        add_contact(&alice, "G1", 0x21),
        add_contact(&alice, "G2", 0x22),
        add_contact(&alice, "G3", 0x23),
    ];
    let ceremony_id = [0xC2; 16];
    let g_kems = [
        HybridKemKeyPair::generate(),
        HybridKemKeyPair::generate(),
        HybridKemKeyPair::generate(),
    ];
    alice
        .designate_root_delegated_guardians(ceremony_id, [&g_ids[0], &g_ids[1], &g_ids[2]])
        .unwrap();
    let pkgs = alice
        .prepare_local_guardian_distribution(
            &emerg_seed,
            ceremony_id,
            [
                (&g_ids[0], &g_kems[0].public_key()),
                (&g_ids[1], &g_kems[1].public_key()),
                (&g_ids[2], &g_kems[2].public_key()),
            ],
        )
        .unwrap();

    for i in 0..3 {
        let mut g = Vauchi::new(
            VauchiConfig::with_storage_path(g_paths[i].clone()).with_storage_key(k_g[i].clone()),
        )
        .unwrap();
        g.create_root_delegated_identity(&format!("G{}", i + 1), "Phone")
            .unwrap();
        g.store_kept_guardian_share(&g_kems[i], &pkgs[i].envelope)
            .unwrap();
    }

    let g1 = Vauchi::new(
        VauchiConfig::with_storage_path(g_paths[0].clone()).with_storage_key(k_g[0].clone()),
    )
    .unwrap();
    let mut p3 = Vauchi::new(
        VauchiConfig::with_storage_path(p3_path.clone()).with_storage_key(k_p3.clone()),
    )
    .unwrap();
    let sess = p3.start_guardian_recovery_challenge(600).unwrap();

    // Unhappy path: guardian rejects a wrong SAS and a wrong ceremony ID.
    let bad_sas = if sess.sas() == "000000" {
        "111111"
    } else {
        "000000"
    };
    assert!(
        g1.approve_and_release_guardian_share(&ceremony_id, sess.challenge(), bad_sas)
            .is_err(),
        "guardian must refuse a mismatched SAS"
    );
    assert!(
        g1.approve_and_release_guardian_share(&[0xEE; 16], sess.challenge(), sess.sas())
            .is_err(),
        "guardian must refuse an unknown ceremony ID"
    );

    // Unhappy path: 1-of-3 guardian shares cannot reconstruct E or create an identity on Phone 3.
    let rel1 = g1
        .approve_and_release_guardian_share(&ceremony_id, sess.challenge(), sess.sas())
        .unwrap();
    assert!(
        p3.complete_guardian_emergency_rotation(
            sess,
            *setup.identity_id(),
            Some(emerg_fp),
            0,
            &[],
            vec![*setup.device_id()],
            &[rel1],
            "Alice",
        )
        .is_err(),
        "1-of-3 guardian share release must fail"
    );
    drop(p3);

    let p3_reopened =
        Vauchi::new(VauchiConfig::with_storage_path(p3_path).with_storage_key(k_p3)).unwrap();
    assert!(
        p3_reopened.own_card().unwrap().is_none(),
        "failed 1-of-3 recovery must persist no identity or own card"
    );
}

// @claim: S16
// @claim: S17
// @scenario: root_delegated_recovery :: Stale sequences, conflicting authorizations, and unknown versions fail closed
#[tokio::test(flavor = "multi_thread")]
async fn root_delegated_contact_refuses_forged_and_replayed_emergency_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let bob_path = dir.path().join("bob.db");
    let k_bob = SymmetricKey::generate();

    let mut alice = Vauchi::in_memory().unwrap();
    let setup = alice
        .create_root_delegated_identity("Alice", "Phone 1")
        .unwrap();
    let emerg_seed = *setup.emergency_seed_payload().seed();
    let emerg_fp = emergency_pk_fingerprint(setup.emergency_pk().as_bytes()).unwrap();
    let g_ids = [
        add_contact(&alice, "G1", 0x31),
        add_contact(&alice, "G2", 0x32),
        add_contact(&alice, "G3", 0x33),
    ];
    let ceremony_id = [0xC3; 16];
    let g_kems = [
        HybridKemKeyPair::generate(),
        HybridKemKeyPair::generate(),
        HybridKemKeyPair::generate(),
    ];
    alice
        .designate_root_delegated_guardians(ceremony_id, [&g_ids[0], &g_ids[1], &g_ids[2]])
        .unwrap();
    let pkgs = alice
        .prepare_local_guardian_distribution(
            &emerg_seed,
            ceremony_id,
            [
                (&g_ids[0], &g_kems[0].public_key()),
                (&g_ids[1], &g_kems[1].public_key()),
                (&g_ids[2], &g_kems[2].public_key()),
            ],
        )
        .unwrap();
    let mut guardians = Vec::new();
    for i in 0..3 {
        let mut g = Vauchi::in_memory().unwrap();
        g.create_root_delegated_identity(&format!("G{}", i + 1), "Phone")
            .unwrap();
        g.store_kept_guardian_share(&g_kems[i], &pkgs[i].envelope)
            .unwrap();
        guardians.push(g);
    }

    // Bob pins Alice on disk.
    let mut bob = Vauchi::new(
        VauchiConfig::with_storage_path(bob_path.clone()).with_storage_key(k_bob.clone()),
    )
    .unwrap();
    bob.create_root_delegated_identity("Bob", "Phone").unwrap();
    let alice_on_bob = add_contact(&bob, "Alice", 0xA2);
    bob.pin_contact_root_delegated_identity(
        &alice_on_bob,
        *setup.identity_id(),
        setup.root_pk().clone(),
        setup.emergency_pk().clone(),
        setup.initial_registry(),
        std::slice::from_ref(setup.initial_device_cert()),
    )
    .unwrap();

    // Attacker creates a separate identity and attempts a forged emergency rotation for Alice.
    let mut mallory = Vauchi::in_memory().unwrap();
    let m_setup = mallory
        .create_root_delegated_identity("Mallory", "Evil")
        .unwrap();
    let m_emerg_seed = *m_setup.emergency_seed_payload().seed();
    let mg_ids = [
        add_contact(&mallory, "MG1", 0x41),
        add_contact(&mallory, "MG2", 0x42),
        add_contact(&mallory, "MG3", 0x43),
    ];
    let m_ceremony = [0xD3; 16];
    let mg_kems = [
        HybridKemKeyPair::generate(),
        HybridKemKeyPair::generate(),
        HybridKemKeyPair::generate(),
    ];
    mallory
        .designate_root_delegated_guardians(m_ceremony, [&mg_ids[0], &mg_ids[1], &mg_ids[2]])
        .unwrap();
    let m_pkgs = mallory
        .prepare_local_guardian_distribution(
            &m_emerg_seed,
            m_ceremony,
            [
                (&mg_ids[0], &mg_kems[0].public_key()),
                (&mg_ids[1], &mg_kems[1].public_key()),
                (&mg_ids[2], &mg_kems[2].public_key()),
            ],
        )
        .unwrap();
    let mut m_guardians = Vec::new();
    for i in 0..3 {
        let mut g = Vauchi::in_memory().unwrap();
        g.create_root_delegated_identity(&format!("MG{}", i + 1), "Phone")
            .unwrap();
        g.store_kept_guardian_share(&mg_kems[i], &m_pkgs[i].envelope)
            .unwrap();
        m_guardians.push(g);
    }
    let mut mallory_new = Vauchi::in_memory().unwrap();
    let m_sess = mallory_new.start_guardian_recovery_challenge(600).unwrap();
    let m_rel0 = m_guardians[0]
        .approve_and_release_guardian_share(&m_ceremony, m_sess.challenge(), m_sess.sas())
        .unwrap();
    let m_rel1 = m_guardians[1]
        .approve_and_release_guardian_share(&m_ceremony, m_sess.challenge(), m_sess.sas())
        .unwrap();
    let forged = mallory_new
        .complete_guardian_emergency_rotation(
            m_sess,
            *setup.identity_id(),
            None,
            0,
            &[],
            vec![*setup.device_id()],
            &[m_rel0, m_rel1],
            "Alice",
        )
        .unwrap();

    assert!(
        bob.accept_contact_emergency_rotation(
            &alice_on_bob,
            forged.rotation_cert(),
            std::slice::from_ref(forged.new_device_cert()),
        )
        .is_err(),
        "contact must reject an emergency rotation signed by a different emergency root"
    );

    // Original Alice's daily update must still verify after the rejected forgery.
    let pre_upd = alice
        .sign_daily_update_with_device_key(1, b"still-alice")
        .unwrap();
    bob.verify_contact_daily_update(&alice_on_bob, &pre_upd)
        .unwrap();

    // Real 2-of-3 rotation applies once, replay is idempotent, and retired device updates fail.
    let mut p3 = Vauchi::in_memory().unwrap();
    let sess = p3.start_guardian_recovery_challenge(600).unwrap();
    let rel1 = guardians[0]
        .approve_and_release_guardian_share(&ceremony_id, sess.challenge(), sess.sas())
        .unwrap();
    let rel2 = guardians[2]
        .approve_and_release_guardian_share(&ceremony_id, sess.challenge(), sess.sas())
        .unwrap();
    let rotated = p3
        .complete_guardian_emergency_rotation(
            sess,
            *setup.identity_id(),
            Some(emerg_fp),
            0,
            &[],
            vec![*setup.device_id()],
            &[rel1, rel2],
            "Alice",
        )
        .unwrap();
    assert_eq!(
        bob.accept_contact_emergency_rotation(
            &alice_on_bob,
            rotated.rotation_cert(),
            std::slice::from_ref(rotated.new_device_cert()),
        )
        .unwrap(),
        CertificateApplyOutcome::Applied
    );
    assert_eq!(
        bob.accept_contact_emergency_rotation(
            &alice_on_bob,
            rotated.rotation_cert(),
            std::slice::from_ref(rotated.new_device_cert()),
        )
        .unwrap(),
        CertificateApplyOutcome::DuplicateIdempotent
    );
    assert!(
        bob.verify_contact_daily_update(&alice_on_bob, &pre_upd)
            .is_err(),
        "retired device updates must fail after valid emergency rotation"
    );
}
