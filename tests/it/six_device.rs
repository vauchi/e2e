// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Arrange helpers shared by the six-device (A1-A3, B1-B3) certifications,
//! and the bounded convergence wait the multi-device tests share.

use vauchi_e2e_tests::prelude::*;

/// Most sync rounds [`await_convergence`] runs before it fails. Core's
/// in-process device takes more rounds to converge than the CLI, and not
/// the same number each run (private#1638).
pub(crate) const CONVERGENCE_ROUND_LIMIT: usize = 12;
/// Whole-registry transfers can need more rounds than contact-only waits.
const LINKED_TOPOLOGY_ROUND_LIMIT: usize = 24;
const EXCHANGED_CONTACTS_ROUND_LIMIT: usize = 24;

/// What every device held after a sync round, and whether that is the
/// state a wait is for.
pub(crate) struct Convergence {
    pub(crate) reached: bool,
    pub(crate) held: String,
}

impl Convergence {
    /// Reached when every part is; holds every part's report.
    pub(crate) fn all(parts: impl IntoIterator<Item = Convergence>) -> Convergence {
        let (mut reached, mut held) = (true, Vec::new());
        for part in parts {
            reached &= part.reached;
            held.push(part.held);
        }
        Convergence {
            reached,
            held: held.join("; "),
        }
    }
}

