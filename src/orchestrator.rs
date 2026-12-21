// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Test orchestrator for E2E testing.
//!
//! Provides lower-level coordination of relays, users, and devices
//! when the Scenario DSL doesn't meet specific needs.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::RwLock;
use tokio::time::sleep;
use tracing::{debug, info};

use crate::device::{CliDevice, DeviceType};
use crate::error::{E2eError, E2eResult};
use crate::ohttp_relay_manager::{OhttpRelayConfig, OhttpRelayManager};
use crate::relay_manager::{RelayConfig, RelayManager};
use crate::test_clock::ClockSteps;
use crate::user::{User, UserBuilder};

/// Env var the cli and tui read as their relay's OHTTP trust anchor
/// (#288). The orchestrator sets it on every spawned subprocess to the
/// local relay's test anchor, so they take gateway keys only from that
/// relay's signed chain. No key is compiled in any more.
const CLI_RELAY_ANCHOR_ENV: &str = "VAUCHI_RELAY_ANCHOR";
const CLI_OHTTP_RELAY_URL_ENV: &str = "VAUCHI_OHTTP_RELAY_URL";

/// Configuration for the orchestrator.
#[derive(Debug, Clone)]
pub struct OrchestratorConfig {
    /// Relay configuration.
    pub relay_config: RelayConfig,
    /// Number of relays to spawn.
    pub relay_count: usize,
    /// Delay between operations (for observability).
    pub operation_delay: Duration,
    /// Spawn an `OhttpRelayManager` (the outer privacy hop) alongside
    /// the relay, and route CLI traffic through it. When `false`, explicit
    /// transport-isolation scenarios identify the application via the main
    /// listener's HTTP origin and use the same relay's separate HTTP gateway
    /// origin for OHTTP.
    ///
    /// Production runs every request through an outer ohttp-relay per
    /// ADR-037 (gateway and forwarding-relay must be distinct
    /// entities). Setting this to `true` makes the test harness exercise
    /// the same path, catching outer-hop regressions (proxy caching and
    /// header forwarding) before release. Generic functional scenarios
    /// disable throttling; rate limiting has a dedicated integration test.
    ///
    /// Source record: `_private/docs/problems/2026-04-27-e2e-ohttp-default/`.
    pub with_ohttp_relay: bool,
    /// Configuration for the spawned ohttp-relay (only used when
    /// `with_ohttp_relay` is `true`).
    pub ohttp_relay_config: OhttpRelayConfig,
}

impl Default for OrchestratorConfig {
    fn default() -> Self {
        Self {
            relay_config: RelayConfig::default(),
            relay_count: 1,
            operation_delay: Duration::from_millis(100),
            with_ohttp_relay: true,
            ohttp_relay_config: OhttpRelayConfig {
                rate_limit_per_sec: 0,
                // Tests move the relay across days with its test clock; the
                // outer relay bounds its key cache by the real clock, so a
                // cache would keep serving a day the relay has left (#288).
                key_cache_ttl_secs: 0,
                ..Default::default()
            },
        }
    }
}

impl OrchestratorConfig {
    /// Configure a multi-relay transport-isolation scenario.
    ///
    /// The outer OHTTP manager currently maps to one application relay, so
    /// tests whose subject is application-relay failover must opt into this
    /// narrower direct topology explicitly. Ordinary scenarios use OHTTP.
    pub fn multi_relay_transport_isolation(relay_count: usize) -> Self {
        Self {
            relay_count,
            with_ohttp_relay: false,
            ..Self::default()
        }
    }
}

/// E2E test orchestrator.
///
/// Provides direct control over relays, users, and devices for complex
/// test scenarios that don't fit the Scenario DSL pattern.
pub struct Orchestrator {
    config: OrchestratorConfig,
    relay_manager: Option<RelayManager>,
    ohttp_relay_manager: Option<OhttpRelayManager>,
    users: HashMap<String, Arc<RwLock<User>>>,
    started: bool,
    /// The local relay's test anchor as hex, set on `start()` and forwarded
    /// to every spawned cli/tui subprocess via `VAUCHI_RELAY_ANCHOR`.
    relay_anchor_hex: Option<String>,
    /// Where [`advance_clocks_a_minute`](Self::advance_clocks_a_minute)
    /// last set every clock of the test.
    clock_steps: ClockSteps,
}

