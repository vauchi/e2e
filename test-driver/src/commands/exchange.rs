// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Exchange Command
//!
//! Generate and complete contact exchanges.

use std::fs;
use std::net::{TcpListener, TcpStream};

use anyhow::{Context, Result, bail};
use vauchi_core::Identity;
use vauchi_core::contact_card::ContactCard;
use vauchi_core::exchange::tcp_transport::TcpDirectTransport;
use vauchi_core::exchange::{
    ExchangeEvent, ExchangeQR, ExchangeSession, ExchangeState, ManualConfirmationVerifier,
    ProximityConfidence, UsbRole,
};
use vauchi_core::identity::RegistryBroadcast;
use vauchi_core::{Command, Event};
use zeroize::Zeroizing;

use crate::commands::common::{drain_activity_log, open_vauchi, register_activity_log_handler};
use crate::config::CliConfig;
use crate::display;

const PENDING_QR_FILE: &str = ".pending_qr_exchange";
const PENDING_QR_MAGIC: &[u8; 5] = b"VQRS1";
const REGISTRY_FOLLOWS: char = '|';

fn save_pending_qr(config: &CliConfig, session: &ExchangeSession) -> Result<()> {
    let secret = session
        .qr_resume_secret()
        .ok_or_else(|| anyhow::anyhow!("QR session has no resumable secret"))?;
    let qr_data = session
        .qr()
        .ok_or_else(|| anyhow::anyhow!("QR session has no displayed QR"))?
        .to_data_string();

    let mut encoded = Zeroizing::new(Vec::with_capacity(
        PENDING_QR_MAGIC.len() + secret.len() + qr_data.len(),
    ));
    encoded.extend_from_slice(PENDING_QR_MAGIC);
    encoded.extend_from_slice(secret.as_ref());
    encoded.extend_from_slice(qr_data.as_bytes());

    fs::create_dir_all(&config.data_dir)?;
    crate::config::write_restricted(&config.data_dir.join(PENDING_QR_FILE), encoded.as_slice())
}

fn load_pending_qr(config: &CliConfig) -> Result<(Zeroizing<[u8; 32]>, ExchangeQR)> {
    let path = config.data_dir.join(PENDING_QR_FILE);
    let encoded = Zeroizing::new(fs::read(&path).with_context(|| {
        "No pending QR exchange. Both people must run 'vauchi exchange start' before either runs 'vauchi exchange complete'."
    })?);
    let header_len = PENDING_QR_MAGIC.len() + 32;
    if encoded.len() <= header_len || &encoded[..PENDING_QR_MAGIC.len()] != PENDING_QR_MAGIC {
        bail!("Pending QR exchange state is invalid. Run 'vauchi exchange start' again.");
    }

    let mut secret = Zeroizing::new([0u8; 32]);
    secret.copy_from_slice(&encoded[PENDING_QR_MAGIC.len()..header_len]);
    let qr_data = std::str::from_utf8(&encoded[header_len..])
        .context("Pending QR exchange contains invalid text")?;
    let qr = ExchangeQR::from_data_string(qr_data)
        .context("Pending QR exchange contains an invalid QR")?;
    Ok((secret, qr))
}

/// Copies the identity for an exchange session without a password: the
/// installation secret is random, not a human backup password, so the backup
/// strength rule must not apply to it (private#1247).
fn owned_identity(identity: &Identity) -> Result<Identity> {
    Identity::from_storage_bytes(
        &identity.to_storage_bytes(),
        crate::clock::shared().unix_seconds(),
    )
    .context("Failed to copy identity")
}

/// Starts a contact exchange by generating a QR code.
///
/// Uses ExchangeSession state machine with ManualConfirmationVerifier
/// since CLI doesn't have audio hardware for proximity verification.
pub fn start(config: &CliConfig, locale: &str) -> Result<()> {
    let wb = open_vauchi(config)?;

    let identity = wb
        .identity()
        .ok_or_else(|| anyhow::anyhow!("No identity found"))?;

    let our_card = wb
        .storage()
        .contacts()
        .load_own_card()?
        .unwrap_or_else(|| ContactCard::new(identity.display_name()));

    let verifier = ManualConfirmationVerifier::new();

    let identity_owned = owned_identity(identity)?;

    let mut session =
        ExchangeSession::new_qr(identity_owned, our_card, verifier, crate::clock::shared());

    session
        .apply(ExchangeEvent::StartQR)
        .map_err(|e| anyhow::anyhow!("Failed to generate QR: {:?}", e))?;

    let (qr_data, qr_image) = match session.qr() {
        Some(qr) => (
            qr.to_data_string(),
            qr.to_qr_image_string()
                .map_err(|e| anyhow::anyhow!("Failed to render QR: {:?}", e))?,
        ),
        None => bail!("QR code not generated"),
    };
    let (registry, _device_key) = wb.cohort_exchange_bootstrap()?;
    let qr_data = format!("{qr_data}{REGISTRY_FOLLOWS}{}", registry.to_json());
    save_pending_qr(config, &session)?;

    display::info(&display::t("cli.cmd.exchange.share_with_user", locale));
    println!();
    println!("{}", qr_image);
    println!();
    println!(
        "{}",
        display::t("cli.cmd.exchange.share_data_string", locale)
    );
    println!("  {}", qr_data);
    println!();

    display::info(&display::t("cli.cmd.exchange.after_complete", locale));

    Ok(())
}