/// Runs sync rounds, each on a cohort minute of its own, until `state`
/// reports convergence. Panics after
/// [`CONVERGENCE_ROUND_LIMIT`] rounds with what each device held.
pub(crate) async fn await_convergence<F, Fut>(orch: &Orchestrator, what: &str, state: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Convergence>,
{
    await_convergence_within(orch, what, CONVERGENCE_ROUND_LIMIT, state).await;
}

pub(crate) async fn await_convergence_within<F, Fut>(
    orch: &Orchestrator,
    what: &str,
    rounds: usize,
    mut state: F,
) where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Convergence>,
{
    let mut held = String::new();
    for round in 1..=rounds {
        orch.sync_all_next_minute()
            .await
            .expect("sync round should succeed");
        let observed = state().await;
        if observed.reached {
            eprintln!("{what}: converged after {round} sync round(s)");
            return;
        }
        held = observed.held;
    }
    panic!("{what}: not converged after {rounds} sync rounds; held: {held}");
}

/// Waits until every device of every user lists all of that user's devices.
pub(crate) async fn await_owner_topology(orch: &Orchestrator) {
    await_convergence_within(
        orch,
        "linked-device topology",
        LINKED_TOPOLOGY_ROUND_LIMIT,
        || owner_topology(orch),
    )
    .await
}

async fn owner_topology(orch: &Orchestrator) -> Convergence {
    let mut parts = Vec::new();
    for user in orch.users() {
        let user = user.read().await;
        let expected = user.device_count();
        let mut listed = Vec::new();
        for device in user.devices() {
            listed.push(device.read().await.list_devices().await.map(|d| d.len()));
        }
        parts.push(Convergence {
            reached: listed
                .iter()
                .all(|count| matches!(count, Ok(n) if *n == expected)),
            held: format!("{} devices list {listed:?} of {expected}", user.name()),
        });
    }
    Convergence::all(parts)
}

/// Whether each of `user`'s devices at `device_indices` lists a contact
/// named each of `contact_names`.
pub(crate) async fn contacts_on_devices(
    user: &SharedUser,
    device_indices: &[usize],
    contact_names: &[&str],
) -> Convergence {
    let user = user.read().await;
    let mut reached = true;
    let mut held = Vec::new();
    for &index in device_indices {
        let names = match user.list_contacts_on_device(index).await {
            Ok(contacts) => contacts.into_iter().map(|c| c.name).collect::<Vec<_>>(),
            Err(error) => vec![format!("<list failed: {error}>")],
        };
        reached &= contact_names
            .iter()
            .all(|wanted| names.iter().any(|name| name == wanted));
        held.push(format!("device {}={names:?}", index + 1));
    }
    Convergence {
        reached,
        held: format!("{} contacts: {}", user.name(), held.join(" ")),
    }
}

/// Waits until all three of Alice's devices list Bob and all three of
/// Bob's list Alice.
async fn await_exchanged_contacts(orch: &Orchestrator, alice: &SharedUser, bob: &SharedUser) {
    await_convergence_within(
        orch,
        "the exchanged contact on all six devices",
        EXCHANGED_CONTACTS_ROUND_LIMIT,
        || async {
            Convergence::all([
                contacts_on_devices(alice, &[0, 1, 2], &["Bob"]).await,
                contacts_on_devices(bob, &[0, 1, 2], &["Alice"]).await,
            ])
        },
    )
    .await
}

pub(crate) fn exchanged_contact_id(contacts: &[Contact], display_name: &str) -> String {
    contacts
        .iter()
        .find(|contact| contact.name == display_name && contact.id.is_some())
        .and_then(|contact| contact.id.clone())
        .unwrap_or_else(|| {
            panic!(
                "exchange should leave an addressable {display_name} contact; contacts={contacts:?}"
            )
        })
}

pub(crate) type SharedUser = std::sync::Arc<tokio::sync::RwLock<User>>;

/// Three linked devices per user through split OHTTP, A1<->B1 exchanged,
/// and the exchange synchronized to every linked device.
pub(crate) async fn exchanged_six_device_pair(orch: &mut Orchestrator) -> (SharedUser, SharedUser) {
    let (alice, bob) = linked_six_devices(orch).await;
    exchange_primaries(orch, &alice, &bob).await;
    (alice, bob)
}

/// Three linked devices per user through split OHTTP, once every device
/// lists all three of its user's devices.
pub(crate) async fn linked_six_devices(orch: &mut Orchestrator) -> (SharedUser, SharedUser) {
    orch.add_user_split_ohttp("Alice", 3)
        .expect("Failed to add Alice through split OHTTP");
    orch.add_user_split_ohttp("Bob", 3)
        .expect("Failed to add Bob through split OHTTP");
    orch.create_all_identities()
        .await
        .expect("Failed to create identities");
    orch.link_all_devices()
        .await
        .expect("Failed to link all six devices");
    await_owner_topology(orch).await;
    (
        orch.user("Alice").expect("Alice should exist"),
        orch.user("Bob").expect("Bob should exist"),
    )
}

/// A1 and B1 exchange; returns once every device of each lists the other.
pub(crate) async fn exchange_primaries(orch: &Orchestrator, alice: &SharedUser, bob: &SharedUser) {
    {
        let alice = alice.read().await;
        let bob = bob.read().await;
        let alice_qr = alice
            .generate_qr_from_device(0)
            .await
            .expect("A1 should start exchange");
        let bob_qr = bob
            .generate_qr_from_device(0)
            .await
            .expect("B1 should start exchange");
        bob.complete_exchange_on_device(0, &alice_qr)
            .await
            .expect("B1 should complete exchange");
        alice
            .complete_exchange_on_device(0, &bob_qr)
            .await
            .expect("A1 should complete exchange");
    }
    await_exchanged_contacts(orch, alice, bob).await;
}

/// `rounds` sync rounds, each on a cohort minute of its own
/// ([`Orchestrator::sync_all_next_minute`]): Core gives a device one sync a
/// minute.
pub(crate) async fn sync_rounds(orch: &Orchestrator, rounds: usize) {
    for _ in 0..rounds {
        orch.sync_all_next_minute()
            .await
            .expect("sync round should succeed");
    }
}

/// Run sync rounds, each on a cohort minute of its own, until `converged`
/// reports true; false after `max_rounds`.
pub(crate) async fn sync_until<F, Fut>(orch: &Orchestrator, max_rounds: usize, converged: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    rounds_until(max_rounds, || orch.sync_all_next_minute(), converged).await
}

async fn rounds_until<R, RoundFut, F, Fut>(
    max_rounds: usize,
    mut round: R,
    mut converged: F,
) -> bool
where
    R: FnMut() -> RoundFut,
    RoundFut: std::future::Future<Output = E2eResult<()>>,
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..max_rounds {
        round().await.expect("sync round should succeed");
        if converged().await {
            return true;
        }
    }
    false
}

pub(crate) async fn contact_id_on_device(
    user: &SharedUser,
    device_index: usize,
    contact_name: &str,
) -> String {
    let contacts = user
        .read()
        .await
        .list_contacts_on_device(device_index)
        .await
        .expect("device should list contacts after exchange");
    exchanged_contact_id(&contacts, contact_name)
}