impl Orchestrator {
    /// Create a new orchestrator with default configuration.
    pub fn new() -> Self {
        Self::with_config(OrchestratorConfig::default())
    }

    /// Create a new orchestrator with custom configuration.
    pub fn with_config(config: OrchestratorConfig) -> Self {
        Self {
            config,
            relay_manager: None,
            ohttp_relay_manager: None,
            users: HashMap::new(),
            started: false,
            relay_anchor_hex: None,
            clock_steps: ClockSteps::default(),
        }
    }

    /// Start the orchestrator (spawn relays, optionally an
    /// `OhttpRelayManager` per `OrchestratorConfig::with_ohttp_relay`).
    ///
    /// When the outer ohttp-relay is enabled, multi-relay configurations
    /// (`relay_count > 1`) currently fan out to a single ohttp-relay
    /// pointing at relay 0; supporting per-relay outer hops is a Phase
    /// 2 follow-up. Tests that need multiple relays today should
    /// disable `with_ohttp_relay`.
    pub async fn start(&mut self) -> E2eResult<()> {
        if self.started {
            return Err(E2eError::scenario("Orchestrator already started"));
        }

        info!(
            "Starting orchestrator with {} relay(s){}",
            self.config.relay_count,
            if self.config.with_ohttp_relay {
                " + ohttp-relay"
            } else {
                ""
            }
        );

        let mut relay_manager = RelayManager::with_config(self.config.relay_config.clone()).await?;
        relay_manager.spawn(self.config.relay_count).await?;

        if self.config.with_ohttp_relay {
            if self.config.relay_count > 1 {
                return Err(E2eError::scenario(
                    "with_ohttp_relay does not yet support relay_count > 1 \
                     (see Phase 2 of 2026-04-27-e2e-ohttp-default)",
                ));
            }
            let upstream = relay_manager.relay_http_url(0).ok_or_else(|| {
                E2eError::scenario("relay HTTP URL unavailable for ohttp-relay forwarding")
            })?;
            let upstream = upstream.to_string();
            let mut ohttp_mgr = OhttpRelayManager::new(self.config.ohttp_relay_config.clone())?;
            ohttp_mgr.spawn(&upstream).await?;
            self.ohttp_relay_manager = Some(ohttp_mgr);
        }

        self.relay_manager = Some(relay_manager);

        // Hand every cli the relay's test anchor, so it takes gateway keys
        // only from the relay's signed chain, as a production client will.
        self.relay_anchor_hex = self
            .relay_manager
            .as_ref()
            .and_then(|manager| manager.relay(0))
            .and_then(|relay| relay.ohttp_anchor())
            .map(hex::encode);

        self.started = true;

        Ok(())
    }

    /// Stop the orchestrator (cleanup ohttp-relay first, then relays —
    /// tear down outside-in so the proxy doesn't outlive its upstream).
    pub async fn stop(&mut self) -> E2eResult<()> {
        if let Some(mut ohttp_mgr) = self.ohttp_relay_manager.take() {
            ohttp_mgr.stop().await;
        }
        if let Some(mut relay_manager) = self.relay_manager.take() {
            info!("Stopping orchestrator");
            relay_manager.stop_all().await;
        }
        self.started = false;
        Ok(())
    }

    /// Check if the orchestrator is running.
    pub fn is_running(&self) -> bool {
        self.started
    }

    /// Get the primary relay URL (WebSocket).
    pub fn primary_relay_url(&self) -> E2eResult<String> {
        self.relay_manager
            .as_ref()
            .and_then(|rm| rm.relay_url(0))
            .map(|s| s.to_string())
            .ok_or_else(|| E2eError::scenario("No relay available"))
    }

    /// Get the primary relay HTTP API URL.
    ///
    /// The v2 endpoints (OHTTP, exchange, sync) are served on the
    /// HTTP/metrics port, not the WebSocket port.
    pub fn primary_relay_http_url(&self) -> E2eResult<String> {
        self.relay_manager
            .as_ref()
            .and_then(|rm| rm.relay_http_url(0))
            .map(|s| s.to_string())
            .ok_or_else(|| E2eError::scenario("No relay HTTP API available"))
    }

