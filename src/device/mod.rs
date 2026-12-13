// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Device abstraction for E2E testing.
//!
//! Provides a trait-based abstraction over different device types:
//! - CLI: Command-line based control (fully implemented)
//! - TUI: Terminal UI control via portable-pty (enable the tui feature)
//! - Maestro: Mobile app control through the Maestro CLI

mod cli;
mod core_device;
mod maestro;
mod maestro_artifacts;
#[cfg(feature = "tui")]
mod tui;
#[cfg(feature = "tui")]
mod tui_pty;

pub use cli::CliDevice;
pub use core_device::CoreDevice;
pub use maestro::{MaestroDevice, MaestroPlatform};
#[cfg(feature = "tui")]
pub use tui::TuiDevice;

/// Feedback observed through a device's real link-entry interface.
#[derive(Debug, PartialEq, Eq)]
pub enum ExchangeLinkFeedback {
    InvalidLink,
    Other(String),
}

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::E2eResult;

/// Environment variable that keeps the suite off attached phones and
/// booted simulators. Device tests clear app state, so a push from one
/// session must not drive a device another session is testing on (#396).
pub const NO_DEVICES_ENV: &str = "VAUCHI_E2E_NO_DEVICES";

/// Whether device and simulator tests may run, given the value of
/// [`NO_DEVICES_ENV`]: unset, empty or `0` allows them; anything else
/// keeps devices untouched.
pub fn devices_allowed_from(value: Option<&str>) -> bool {
    matches!(value, None | Some("") | Some("0"))
}

/// [`devices_allowed_from`] for the current environment. Every device and
/// simulator detector checks this before calling `adb` or `xcrun`.
pub fn devices_allowed() -> bool {
    devices_allowed_from(std::env::var(NO_DEVICES_ENV).ok().as_deref())
}

/// Network simulation configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NetworkConfig {
    /// Whether internet is available.
    pub internet: bool,

    /// Network mode for simulation.
    pub mode: NetworkMode,

    /// Packet drop rate (0.0 to 1.0) for flaky mode.
    pub drop_rate: f32,

    /// Added latency in milliseconds.
    pub latency_ms: u32,
}

/// Network simulation modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NetworkMode {
    /// Normal network conditions.
    #[default]
    Normal,

    /// Flaky network with packet drops.
    Flaky,

    /// Complete network outage.
    Offline,
}

/// Types of devices that can be controlled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceType {
    /// Command-line interface device.
    Cli,
    /// iOS simulator (via Maestro).
    IosSimulator,
    /// Android emulator (via Maestro).
    AndroidEmulator,
    /// Terminal UI.
    Tui,
    /// Core's API called in-process, with no client binary.
    Core,
}

/// A shared Link-mode exchange: the URL and, since Core 0.101.0, the
/// six-digit code the sharer sends another way (private#727).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExchangeLink {
    pub url: String,
    pub code: Option<String>,
}

/// Selects the backend for devices a test adds without naming one.
pub const DEVICE_BACKEND_ENV: &str = "E2E_DEVICE_BACKEND";

/// The Unix epoch, in seconds, a device's test clock is set to through
/// [`Device::set_command_env`]. Only a CLI built with `e2e-test-clock`
/// reads it.
pub const TEST_CLOCK_ENV: &str = "VAUCHI_TEST_CLOCK_EPOCH";

/// The device type [`DEVICE_BACKEND_ENV`] selects: unset, empty or `cli`
/// keeps the CLI, `core` selects [`CoreDevice`]. Any other value is an
/// error, so a misspelt backend cannot run the suite on the wrong one.
pub fn default_device_type_from(value: Option<&str>) -> crate::error::E2eResult<DeviceType> {
    match value.map(str::trim) {
        None | Some("") | Some("cli") => Ok(DeviceType::Cli),
        Some("core") => Ok(DeviceType::Core),
        Some(other) => Err(crate::error::E2eError::device(format!(
            "{DEVICE_BACKEND_ENV}={other}: expected `cli` or `core`"
        ))),
    }
}

