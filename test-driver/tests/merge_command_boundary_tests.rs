// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

const MERGE_COMMAND: &str = include_str!("../src/commands/contacts/merge_cmd.rs");

// @internal
#[test]
fn cli_merge_delegates_the_whole_operation_to_core() {
    assert_eq!(MERGE_COMMAND.matches("wb.merge_contacts(").count(), 1);
    for bypass in [
        "contact::merge::merge_contacts",
        "wb.update_contact(",
        "wb.remove_contact(",
    ] {
        assert!(
            !MERGE_COMMAND.contains(bypass),
            "CLI must not compose around the Core merge operation: {bypass}"
        );
    }
}