    /// Get the URL the CLI should use as its `--relay`.
    ///
    /// With the default OHTTP topology, `--relay` identifies the application
    /// relay and `VAUCHI_OHTTP_RELAY_URL` separately identifies the outer hop.
    /// Explicit transport-isolation scenarios without an outer hop use the
    /// main listener's HTTP origin instead.
    pub fn primary_cli_relay_url(&self) -> E2eResult<String> {
        if self.ohttp_relay_url().is_some() {
            self.primary_relay_http_url()
        } else {
            let relay_url = self.primary_relay_url()?;
            relay_url
                .strip_prefix("ws://")
                .map(|rest| format!("http://{rest}"))
                .or_else(|| {
                    relay_url
                        .strip_prefix("wss://")
                        .map(|rest| format!("https://{rest}"))
                })
                .ok_or_else(|| E2eError::relay("relay URL must use ws:// or wss://"))
        }
    }

    /// Get the spawned ohttp-relay URL, if `with_ohttp_relay` is active.
    pub fn ohttp_relay_url(&self) -> Option<String> {
        self.ohttp_relay_manager.as_ref().and_then(|m| m.url())
    }

    /// Prometheus metrics URL of the primary application relay.
    pub fn primary_relay_metrics_url(&self) -> E2eResult<String> {
        self.relay_manager
            .as_ref()
            .and_then(|manager| manager.relay(0))
            .map(|relay| relay.metrics_url())
            .ok_or_else(|| E2eError::scenario("No relay available"))
    }

    /// Stdout/stderr lines captured from application relay `index` so far.
    pub fn relay_captured_output(&self, index: usize) -> E2eResult<Vec<String>> {
        self.relay_manager
            .as_ref()
            .and_then(|manager| manager.relay(index))
            .map(|relay| relay.captured_output())
            .ok_or_else(|| E2eError::scenario(format!("No relay at index {index}")))
    }

    /// Stdout/stderr lines captured from the outer OHTTP relay so far.
    pub fn ohttp_relay_captured_output(&self) -> E2eResult<Vec<String>> {
        self.ohttp_relay_manager
            .as_ref()
            .and_then(|manager| manager.instance())
            .map(|instance| instance.captured_output())
            .ok_or_else(|| E2eError::scenario("No OHTTP relay available"))
    }

    /// Arm the E2E-only outer-relay duplicate-delivery controller.
    pub async fn arm_ohttp_duplicate_next_forward(&self) -> E2eResult<()> {
        let manager = self.ohttp_relay_manager.as_ref().ok_or_else(|| {
            E2eError::relay("duplicate OHTTP delivery requires an outer OHTTP relay")
        })?;
        manager.arm_duplicate_next_forward().await
    }

    /// Arm the E2E-only outer-relay opaque-forward reorder controller.
    pub async fn arm_ohttp_reorder_next_forward(&self) -> E2eResult<()> {
        let manager = self.ohttp_relay_manager.as_ref().ok_or_else(|| {
            E2eError::relay("reordered OHTTP delivery requires an outer OHTTP relay")
        })?;
        manager.arm_reorder_next_forward().await
    }

    /// Wait until the E2E-only outer relay has held its reordered forward.
    pub async fn wait_for_ohttp_reorder_pending(&self) -> E2eResult<()> {
        let manager = self.ohttp_relay_manager.as_ref().ok_or_else(|| {
            E2eError::relay("reordered OHTTP delivery requires an outer OHTTP relay")
        })?;
        manager.wait_for_reorder_pending().await
    }

    fn cli_ohttp_route_url(&self) -> E2eResult<String> {
        self.ohttp_relay_url()
            .map_or_else(|| self.primary_relay_http_url(), Ok)
    }

    /// Get all relay URLs.
    pub fn all_relay_urls(&self) -> Vec<String> {
        self.relay_manager
            .as_ref()
            .map(|rm| rm.all_urls().iter().map(|s| s.to_string()).collect())
            .unwrap_or_default()
    }

    /// Get a relay URL by index.
    pub fn relay_url(&self, index: usize) -> E2eResult<String> {
        self.relay_manager
            .as_ref()
            .and_then(|rm| rm.relay_url(index))
            .map(|s| s.to_string())
            .ok_or_else(|| E2eError::scenario(format!("Relay {} not available", index)))
    }