/// [`default_device_type_from`] for the current environment.
pub fn default_device_type() -> crate::error::E2eResult<DeviceType> {
    default_device_type_from(std::env::var(DEVICE_BACKEND_ENV).ok().as_deref())
}

impl std::fmt::Display for DeviceType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeviceType::Cli => write!(f, "CLI"),
            DeviceType::IosSimulator => write!(f, "iOS"),
            DeviceType::AndroidEmulator => write!(f, "Android"),
            DeviceType::Tui => write!(f, "TUI"),
            DeviceType::Core => write!(f, "Core"),
        }
    }
}

/// A contact in the contact list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contact {
    /// Contact's display name.
    pub name: String,
    /// Contact's public ID (if available).
    pub id: Option<String>,
    /// Whether the contact is verified.
    pub verified: bool,
}

/// A field on a contact card.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardField {
    /// Field type (email, phone, etc.).
    pub field_type: String,
    /// Field label.
    pub label: String,
    /// Field value.
    pub value: String,
}

/// A contact card.
/// Owner-private view of one visibility label (group) as the owner's
/// device reports it: members and visible fields sorted, presentation
/// overrides as set (`None` when cleared).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelState {
    pub name: String,
    /// Member contact display names.
    pub members: Vec<String>,
    /// Own-card field labels the label exposes.
    pub visible_fields: Vec<String>,
    pub name_override: Option<String>,
    pub bio_override: Option<String>,
    /// Size of the stored (normalized) avatar override.
    pub avatar_override_bytes: Option<usize>,
}

/// Owner-private tag with its member contact ids, sorted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagState {
    pub name: String,
    pub members: Vec<String>,
}

/// Where a field's visibility toward one contact comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VisibilitySource {
    /// A per-contact override set on this contact.
    Override,
    /// The field's group/label rule; no override exists.
    Inherited,
}

/// One own-card field's visibility toward one contact, as the owner's
/// device reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactFieldVisibility {
    pub visible: bool,
    pub source: VisibilitySource,
}

/// An owner-level relationship decision about one contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContactLifecycleAction {
    Archive,
    Unarchive,
    Ignore,
    Unignore,
    Block,
    Unblock,
}

/// The relationship flags a device holds for one contact.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactLifecycle {
    pub archived: bool,
    pub ignored: bool,
    pub blocked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactCard {
    /// Display name.
    pub name: String,
    /// Card fields.
    pub fields: Vec<CardField>,
}

/// Trait for devices that can be controlled in E2E tests.
#[async_trait]
pub trait Device: Send + Sync {
    /// Get the device type.
    fn device_type(&self) -> DeviceType;

    /// Get the device name/identifier.
    fn name(&self) -> &str;

    /// Get the relay URL this device connects to.
    fn relay_url(&self) -> &str;

