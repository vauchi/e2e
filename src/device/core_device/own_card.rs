// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! The own-card field changes, made as the CLI's `card edit` and
//! `card remove` make them: change the card, then propagate the difference.

use vauchi_core::{Vauchi, VauchiError};

use super::support::core_error;
use crate::error::{E2eError, E2eResult};

fn current_card(vauchi: &Vauchi) -> E2eResult<vauchi_core::ContactCard> {
    vauchi
        .own_card()
        .map_err(core_error)?
        .ok_or_else(|| E2eError::device("No own card"))
}

pub(super) fn edit_field(vauchi: &Vauchi, label: &str, value: &str) -> E2eResult<()> {
    let old_card = current_card(vauchi)?;
    let field_id = match vauchi.resolve_own_field_id(label) {
        Ok(id) => id,
        Err(VauchiError::NotFound(_)) => {
            return Err(E2eError::device(format!("Field '{label}' not found")));
        }
        Err(error) => return Err(core_error(error)),
    };
    let mut new_card = old_card.clone();
    new_card
        .update_field_value(&field_id, value, vauchi.clock().unix_seconds())
        .map_err(|error| E2eError::device(format!("{error}")))?;
    vauchi.update_own_card(&new_card).map_err(core_error)?;
    vauchi
        .propagate_card_update(&old_card, &new_card)
        .map_err(core_error)?;
    Ok(())
}

pub(super) fn remove_field(vauchi: &Vauchi, label: &str) -> E2eResult<()> {
    let old_card = current_card(vauchi)?;
    if !vauchi.remove_own_field(label).map_err(core_error)? {
        return Err(E2eError::device(format!("Field '{label}' not found")));
    }
    let new_card = current_card(vauchi)?;
    vauchi
        .propagate_card_update(&old_card, &new_card)
        .map_err(core_error)?;
    Ok(())
}