    /// Add a user with the specified number of devices.
    pub fn add_user(
        &mut self,
        name: impl Into<String>,
        device_count: usize,
    ) -> E2eResult<Arc<RwLock<User>>> {
        let name = name.into();
        let relay_url = self.primary_cli_relay_url()?;

        info!("Adding user '{}' with {} device(s)", name, device_count);

        let user = UserBuilder::new(&name, relay_url)
            .with_devices(device_count)
            .with_extra_env(self.cli_extra_env()?)
            .build()?;

        let user = self.insert_user(name, user)?;

        Ok(user)
    }

    /// Add a user with one CLI device running the previous store
    /// release's CLI, routed like [`add_user`](Self::add_user) (private#1111).
    pub fn add_user_on_previous_release(
        &mut self,
        name: impl Into<String>,
    ) -> E2eResult<Arc<RwLock<User>>> {
        let name = name.into();
        let relay_url = self.primary_cli_relay_url()?;
        let cli_path = CliDevice::find_previous_release_cli()?;
        info!("Adding user '{name}' on the previous release's CLI");

        let mut user = UserBuilder::new(&name, relay_url.clone())
            .with_devices(0)
            .build()?;
        user.add_cli_device_running(&relay_url, &self.cli_extra_env()?, cli_path)?;

        let user = self.insert_user(name, user)?;
        Ok(user)
    }

    /// Adds `user` to the test, its devices on the clocks' last step.
    fn insert_user(&mut self, name: String, user: User) -> E2eResult<Arc<RwLock<User>>> {
        self.clock_steps.join(user.devices())?;
        let user = Arc::new(RwLock::new(user));
        self.users.insert(name, user.clone());
        Ok(user)
    }

    /// The environment every CLI device gets: the OHTTP route and, when the
    /// relay has one, its anchor.
    fn cli_extra_env(&self) -> E2eResult<HashMap<String, String>> {
        let mut extra_env = HashMap::new();
        extra_env.insert(
            CLI_OHTTP_RELAY_URL_ENV.to_string(),
            self.cli_ohttp_route_url()?,
        );
        if let Some(hex) = self.relay_anchor_hex.as_ref() {
            extra_env.insert(CLI_RELAY_ANCHOR_ENV.to_string(), hex.clone());
        }
        Ok(extra_env)
    }

    /// Add a user configured **production-shaped**: `--relay` points at the
    /// data relay's HTTP URL, and OHTTP traffic is routed through the
    /// *distinct* ohttp-relay via `VAUCHI_OHTTP_RELAY_URL`.
    ///
    /// This mirrors production (`relay.vauchi.app` + a separate
    /// `ohttp.vauchi.app`) so the client's OHTTP key bootstrap + routing are
    /// exercised end-to-end. Unlike ordinary `add_user`, this deliberately
    /// injects **no** bundled-key override: the client must fetch the live
    /// gateway key through the ohttp-relay. Requires `with_ohttp_relay = true`.
    /// Regression guard for `2026-05-25-relay-ohttp-forward-hop-502`.
    pub fn add_user_split_ohttp(
        &mut self,
        name: impl Into<String>,
        device_count: usize,
    ) -> E2eResult<Arc<RwLock<User>>> {
        let name = name.into();
        let relay_url = self.primary_relay_http_url()?;
        let ohttp_url = self.ohttp_relay_url().ok_or_else(|| {
            E2eError::relay("add_user_split_ohttp requires OrchestratorConfig::with_ohttp_relay")
        })?;

        info!(
            "Adding split-OHTTP user '{}' with {} device(s) (relay + distinct ohttp-relay)",
            name, device_count
        );

        let mut extra_env = HashMap::new();
        extra_env.insert(CLI_OHTTP_RELAY_URL_ENV.to_string(), ohttp_url);
        if let Some(hex) = self.relay_anchor_hex.as_ref() {
            extra_env.insert(CLI_RELAY_ANCHOR_ENV.to_string(), hex.clone());
        }

        let user = UserBuilder::new(&name, relay_url)
            .with_devices(device_count)
            .with_extra_env(extra_env)
            .build()?;

        let user = self.insert_user(name, user)?;

        Ok(user)
    }