    /// Set one environment variable on future commands from this test device.
    fn set_command_env(&mut self, _key: &str, _value: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Command environment is not supported on this device type".to_string(),
        ))
    }

    /// Remove one environment variable from future commands from this test device.
    fn remove_command_env(&mut self, _key: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Command environment is not supported on this device type".to_string(),
        ))
    }

    /// Create a new identity with the given display name.
    async fn create_identity(&self, name: &str) -> E2eResult<()>;

    /// Check if an identity exists.
    async fn has_identity(&self) -> bool;

    /// Export identity to a path.
    async fn export_identity(&self, path: &str) -> E2eResult<()>;

    /// Import identity from a path.
    async fn import_identity(&self, path: &str) -> E2eResult<()>;

    /// Generate a QR code for exchange (returns the QR data string).
    async fn generate_qr(&self) -> E2eResult<String>;

    /// Complete an exchange using a QR code from another user.
    async fn complete_exchange(&self, qr_data: &str) -> E2eResult<()>;

    /// Share this device's Link-mode exchange link as the initiator. A device
    /// whose QR step already shares a link (the TUI) keeps `generate_qr`.
    async fn share_exchange_link(&self) -> E2eResult<ExchangeLink> {
        Ok(ExchangeLink {
            url: self.generate_qr().await?,
            code: None,
        })
    }

    /// Accept another user's Link-mode exchange link as the responder,
    /// typing its code when the sharer showed one.
    async fn accept_exchange_link(&self, link: &ExchangeLink) -> E2eResult<()> {
        if link.code.is_some() {
            return Err(crate::error::E2eError::DeviceNotSupported(
                "exchange confirmation code".into(),
            ));
        }
        self.complete_exchange(&link.url).await
    }

    /// Submit a link; setup, transport and automation failures remain errors.
    async fn open_exchange_link_feedback(&self, _url: &str) -> E2eResult<ExchangeLinkFeedback> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "exchange link feedback".into(),
        ))
    }

    /// Wait for an in-flight Link-mode exchange to complete on the *initiator*
    /// side. In Link mode the initiator shares a URL and stays on its share
    /// screen while its live session polls the relay; a single ceremony gives
    /// both parties the contact. The responder drives completion via
    /// [`complete_exchange`](Self::complete_exchange); the initiator confirms
    /// convergence here without re-navigating (which would drop its session).
    async fn await_exchange_complete(&self) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Asymmetric Link-mode exchange is not supported on this device type".to_string(),
        ))
    }

    /// Start the device linking process (returns QR data for new device).
    async fn start_device_link(&self) -> E2eResult<String>;

    /// Join an existing identity using QR from another device (returns request data).
    async fn join_identity(&self, qr_data: &str, device_name: &str) -> E2eResult<String>;

    /// Complete device linking (called on existing device with request from new device).
    async fn complete_device_link(&self, request_data: &str) -> E2eResult<String>;

    /// Finish device join (called on new device with response from existing device).
    async fn finish_device_join(&self, response_data: &str) -> E2eResult<()>;

    /// List linked devices.
    async fn list_devices(&self) -> E2eResult<Vec<String>>;

    /// Revoke the linked device identified by its display name.
    async fn revoke_device_named(&self, _device_name: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Device revocation is not supported on this device type".to_string(),
        ))
    }

    /// Sync with the relay server.
    async fn sync(&self) -> E2eResult<()>;

    /// List all contacts.
    async fn list_contacts(&self) -> E2eResult<Vec<Contact>>;

    /// Get a specific contact by name or ID.
    async fn get_contact(&self, name_or_id: &str) -> E2eResult<Option<Contact>>;

    /// Get the current card for a specific contact.
    async fn get_contact_card(&self, _name_or_id: &str) -> E2eResult<Option<ContactCard>> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Contact cards not supported on this device type".to_string(),
        ))
    }

    /// Get the user's contact card.
    async fn get_card(&self) -> E2eResult<ContactCard>;

    /// Add a field to the contact card.
    async fn add_field(&self, field_type: &str, label: &str, value: &str) -> E2eResult<()>;

    /// Edit a field on the contact card.
    async fn edit_field(&self, label: &str, value: &str) -> E2eResult<()>;

    /// Remove a field from the contact card.
    async fn remove_field(&self, label: &str) -> E2eResult<()>;

    /// Update the display name.
    async fn edit_name(&self, name: &str) -> E2eResult<()>;

    /// Add an owner-private personal note to a contact.
    async fn add_personal_note(&self, _contact: &str, _note: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Personal notes not supported on this device type".to_string(),
        ))
    }

    /// Configure the emergency broadcast without prompts.
    async fn configure_emergency(&self, _contact_ids: &str, _message: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Emergency broadcast not supported on this device type".to_string(),
        ))
    }

    /// Send the configured emergency broadcast unattended; returns the
    /// command output (carries the sent/total counts).
    async fn send_emergency(&self) -> E2eResult<String> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Emergency broadcast not supported on this device type".to_string(),
        ))
    }

    /// List received safety alerts as rendered `ALERT ...` lines.
    async fn list_alerts(&self) -> E2eResult<Vec<String>> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Safety alerts not supported on this device type".to_string(),
        ))
    }

    /// Read an owner-private personal note from a contact.
    async fn read_personal_note(&self, _contact: &str) -> E2eResult<Option<String>> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Personal notes not supported on this device type".to_string(),
        ))
    }

    /// Delete an owner-private personal note from a contact.
    async fn delete_personal_note(&self, _contact: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Personal notes not supported on this device type".to_string(),
        ))
    }

    /// Create a visibility label.
    async fn create_label(&self, _name: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Labels not supported on this device type".to_string(),
        ))
    }

    /// Delete a visibility label.
    async fn delete_label(&self, _name: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Labels not supported on this device type".to_string(),
        ))
    }

    /// List all visibility labels.
    async fn list_labels(&self) -> E2eResult<Vec<String>> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Labels not supported on this device type".to_string(),
        ))
    }

    /// Add a contact to a label.
    async fn add_contact_to_label(&self, _label: &str, _contact: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Labels not supported on this device type".to_string(),
        ))
    }

    /// Remove a contact from a label.
    async fn remove_contact_from_label(&self, _label: &str, _contact: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Labels not supported on this device type".to_string(),
        ))
    }

    /// Show a field to contacts in a label.
    async fn show_field_to_label(&self, _label: &str, _field: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Labels not supported on this device type".to_string(),
        ))
    }

    /// Hide a field from contacts in a label.
    async fn hide_field_from_label(&self, _label: &str, _field: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Labels not supported on this device type".to_string(),
        ))
    }

    /// Read a label's owner-private state (members, visible fields, overrides).
    async fn label_state(&self, _label: &str) -> E2eResult<LabelState> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Labels not supported on this device type".to_string(),
        ))
    }

    /// Set (`Some`) or clear (`None`) the display name a label's contacts see.
    async fn set_label_name_override(&self, _label: &str, _name: Option<&str>) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Label presentation overrides not supported on this device type".to_string(),
        ))
    }

    /// Set (`Some`) or clear (`None`) the bio a label's contacts see.
    async fn set_label_bio_override(&self, _label: &str, _bio: Option<&str>) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Label presentation overrides not supported on this device type".to_string(),
        ))
    }

    /// Set (`Some(image path)`) or clear (`None`) the avatar a label's contacts see.
    async fn set_label_avatar_override(
        &self,
        _label: &str,
        _image: Option<&std::path::Path>,
    ) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Label presentation overrides not supported on this device type".to_string(),
        ))
    }

    /// Create an owner-private tag.
    async fn create_tag(&self, _name: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Tags not supported on this device type".to_string(),
        ))
    }

    /// Delete an owner-private tag.
    async fn delete_tag(&self, _name: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Tags not supported on this device type".to_string(),
        ))
    }

    /// List owner-private tags with their member contact ids.
    async fn list_tags(&self) -> E2eResult<Vec<TagState>> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Tags not supported on this device type".to_string(),
        ))
    }

    /// Add a contact to a tag.
    async fn add_contact_to_tag(&self, _tag: &str, _contact: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Tags not supported on this device type".to_string(),
        ))
    }

    /// Remove a contact from a tag.
    async fn remove_contact_from_tag(&self, _tag: &str, _contact: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Tags not supported on this device type".to_string(),
        ))
    }

    /// Hide a field from a specific contact.
    async fn hide_field_from_contact(&self, _contact: &str, _field: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Contact visibility not supported on this device type".to_string(),
        ))
    }

    /// Show a field to a specific contact.
    async fn unhide_field_to_contact(&self, _contact: &str, _field: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Contact visibility not supported on this device type".to_string(),
        ))
    }

    /// Remove a per-contact visibility override, so the field falls back to
    /// its group/label rule.
    async fn clear_contact_override(&self, _contact: &str, _field: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Contact visibility not supported on this device type".to_string(),
        ))
    }

    /// Archive, ignore or block a contact, or undo one of those.
    async fn apply_contact_lifecycle(
        &self,
        _contact: &str,
        _action: ContactLifecycleAction,
    ) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Contact lifecycle not supported on this device type".to_string(),
        ))
    }

    /// The archived, ignored and blocked flags this device holds for a contact.
    async fn contact_lifecycle(&self, _contact: &str) -> E2eResult<ContactLifecycle> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Contact lifecycle not supported on this device type".to_string(),
        ))
    }

    /// One own-card field's visibility toward a contact, and whether it
    /// comes from an override or the inherited rule.
    async fn contact_field_visibility(
        &self,
        _contact: &str,
        _field: &str,
    ) -> E2eResult<ContactFieldVisibility> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Contact visibility not supported on this device type".to_string(),
        ))
    }

    /// Get the public identity ID (hex-encoded signing public key).
    ///
    /// Available after `create_identity` is called. Used for recovery claims.
    async fn get_public_id(&self) -> E2eResult<String> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Public ID not available on this device type".to_string(),
        ))
    }

    /// Mark a contact's fingerprint as verified.
    async fn verify_contact(&self, _contact: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Contact verification not supported on this device type".to_string(),
        ))
    }

    /// Create a recovery claim (returns claim data).
    async fn create_recovery_claim(&self, _old_public_key: &str) -> E2eResult<String> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Recovery not supported on this device type".to_string(),
        ))
    }

    /// Vouch for someone's recovery claim (returns voucher data).
    async fn vouch_for_recovery(&self, _claim_data: &str) -> E2eResult<String> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Recovery not supported on this device type".to_string(),
        ))
    }

    /// Add a voucher to a recovery proof.
    async fn add_recovery_voucher(&self, _voucher_data: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Recovery not supported on this device type".to_string(),
        ))
    }

    /// Get recovery proof (returns proof data if complete).
    async fn get_recovery_proof(&self) -> E2eResult<Option<String>> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Recovery not supported on this device type".to_string(),
        ))
    }

    /// Export identity backup (returns backup file path).
    async fn export_backup(&self, _password: &str) -> E2eResult<String> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Backup not supported on this device type".to_string(),
        ))
    }

    /// Import identity from backup.
    async fn import_backup(&self, _path: &str, _password: &str) -> E2eResult<()> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Backup not supported on this device type".to_string(),
        ))
    }

    /// Set network conditions for this device.
    ///
    /// This is used for testing offline scenarios, flaky networks, etc.
    /// Not all device types support this - defaults to no-op.
    async fn set_network(&self, _config: NetworkConfig) -> E2eResult<()> {
        // Default implementation does nothing
        Ok(())
    }

    /// Get current network configuration.
    fn network_config(&self) -> NetworkConfig {
        NetworkConfig::default()
    }

    /// Background the app (move to background state).
    ///
    /// Only applicable for mobile and desktop devices.
    async fn background_app(&self) -> E2eResult<()> {
        // Default implementation does nothing (CLI doesn't have background state)
        Ok(())
    }

    /// Foreground the app (bring to front).
    ///
    /// Only applicable for mobile and desktop devices.
    async fn foreground_app(&self) -> E2eResult<()> {
        // Default implementation does nothing
        Ok(())
    }

    /// Kill the app process.
    ///
    /// Only applicable for mobile and desktop devices.
    async fn kill_app(&self) -> E2eResult<()> {
        // Default implementation does nothing
        Ok(())
    }

    /// Launch the app.
    ///
    /// Only applicable for mobile and desktop devices.
    async fn launch_app(&self) -> E2eResult<()> {
        // Default implementation does nothing
        Ok(())
    }

    /// Simulate device restart.
    ///
    /// This simulates app cold start after device reboot.
    async fn restart_device(&self) -> E2eResult<()> {
        // Default implementation: kill and launch
        self.kill_app().await?;
        self.launch_app().await?;
        Ok(())
    }

    /// Start proximity verification (generates audio challenge).
    ///
    /// Only applicable for mobile devices with audio capability.
    async fn start_proximity_verification(&self) -> E2eResult<String> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Proximity verification not supported on this device type".to_string(),
        ))
    }

    /// Verify proximity using audio challenge.
    ///
    /// Only applicable for mobile devices with audio capability.
    async fn verify_proximity(&self, _challenge: &str) -> E2eResult<bool> {
        Err(crate::error::E2eError::DeviceNotSupported(
            "Proximity verification not supported on this device type".to_string(),
        ))
    }

    /// Check if this device supports network simulation.
    fn supports_network_simulation(&self) -> bool {
        false
    }

    /// Check if this device supports app lifecycle control.
    fn supports_lifecycle_control(&self) -> bool {
        false
    }

    /// Check if this device supports proximity verification.
    fn supports_proximity_verification(&self) -> bool {
        false
    }
}