/// Completes a contact exchange with received data.
///
/// Resumes the QR session persisted by `start`, then processes the other
/// person's QR. Both people must run `start` before either runs `complete` so
/// both sides derive the channel from the same two ephemeral keys.
///
/// After creating the contact, publishes our live card through the cohort
/// sync so the responder establishes its sending chain.
pub fn complete(config: &CliConfig, data: &str, _locale: &str) -> Result<()> {
    let mut wb = open_vauchi(config)?;

    // Capture exchange events (ContactAdded) for the activity log.
    let event_rx = register_activity_log_handler(&wb);

    let (data, their_registry) = match data.split_once(REGISTRY_FOLLOWS) {
        Some((qr, registry)) => (qr, Some(RegistryBroadcast::from_json(registry)?)),
        None => (data, None),
    };
    let qr = ExchangeQR::from_data_string(data)?;

    if qr.is_expired(crate::clock::shared().unix_seconds()) {
        bail!("This exchange QR code has expired. Ask them to generate a new one.");
    }

    let their_public_id = hex::encode(qr.public_key());

    let identity = wb
        .identity()
        .ok_or_else(|| anyhow::anyhow!("No identity found"))?;

    let our_card = wb
        .storage()
        .contacts()
        .load_own_card()?
        .unwrap_or_else(|| ContactCard::new(identity.display_name()));

    let verifier = ManualConfirmationVerifier::new();

    let identity_owned = owned_identity(identity)?;

    let (resume_secret, our_qr) = load_pending_qr(config)?;
    let mut session = ExchangeSession::resume_qr(
        identity_owned,
        our_card,
        verifier,
        *resume_secret,
        our_qr,
        crate::clock::shared(),
    )
    .map_err(|e| anyhow::anyhow!("Failed to resume QR exchange: {e:?}"))?;

    session
        .apply(ExchangeEvent::ProcessQR(qr))
        .map_err(|e| anyhow::anyhow!("Failed to process QR: {:?}", e))?;

    session
        .apply(ExchangeEvent::TheyScannedOurQR)
        .map_err(|e| anyhow::anyhow!("Failed to confirm they scanned our QR: {:?}", e))?;

    session
        .apply(ExchangeEvent::PerformKeyAgreement)
        .map_err(|e| anyhow::anyhow!("Key agreement failed: {:?}", e))?;

    let their_name = session
        .their_display_name()
        .filter(|n| !n.is_empty())
        .unwrap_or("New Contact")
        .to_string();
    let their_card = ContactCard::new(&their_name);
    session
        .apply(ExchangeEvent::CompleteExchange(their_card))
        .map_err(|e| anyhow::anyhow!("Card exchange failed: {:?}", e))?;

    let contact = match session.state() {
        ExchangeState::Complete { contact } => *contact.clone(),
        _ => bail!("Session not in Complete state"),
    };

    // One initiator, one responder via the session seam — NOT
    // create_ratchet_as_initiator on both sides, which makes two initiators
    // that can never decrypt each other (2026-06-28-sync-delivery-sent-not-received).
    let (ratchet, is_initiator) = session
        .build_exchange_ratchet(&contact)
        .map_err(|e| anyhow::anyhow!("failed to build exchange ratchet: {e:?}"))?;
    match their_registry {
        Some(registry) => {
            wb.save_exchanged_cohort_contact(&contact, &ratchet, is_initiator, &registry, true)?;
        }
        None => wb.save_exchanged_contact(&contact, &ratchet, is_initiator)?,
    }
    fs::remove_file(config.data_dir.join(PENDING_QR_FILE))
        .context("Failed to remove completed QR exchange state")?;

    // Publish the live card through the cohort sync so the responder receives
    // it and establishes its sending chain for later updates.
    if let Err(e) = wb.connect() {
        display::warning(&format!("Could not connect to relay: {e}"));
    } else if let Err(e) = wb.sync() {
        display::warning(&format!("Could not sync: {e}"));
    } else {
        display::info("Sent initial card to enable bidirectional messaging");
    }
    wb.disconnect();

    // Note: C1 post-exchange delay is in-memory only (Instant). It cannot
    // survive the CLI's per-command Vauchi lifecycle. C1 is effective in
    // long-lived instances (mobile apps, TUI) but not in CLI. No call to
    // set_post_exchange_delay() here — it would be misleading.

    println!();
    display::success(&format!(
        "Contact added (ID: {}...)",
        their_public_id.get(..16).unwrap_or(&their_public_id)
    ));
    display::info("They need to run 'vauchi sync' to see your contact request.");

    drain_activity_log(&wb, event_rx);

    Ok(())
}