    /// Add a user whose primary device is an iOS Simulator controlled by Maestro.
    ///
    /// Does not inject CLI OHTTP overrides; the simulator app connects to the
    /// relay directly. Skips gracefully in tests when no simulator is booted.
    pub fn add_user_with_maestro_ios(
        &mut self,
        name: impl Into<String>,
        simulator_name: impl Into<String>,
    ) -> E2eResult<Arc<RwLock<User>>> {
        let name = name.into();
        let simulator_name = simulator_name.into();
        let relay_url = self.primary_relay_url()?;

        info!(
            "Adding Maestro iOS user '{}' on simulator '{}' (relay: {})",
            name, simulator_name, relay_url
        );

        let mut user = User::with_relay(&name, &relay_url);
        user.add_maestro_ios_device(&simulator_name, &relay_url)?;

        let user = self.insert_user(name, user)?;
        Ok(user)
    }

    /// Add a user whose primary device is an Android Emulator controlled by Maestro.
    ///
    /// Does not inject CLI OHTTP overrides; the emulator app connects to the
    /// relay directly. Skips gracefully in tests when no emulator is connected.
    pub fn add_user_with_maestro_android(
        &mut self,
        name: impl Into<String>,
        emulator_name: impl Into<String>,
    ) -> E2eResult<Arc<RwLock<User>>> {
        let name = name.into();
        let emulator_name = emulator_name.into();
        let relay_url = self.primary_relay_url()?;

        info!(
            "Adding Maestro Android user '{}' on emulator '{}' (relay: {})",
            name, emulator_name, relay_url
        );

        let mut user = User::with_relay(&name, &relay_url);
        user.add_maestro_android_device(&emulator_name, &relay_url)?;

        let user = self.insert_user(name, user)?;
        Ok(user)
    }

    /// Add a user whose primary device is the TUI controlled via PTY automation.
    #[cfg(feature = "tui")]
    pub fn add_user_with_tui(&mut self, name: impl Into<String>) -> E2eResult<Arc<RwLock<User>>> {
        self.add_user_with_tui_devices(name, 1)
    }

    /// Add a user with `count` TUI devices; the first is the primary.
    #[cfg(feature = "tui")]
    pub fn add_user_with_tui_devices(
        &mut self,
        name: impl Into<String>,
        count: usize,
    ) -> E2eResult<Arc<RwLock<User>>> {
        let name = name.into();
        let relay_url = self.primary_cli_relay_url()?;

        info!(
            "Adding TUI user '{}' with {} device(s) (relay: {})",
            name, count, relay_url
        );

        // Give the TUI the same OHTTP overrides the CLI devices get, so it can
        // encap to the locally-spawned relay's ephemeral gateway key instead
        // of the compiled-in production key (the TUI reads both env vars in
        // `main.rs::apply_ohttp_test_overrides`). Without these the TUI never
        // reaches the local relay — see the backlog record
        // 2026-09-10-tui-link-initiator-does-not-complete-handshake.
        let mut extra_env = HashMap::new();
        extra_env.insert(
            CLI_OHTTP_RELAY_URL_ENV.to_string(),
            self.cli_ohttp_route_url()?,
        );
        if let Some(hex) = self.relay_anchor_hex.as_ref() {
            extra_env.insert(CLI_RELAY_ANCHOR_ENV.to_string(), hex.clone());
        }

        let mut user = User::with_relay(&name, &relay_url);
        for _ in 0..count {
            user.add_tui_device(&relay_url, &extra_env)?;
        }

        let user = self.insert_user(name, user)?;
        Ok(user)
    }

    /// Add a split-OHTTP user whose devices each receive their own test-only
    /// environment values, while the outer relay route remains fixed.
    pub fn add_user_split_ohttp_with_device_envs(
        &mut self,
        name: impl Into<String>,
        device_extra_envs: Vec<HashMap<String, String>>,
    ) -> E2eResult<Arc<RwLock<User>>> {
        if device_extra_envs.is_empty() {
            return Err(E2eError::user(
                "split-OHTTP user requires at least one device",
            ));
        }

        let name = name.into();
        let relay_url = self.primary_relay_http_url()?;
        let ohttp_url = self.ohttp_relay_url().ok_or_else(|| {
            E2eError::relay(
                "add_user_split_ohttp_with_device_envs requires \
                 OrchestratorConfig::with_ohttp_relay",
            )
        })?;
        let mut user = User::with_relay(&name, &relay_url);
        for mut extra_env in device_extra_envs {
            extra_env.insert(CLI_OHTTP_RELAY_URL_ENV.to_string(), ohttp_url.clone());
            if let Some(hex) = self.relay_anchor_hex.as_ref() {
                extra_env.insert(CLI_RELAY_ANCHOR_ENV.to_string(), hex.clone());
            }
            user.add_cli_device_with_env(&relay_url, &extra_env)?;
        }

        let user = self.insert_user(name, user)?;
        Ok(user)
    }

