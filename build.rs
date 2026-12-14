// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Sets `core_checkout` when this build takes Core from a local checkout
//! and not from the pinned release: after `ci/point-core-at.sh`, or under a
//! workspace slot's `[patch]` in `.cargo/config.toml`. Either way
//! `Cargo.lock` then lists `vauchi-core` without a source. The pinned
//! release has no cohort exchange calls, and Core `main` needs them for a
//! contact to receive anything (vauchi/private#1641). Assumes a checkout is
//! at least that new. Goes away with the pin's move to a release that has
//! the calls.

use std::fs;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(core_checkout)");
    println!("cargo:rerun-if-changed=Cargo.lock");
    let lock = fs::read_to_string("Cargo.lock").expect("the crate's own Cargo.lock");
    let from_checkout = lock
        .split("[[package]]")
        .find(|package| package.contains("\nname = \"vauchi-core\"\n"))
        .is_some_and(|core| !core.contains("\nsource = "));
    if from_checkout {
        println!("cargo:rustc-cfg=core_checkout");
    }
}