/// Performs a USB cable exchange as the initiator (desktop/TCP client side).
///
/// Connects to the phone's TCP address, exchanges payloads using the VXCH
/// framing protocol, then completes key agreement and contact creation.
pub fn usb_exchange(config: &CliConfig, address: &str) -> Result<()> {
    let mut wb = open_vauchi(config)?;
    let event_rx = register_activity_log_handler(&wb);

    let identity = wb
        .identity()
        .ok_or_else(|| anyhow::anyhow!("No identity found"))?;

    let our_card = wb
        .storage()
        .contacts()
        .load_own_card()?
        .unwrap_or_else(|| ContactCard::new(identity.display_name()));

    let verifier = ManualConfirmationVerifier::new();

    let identity_owned = owned_identity(identity)?;

    let mut session = ExchangeSession::new_usb(
        identity_owned,
        our_card,
        verifier,
        UsbRole::Initiator,
        crate::clock::shared(),
    );

    session.emit_initial_commands();
    let cmds = session.drain_commands();

    let (payload, is_initiator) = match &cmds[0] {
        Command::DirectSend {
            payload,
            is_initiator,
            ..
        } => (payload.clone(), *is_initiator),
        other => bail!("expected DirectSend command, got {:?}", other),
    };

    display::info(&format!("Connecting to {address}..."));

    let addr: std::net::SocketAddr = address
        .parse()
        .map_err(|e| anyhow::anyhow!("invalid address '{}': {}", address, e))?;
    let stream = TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(10))
        .map_err(|e| anyhow::anyhow!("connection failed: {}", e))?;
    let mut transport = TcpDirectTransport::physical(stream);
    let their_payload = transport
        .exchange(&payload, is_initiator)
        .map_err(|e| anyhow::anyhow!("TCP exchange failed: {:?}", e))?;

    session
        .apply_hardware_event(Event::DirectPayloadReceived {
            data: their_payload,
        })
        .map_err(|e| anyhow::anyhow!("payload processing failed: {:?}", e))?;

    session
        .apply(ExchangeEvent::PerformKeyAgreement)
        .map_err(|e| anyhow::anyhow!("key agreement failed: {:?}", e))?;

    session
        .apply(ExchangeEvent::ProximityCheckCompleted {
            confidence: ProximityConfidence::High,
        })
        .map_err(|e| anyhow::anyhow!("proximity check failed: {:?}", e))?;

    let their_name = session
        .their_display_name()
        .filter(|n| !n.is_empty())
        .unwrap_or("New Contact")
        .to_string();
    let their_card = ContactCard::new(&their_name);
    session
        .apply(ExchangeEvent::CompleteExchange(their_card))
        .map_err(|e| anyhow::anyhow!("complete exchange failed: {:?}", e))?;

    let contact = match session.state() {
        ExchangeState::Complete { contact } => *contact.clone(),
        _ => bail!("session not in Complete state"),
    };

    let contact_id = contact.id().to_string();
    let (ratchet, ratchet_is_initiator) = session
        .build_exchange_ratchet(&contact)
        .map_err(|e| anyhow::anyhow!("failed to build exchange ratchet: {e:?}"))?;
    wb.save_exchanged_contact(&contact, &ratchet, ratchet_is_initiator)?;

    match wb.queue_initial_card_for_contact(&contact_id) {
        Ok(()) => {
            if let Err(e) = wb.connect() {
                display::warning(&format!("Could not connect to relay: {e}"));
            } else if let Err(e) = wb.sync() {
                display::warning(&format!("Could not sync: {e}"));
            } else {
                display::info("Sent initial card to enable bidirectional messaging");
            }
            wb.disconnect();
        }
        Err(e) => {
            display::warning(&format!("Could not prepare initial card: {e}"));
            display::info("Run 'vauchi sync' to send your card later.");
        }
    }

    display::success(&format!("Contact '{}' added via USB exchange!", their_name));
    drain_activity_log(&wb, event_rx);
    Ok(())
}