    /// Add one CLI device to an existing user through the production-shaped
    /// split relay and OHTTP route.
    pub async fn add_cli_device_split_ohttp(&self, user_name: &str) -> E2eResult<usize> {
        let relay_url = self.primary_relay_http_url()?;
        let ohttp_url = self.ohttp_relay_url().ok_or_else(|| {
            E2eError::relay(
                "add_cli_device_split_ohttp requires OrchestratorConfig::with_ohttp_relay",
            )
        })?;
        let user = self
            .user(user_name)
            .ok_or_else(|| E2eError::user(format!("User '{user_name}' not found")))?;
        let mut extra_env = HashMap::new();
        extra_env.insert(CLI_OHTTP_RELAY_URL_ENV.to_string(), ohttp_url);
        if let Some(hex) = self.relay_anchor_hex.as_ref() {
            extra_env.insert(CLI_RELAY_ANCHOR_ENV.to_string(), hex.clone());
        }
        let mut user = user.write().await;
        let index = user.add_cli_device_with_env(&relay_url, &extra_env)?;
        self.clock_steps.join(&user.devices()[index..=index])?;
        Ok(index)
    }

    /// Get a user by name.
    pub fn user(&self, name: &str) -> Option<Arc<RwLock<User>>> {
        self.users.get(name).cloned()
    }

