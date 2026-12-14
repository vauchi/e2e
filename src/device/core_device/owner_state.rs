// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! The owner-side emergency and per-contact visibility calls, made as the
//! CLI's `emergency` and `contacts` commands make them.

use std::sync::{Arc, Mutex};

use vauchi_core::{FieldVisibility, Vauchi, VauchiEvent};

use super::super::{
    ContactCard, ContactFieldVisibility, ContactLifecycle, ContactLifecycleAction, VisibilitySource,
};
use super::support::{core_error, find_contact, to_e2e_card};
use crate::error::{E2eError, E2eResult};

pub(super) fn configure_emergency(
    vauchi: &mut Vauchi,
    contact_ids: &str,
    message: &str,
) -> E2eResult<()> {
    let contact_ids: Vec<String> = contact_ids
        .split(',')
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect();
    if contact_ids.is_empty() {
        return Err(E2eError::device("At least one contact ID is required"));
    }
    vauchi
        .configure_emergency_broadcast(contact_ids, message.to_string(), false)
        .map_err(core_error)
}

pub(super) fn send_emergency(vauchi: &mut Vauchi) -> E2eResult<String> {
    if vauchi
        .load_emergency_config()
        .map_err(core_error)?
        .is_none()
    {
        return Err(E2eError::device("No emergency broadcast configured"));
    }
    let result = vauchi.send_emergency_broadcast().map_err(core_error)?;
    Ok(format!(
        "Emergency broadcast sent: {}/{} contacts reached",
        result.sent, result.total
    ))
}

/// Sets a per-contact override, or clears it when `visible` is `None`.
pub(super) fn set_override(
    vauchi: &Vauchi,
    contact: &str,
    field: &str,
    visible: Option<bool>,
) -> E2eResult<()> {
    let contact = find_contact(vauchi, contact)?
        .ok_or_else(|| E2eError::device(format!("Contact not found: {contact}")))?;
    let field_id = vauchi.resolve_own_field_id(field).map_err(core_error)?;
    match visible {
        Some(visible) => {
            vauchi.set_contact_visibility_override_and_repropagate(contact.id(), &field_id, visible)
        }
        None => vauchi.remove_contact_visibility_override_and_repropagate(contact.id(), &field_id),
    }
    .map_err(core_error)
}

pub(super) fn field_visibility(
    vauchi: &Vauchi,
    contact: &str,
    field: &str,
) -> E2eResult<ContactFieldVisibility> {
    let contact = find_contact(vauchi, contact)?
        .ok_or_else(|| E2eError::device(format!("Contact not found: {contact}")))?;
    let card = vauchi
        .own_card()
        .map_err(core_error)?
        .ok_or_else(|| E2eError::device("No own card"))?;
    let own_field = card
        .fields()
        .iter()
        .find(|candidate| candidate.label() == field)
        .ok_or_else(|| E2eError::device(format!("No own field labelled {field:?}")))?;
    let overrides = vauchi
        .get_contact_visibility_overrides(contact.id())
        .map_err(core_error)?;
    if let Some(visible) = overrides.get(own_field.id()) {
        return Ok(ContactFieldVisibility {
            visible: *visible,
            source: VisibilitySource::Override,
        });
    }
    let rules = contact
        .visibility_rules()
        .ok_or_else(|| E2eError::device("Imported contacts have no visibility rules"))?;
    let visible = match rules.get(own_field.id()) {
        FieldVisibility::Everyone => true,
        FieldVisibility::Contacts(allowed) => allowed.contains(&contact.id().to_string()),
        _ => false,
    };
    Ok(ContactFieldVisibility {
        visible,
        source: VisibilitySource::Inherited,
    })
}

/// `contacts show --raw`: the exact id or a search hit, and its card.
pub(super) fn contact_card(vauchi: &Vauchi, name_or_id: &str) -> E2eResult<Option<ContactCard>> {
    let contact = match vauchi.get_contact(name_or_id).map_err(core_error)? {
        Some(contact) => Some(contact),
        None => vauchi
            .search_contacts(name_or_id)
            .ok()
            .and_then(|found| found.into_iter().next()),
    };
    Ok(contact.map(|contact| to_e2e_card(contact.card())))
}

/// `alerts`: the emergency alerts Core surfaces, rendered as the command
/// renders them.
pub(super) fn list_alerts(vauchi: &mut Vauchi) -> E2eResult<Vec<String>> {
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = Arc::clone(&lines);
    vauchi.events().on_event(move |event| {
        if let VauchiEvent::EmergencyAlertReceived {
            contact_id,
            message,
            timestamp,
            alert_nonce,
            ..
        } = event
        {
            sink.lock().expect("alert sink").push(format!(
                "ALERT kind=emergency contact={} nonce={} at={} message={}",
                contact_id,
                hex::encode(alert_nonce),
                timestamp,
                message
            ));
        }
    });
    vauchi.surface_pending_safety_alerts().map_err(core_error)?;
    let lines = lines.lock().expect("alert sink").clone();
    Ok(lines)
}

/// `contacts archive|unarchive|ignore|unignore|block|unblock`.
pub(super) fn apply_lifecycle(
    vauchi: &Vauchi,
    contact: &str,
    action: ContactLifecycleAction,
) -> E2eResult<()> {
    let contact = find_contact(vauchi, contact)?
        .ok_or_else(|| E2eError::device(format!("Contact not found: {contact}")))?;
    let id = contact.id();
    match action {
        ContactLifecycleAction::Archive if !contact.is_exchanged() => {
            return Err(E2eError::device("Only exchanged contacts can be archived"));
        }
        ContactLifecycleAction::Archive => vauchi.archive_contact(id),
        ContactLifecycleAction::Unarchive => vauchi.unarchive_contact(id),
        ContactLifecycleAction::Ignore => vauchi.ignore_contact(id),
        ContactLifecycleAction::Unignore => vauchi.unignore_contact(id),
        ContactLifecycleAction::Block if contact.is_blocked() => Ok(()),
        ContactLifecycleAction::Block => vauchi.block_contact(id),
        ContactLifecycleAction::Unblock if !contact.is_blocked() => Ok(()),
        ContactLifecycleAction::Unblock => vauchi.unblock_contact(id),
    }
    .map_err(core_error)
}

/// `contacts show --raw`: the archived, ignored and blocked flags.
pub(super) fn lifecycle(vauchi: &Vauchi, contact: &str) -> E2eResult<ContactLifecycle> {
    let contact = find_contact(vauchi, contact)?
        .ok_or_else(|| E2eError::device(format!("Contact not found: {contact}")))?;
    Ok(ContactLifecycle {
        archived: contact.is_archived(),
        ignored: contact.is_ignored(),
        blocked: contact.is_blocked(),
    })
}