/// Listens for a USB cable exchange as the responder (phone/TCP server side).
///
/// Binds to a TCP port, accepts one connection from the desktop initiator,
/// exchanges payloads using the VXCH framing protocol, then completes key
/// agreement and contact creation.
pub fn usb_listen(config: &CliConfig, port: u16) -> Result<()> {
    let mut wb = open_vauchi(config)?;
    let event_rx = register_activity_log_handler(&wb);

    let identity = wb
        .identity()
        .ok_or_else(|| anyhow::anyhow!("No identity found"))?;

    let our_card = wb
        .storage()
        .contacts()
        .load_own_card()?
        .unwrap_or_else(|| ContactCard::new(identity.display_name()));

    let verifier = ManualConfirmationVerifier::new();

    let identity_owned = owned_identity(identity)?;

    let mut session = ExchangeSession::new_usb(
        identity_owned,
        our_card,
        verifier,
        UsbRole::Responder,
        crate::clock::shared(),
    );

    session.emit_initial_commands();
    let cmds = session.drain_commands();

    let (payload, is_initiator) = match &cmds[0] {
        Command::DirectSend {
            payload,
            is_initiator,
            ..
        } => (payload.clone(), *is_initiator),
        other => bail!("expected DirectSend command, got {:?}", other),
    };

    let bind_addr = format!("0.0.0.0:{port}");
    display::info(&format!("Listening on {bind_addr}..."));

    let listener =
        TcpListener::bind(&bind_addr).map_err(|e| anyhow::anyhow!("bind failed: {}", e))?;
    let (stream, peer_addr) = listener
        .accept()
        .map_err(|e| anyhow::anyhow!("accept failed: {}", e))?;
    display::info(&format!("Connected from {peer_addr}"));

    let mut transport = TcpDirectTransport::physical(stream);
    let their_payload = transport
        .exchange(&payload, is_initiator)
        .map_err(|e| anyhow::anyhow!("TCP exchange failed: {:?}", e))?;

    session
        .apply_hardware_event(Event::DirectPayloadReceived {
            data: their_payload,
        })
        .map_err(|e| anyhow::anyhow!("payload processing failed: {:?}", e))?;

    session
        .apply(ExchangeEvent::PerformKeyAgreement)
        .map_err(|e| anyhow::anyhow!("key agreement failed: {:?}", e))?;

    session
        .apply(ExchangeEvent::ProximityCheckCompleted {
            confidence: ProximityConfidence::High,
        })
        .map_err(|e| anyhow::anyhow!("proximity check failed: {:?}", e))?;

    let their_name = session
        .their_display_name()
        .filter(|n| !n.is_empty())
        .unwrap_or("New Contact")
        .to_string();
    let their_card = ContactCard::new(&their_name);
    session
        .apply(ExchangeEvent::CompleteExchange(their_card))
        .map_err(|e| anyhow::anyhow!("complete exchange failed: {:?}", e))?;

    let contact = match session.state() {
        ExchangeState::Complete { contact } => *contact.clone(),
        _ => bail!("session not in Complete state"),
    };

    let contact_id = contact.id().to_string();
    // One initiator, one responder via the session seam — a both-initiator
    // channel can never decrypt (2026-06-28-sync-delivery-sent-not-received).
    let (ratchet, ratchet_is_initiator) = session
        .build_exchange_ratchet(&contact)
        .map_err(|e| anyhow::anyhow!("failed to build exchange ratchet: {e:?}"))?;
    wb.save_exchanged_contact(&contact, &ratchet, ratchet_is_initiator)?;

    match wb.queue_initial_card_for_contact(&contact_id) {
        Ok(()) => {
            if let Err(e) = wb.connect() {
                display::warning(&format!("Could not connect to relay: {e}"));
            } else if let Err(e) = wb.sync() {
                display::warning(&format!("Could not sync: {e}"));
            } else {
                display::info("Sent initial card to enable bidirectional messaging");
            }
            wb.disconnect();
        }
        Err(e) => {
            display::warning(&format!("Could not prepare initial card: {e}"));
            display::info("Run 'vauchi sync' to send your card later.");
        }
    }

    display::success(&format!("Contact '{}' added via USB exchange!", their_name));
    drain_activity_log(&wb, event_rx);
    Ok(())
}