    /// Get all users.
    pub fn users(&self) -> impl Iterator<Item = Arc<RwLock<User>>> + '_ {
        self.users.values().cloned()
    }

    /// Get the number of users.
    pub fn user_count(&self) -> usize {
        self.users.len()
    }

    /// Create identities for all users.
    pub async fn create_all_identities(&self) -> E2eResult<()> {
        for user in self.users() {
            let user = user.read().await;
            user.create_identity().await?;
            sleep(self.config.operation_delay).await;
        }
        Ok(())
    }

    /// Link all devices for all users.
    pub async fn link_all_devices(&self) -> E2eResult<()> {
        for user in self.users() {
            let user = user.read().await;
            user.link_devices().await?;
            sleep(self.config.operation_delay).await;
        }
        Ok(())
    }

    /// Sync all users' devices.
    pub async fn sync_all(&self) -> E2eResult<()> {
        for user in self.users() {
            let user = user.read().await;
            user.sync_all().await?;
        }
        Ok(())
    }

    /// Stop a specific relay (for failover testing).
    pub async fn stop_relay(&mut self, index: usize) -> E2eResult<()> {
        if let Some(rm) = &mut self.relay_manager {
            rm.stop_relay(index).await?;
        }
        Ok(())
    }

    /// Move the primary relay's OHTTP gateway `windows` days on (#288).
    pub async fn advance_relay_ohttp_windows(&self, windows: u64) -> E2eResult<u64> {
        self.primary_relay()?.advance_ohttp_windows(windows).await
    }

    /// Relay `index`'s OHTTP clock, in Unix seconds.
    pub fn relay_ohttp_clock(&self, index: usize) -> E2eResult<u64> {
        self.relay_manager
            .as_ref()
            .and_then(|manager| manager.relay(index))
            .map(crate::relay_manager::RelayInstance::ohttp_clock)
            .ok_or_else(|| E2eError::scenario(format!("No relay {index}")))
    }

    /// Set the primary relay's OHTTP clock to `epoch` or, when its running
    /// clock is already past `epoch` on that day, leave it there; either
    /// keeps it on the day a test has moved its clients' clocks to
    /// ([`crate::relay_manager::RelayInstance::set_ohttp_clock`]).
    pub async fn set_relay_ohttp_clock(&self, epoch: u64) -> E2eResult<()> {
        self.primary_relay()?.set_ohttp_clock(epoch).await
    }

    /// Moves every running relay's clock and every device's test clock a
    /// cohort minute on ([`ClockSteps::advance_a_minute`]); returns the
    /// epoch they were set to.
    pub async fn advance_clocks_a_minute(&self) -> E2eResult<u64> {
        self.clock_steps
            .advance_a_minute(self.relay_manager.as_ref(), self.users.values())
            .await
    }

    /// Sets every running relay's clock and every device's test clock to
    /// `epoch` ([`ClockSteps::set_to`]); the next
    /// [`advance_clocks_a_minute`](Self::advance_clocks_a_minute) moves on
    /// from there.
    pub async fn set_clocks(&self, epoch: u64) -> E2eResult<()> {
        self.clock_steps
            .set_to(epoch, self.relay_manager.as_ref(), self.users.values())
            .await
    }

    /// [`sync_all`](Self::sync_all) on the next cohort minute.
    pub async fn sync_all_next_minute(&self) -> E2eResult<()> {
        self.advance_clocks_a_minute().await?;
        self.sync_all().await
    }

    fn primary_relay(&self) -> E2eResult<&crate::relay_manager::RelayInstance> {
        self.relay_manager
            .as_ref()
            .and_then(|manager| manager.relay(0))
            .ok_or_else(|| E2eError::scenario("No relay available"))
    }

    /// Restart a specific relay (for failover testing), without moving its
    /// clock back ([`ClockSteps::restart_relay`]).
    pub async fn restart_relay(&mut self, index: usize) -> E2eResult<()> {
        if let Some(rm) = &mut self.relay_manager {
            self.clock_steps.restart_relay(rm, index).await?;
        }
        Ok(())
    }

    /// Wait for a specified duration (for timing-sensitive tests).
    pub async fn wait(&self, duration: Duration) {
        debug!("Waiting for {:?}", duration);
        sleep(duration).await;
    }

    /// Perform a full exchange between two users.
    pub async fn exchange(&self, user_a_name: &str, user_b_name: &str) -> E2eResult<()> {
        let (user_a, user_b) = self.exchange_qr(user_a_name, user_b_name).await?;

        // The exchange completion messages establish the first ratchet
        // direction. Run a complete receive/send round for both peers so
        // callers can immediately publish cards or visibility changes.
        // Core gives a device one sync a minute, and completing the
        // exchange used this minute's, so each round runs on a minute of
        // its own.
        for _ in 0..2 {
            self.advance_clocks_a_minute().await?;
            user_a.read().await.sync_all().await?;
            user_b.read().await.sync_all().await?;
        }

        Ok(())
    }

    /// The QR ceremony of [`exchange`](Self::exchange) without its sync
    /// rounds, for a test that runs its own.
    pub async fn exchange_qr(
        &self,
        user_a_name: &str,
        user_b_name: &str,
    ) -> E2eResult<(Arc<RwLock<User>>, Arc<RwLock<User>>)> {
        let user_a = self
            .user(user_a_name)
            .ok_or_else(|| E2eError::user(format!("User '{}' not found", user_a_name)))?;
        let user_b = self
            .user(user_b_name)
            .ok_or_else(|| E2eError::user(format!("User '{}' not found", user_b_name)))?;

        user_a
            .read()
            .await
            .exchange_qr_with(&*user_b.read().await)
            .await?;
        Ok((user_a, user_b))
    }

    /// Asymmetric Link-mode exchange: one initiator shares a URL and stays on
    /// its share screen, one responder pastes it and accepts. A single Link
    /// ceremony gives *both* parties the contact — unlike the symmetric QR
    /// [`exchange`](Self::exchange), which runs two ceremonies and would make
    /// each party abandon its own share session to respond. Used for the
    /// camera-less TUI, which has no QR path.
    pub async fn exchange_link(&self, initiator_name: &str, responder_name: &str) -> E2eResult<()> {
        let initiator = self
            .user(initiator_name)
            .ok_or_else(|| E2eError::user(format!("User '{}' not found", initiator_name)))?;
        let responder = self
            .user(responder_name)
            .ok_or_else(|| E2eError::user(format!("User '{}' not found", responder_name)))?;
        let tui_exchange = {
            let initiator = initiator.read().await;
            let responder = responder.read().await;
            let initiator_device = initiator
                .primary_device()
                .ok_or_else(|| E2eError::device("No primary device"))?;
            let responder_device = responder
                .primary_device()
                .ok_or_else(|| E2eError::device("No primary device"))?;
            initiator_device.read().await.device_type() == DeviceType::Tui
                || responder_device.read().await.device_type() == DeviceType::Tui
        };

        info!("Link exchange: {} -> {}", initiator_name, responder_name);

        // Initiator shares its link and stays on the share screen; its live
        // session begins polling the relay for the responder's deposit.
        let link = {
            let user = initiator.read().await;
            user.share_exchange_link().await?
        };

        // Drive both sides concurrently: the responder pastes and accepts
        // while the initiator waits on its share screen. Both waits drain
        // their PTY on an async tick, so neither terminal stalls on an unread
        // buffer — the flaw that made a sequential drive hang, since the
        // initiator must keep polling to deposit its card for the responder.
        let responder_complete = async {
            let user = responder.read().await;
            user.accept_exchange_link(&link).await
        };
        let initiator_complete = async {
            let user = initiator.read().await;
            user.await_exchange_complete().await
        };
        tokio::try_join!(responder_complete, initiator_complete)?;

        // Establish the first ratchet direction both ways so callers can
        // immediately publish cards or visibility changes. Core gives a
        // device one sync a minute, so each round needs its own cohort minute.
        // TUI journeys validate contact creation and have no injected clock;
        // CLI and Core devices also prove the publication rounds.
        if !tui_exchange {
            for _ in 0..2 {
                self.advance_clocks_a_minute().await?;
                {
                    let user = initiator.read().await;
                    user.sync_all().await?;
                }
                {
                    let user = responder.read().await;
                    user.sync_all().await?;
                }
            }
        }

        Ok(())
    }

    /// Perform exchanges between all users (creates a fully connected graph).
    pub async fn exchange_all(&self) -> E2eResult<()> {
        let names: Vec<String> = self.users.keys().cloned().collect();

        for i in 0..names.len() {
            for j in (i + 1)..names.len() {
                self.exchange(&names[i], &names[j]).await?;
                sleep(self.config.operation_delay).await;
            }
        }

        Ok(())
    }

    /// Verify that a user has a specific number of contacts on the primary device.
    ///
    /// Only checks the primary device because inter-device contact sync is not
    /// yet implemented (#38). Secondary devices don't receive contacts from
    /// exchanges performed on the primary.
    pub async fn verify_contact_count(&self, user_name: &str, expected: usize) -> E2eResult<()> {
        let user = self
            .user(user_name)
            .ok_or_else(|| E2eError::user(format!("User '{}' not found", user_name)))?;

        let user = user.read().await;
        let contacts = user.list_contacts().await?;

        if contacts.len() != expected {
            let contact_names = contacts
                .iter()
                .map(|contact| contact.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(E2eError::assertion(format!(
                "User '{}' primary device has {} contacts [{}], expected {}",
                user_name,
                contacts.len(),
                contact_names,
                expected
            )));
        }

        debug!(
            "User '{}' verified: {} contacts on primary device",
            user_name, expected
        );

        Ok(())
    }
}

impl Default for Orchestrator {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Orchestrator {
    fn drop(&mut self) {
        // Note: Async cleanup happens in the relay_manager's Drop
    }
}

// INLINE_TEST_REQUIRED: unit tests for Orchestrator config/construction
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_orchestrator_config_default() {
        let config = OrchestratorConfig::default();
        assert_eq!(config.relay_count, 1);
        assert!(
            config.with_ohttp_relay,
            "ordinary E2E scenarios must exercise the outer OHTTP hop by default"
        );
    }

    // @internal
    #[test]
    fn multi_relay_transport_isolation_is_an_explicit_direct_mode() {
        let config = OrchestratorConfig::multi_relay_transport_isolation(2);
        assert_eq!(config.relay_count, 2);
        assert!(!config.with_ohttp_relay);
    }

    #[test]
    fn test_orchestrator_new() {
        let orch = Orchestrator::new();
        assert!(!orch.is_running());
        assert_eq!(orch.user_count(), 0);
    }
}
