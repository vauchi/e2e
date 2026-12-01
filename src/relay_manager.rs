// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Relay server management for E2E tests.
//!
//! Spawns and manages isolated relay server instances for testing.

use std::collections::HashMap;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::process::{Child, Command};
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::error::{E2eError, E2eResult};
use crate::ohttp_anchor::{TestAnchor, unix_now};
use crate::subprocess_log::OutputCapture;

/// Reserve an available port pair (relay + metrics) by binding to port 0.
///
/// Both ports are independently allocated from the OS ephemeral range,
/// avoiding the fragile `relay + 1000` offset that fails under port pressure
/// from parallel test binaries.
///
/// There is a small TOCTOU window between releasing the listeners and
/// the relay binary binding — mitigated by the retry loop in `spawn_one`.
pub fn find_available_port() -> E2eResult<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| E2eError::relay(format!("Failed to bind ephemeral port: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| E2eError::relay(format!("Failed to get local addr: {e}")))?
        .port();
    drop(listener);
    Ok(port)
}

/// Reserve two independently-allocated ephemeral ports (relay + metrics).
pub fn find_available_port_pair() -> E2eResult<(u16, u16)> {
    let relay_port = find_available_port()?;
    let metrics_port = find_available_port()?;
    Ok((relay_port, metrics_port))
}

struct OhttpKeyWorkspace {
    directory: tempfile::TempDir,
}

impl OhttpKeyWorkspace {
    fn new() -> E2eResult<Self> {
        let directory = tempfile::Builder::new()
            .prefix("vauchi-e2e-relay-")
            .tempdir()
            .map_err(|e| E2eError::relay(format!("Failed to create OHTTP key workspace: {e}")))?;
        Ok(Self { directory })
    }

    fn key_path(&self, port: u16) -> PathBuf {
        self.directory.path().join(format!("{port}-ohttp.key"))
    }

    fn anchor_dir(&self, port: u16) -> PathBuf {
        self.directory.path().join(format!("{port}-anchor"))
    }
}

/// Timeout for relay startup.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// A running relay server instance.
pub struct RelayInstance {
    /// The relay's WebSocket URL.
    pub url: String,
    /// The relay's HTTP API URL (v2 endpoints, OHTTP, health).
    pub http_url: String,
    /// The relay's port.
    pub port: u16,
    /// The metrics endpoint port.
    pub metrics_port: u16,
    /// Path to the persistent OHTTP key file, if one was configured.
    /// Keeping the same file across restarts lets the CLI's injected
    /// bundled key remain valid after `restart_relay`.
    ohttp_key_file_path: Option<PathBuf>,
    /// The windowed gateway's test anchor (#288); `None` in interval mode.
    pub(crate) ohttp_anchor: Option<TestAnchor>,
    /// Where e2e has set the relay's OHTTP test clock, in Unix seconds.
    pub(crate) ohttp_clock: AtomicU64,
    /// The child process handle.
    process: Option<Child>,
    /// Captured stdout and stderr lines from the relay process.
    output_capture: OutputCapture,
}

impl RelayInstance {
    /// Returns the WebSocket URL for this relay.
    pub fn ws_url(&self) -> &str {
        &self.url
    }

    /// Returns the HTTP health check URL.
    pub fn health_url(&self) -> String {
        format!("http://127.0.0.1:{}/health", self.port)
    }

    /// Returns the metrics URL.
    pub fn metrics_url(&self) -> String {
        format!("http://127.0.0.1:{}/metrics", self.metrics_port)
    }

    /// Returns the HTTP base URL (for v2 API / OHTTP gateway).
    ///
    /// The v2 HTTP API runs on the metrics port (`RELAY_METRICS_ADDR`),
    /// not the main WebSocket port.
    pub fn http_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.metrics_port)
    }

    /// Check if the relay is running.
    pub fn is_running(&self) -> bool {
        self.process.is_some()
    }

    /// Returns a snapshot of all relay stdout and stderr lines captured so far.
    pub fn captured_output(&self) -> Vec<String> {
        self.output_capture.snapshot()
    }
}

impl Drop for RelayInstance {
    fn drop(&mut self) {
        if let Some(mut process) = self.process.take() {
            // Kill and wait for exit so the port is fully released.
            // start_kill() alone returns immediately — the process may
            // still hold the port when the next test tries to bind it.
            let _ = process.start_kill();
            // Block briefly for the process to exit. In async context
            // kill_on_drop(true) handles cleanup, but in sync Drop we
            // need a wait to avoid port leaks between tests.
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                if let Ok(rt) = rt {
                    let _ = rt.block_on(async {
                        tokio::time::timeout(std::time::Duration::from_secs(5), process.wait())
                            .await
                    });
                }
            })
            .join()
            .ok();
        }
    }
}

/// Configuration for spawning relay instances.
#[derive(Debug, Clone)]
pub struct RelayConfig {
    /// Base port for relay servers (0 = auto-allocate).
    /// When set to 0, ports are dynamically allocated to avoid conflicts
    /// when tests run in parallel.
    pub base_port: u16,
    /// Path to the relay binary (auto-detected if None).
    pub binary_path: Option<PathBuf>,
    /// Storage backend ("memory" or "sqlite").
    pub storage_backend: String,
    /// Blob TTL in seconds (default: 3600).
    pub blob_ttl_secs: u64,
    /// Idle timeout in seconds (default: 60).
    pub idle_timeout: u64,
    /// Rate limit per minute.  Set high for e2e tests (5000) because
    /// multi-device sync tests compress many user-operations into seconds.
    /// Production relay uses a lower value.
    pub rate_limit: u32,
    /// Enable the HTTP API v2 (required for OHTTP).
    pub http_api_enabled: bool,
    /// Enable the OHTTP gateway (requires `http_api_enabled`).
    pub ohttp_enabled: bool,
    /// OHTTP key rotation interval in hours (default: 24).
    pub ohttp_key_rotation_hours: u64,
    /// Override rotation interval in seconds (for key rotation tests).
    pub ohttp_key_rotation_secs: Option<u64>,
    /// Version policy: minimum required client compat version (0 = no enforcement).
    pub version_min: Option<u16>,
    /// Version policy: version at which the relay warns clients to upgrade.
    pub version_warn: Option<u16>,
    /// Version policy: grace period days after min_version is raised.
    pub version_grace_days: Option<u16>,
    /// Version policy: override `min_version_changed_at` to a specific
    /// unix timestamp (seconds). Sets `RELAY_VERSION_CHANGED_AT_SECS`
    /// in the spawned relay's env. Test-only — production deployments
    /// must NOT set this. Used to age the timestamp past the grace
    /// window so rejection-path tests can fire deterministically. See
    /// `2026-04-27-version-enforcement-tests-fail`.
    pub version_changed_at_secs: Option<u64>,
    /// Path to a persistent OHTTP key file. When `None` and OHTTP is
    /// enabled, the manager generates a per-instance temp file so the
    /// key survives `restart_relay` and the CLI's injected bundled key
    /// stays valid.
    pub ohttp_key_file_path: Option<PathBuf>,
    /// Optional relay-specific tracing filter for observer scenarios.
    /// When unset, the manager inherits `RUST_LOG` from its parent.
    pub log_filter: Option<String>,
    /// `RELAY_COHORT_STORE`: mailbox cohorts (ADR-081). On by default, in
    /// memory, because Core syncs through them (vauchi/private#1375);
    /// `None` starts a relay without them.
    pub cohort_store: Option<String>,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            // Use 0 to indicate dynamic port allocation
            base_port: 0,
            binary_path: None,
            storage_backend: "memory".to_string(),
            blob_ttl_secs: 3600,
            idle_timeout: 60,
            rate_limit: 100_000,
            http_api_enabled: true,
            ohttp_enabled: true,
            ohttp_key_rotation_hours: 24,
            ohttp_key_rotation_secs: None,
            version_min: None,
            version_warn: None,
            version_grace_days: None,
            version_changed_at_secs: None,
            ohttp_key_file_path: None,
            log_filter: None,
            cohort_store: Some("memory".to_string()),
        }
    }
}

/// Manages multiple relay server instances.
pub struct RelayManager {
    config: RelayConfig,
    relays: Vec<RelayInstance>,
    binary_path: PathBuf,
    ohttp_key_workspace: OhttpKeyWorkspace,
}

impl RelayManager {
    /// Create a new relay manager with default configuration.
    pub async fn new() -> E2eResult<Self> {
        Self::with_config(RelayConfig::default()).await
    }

    /// Create a new relay manager with custom configuration.
    pub async fn with_config(config: RelayConfig) -> E2eResult<Self> {
        let binary_path = if let Some(ref path) = config.binary_path {
            path.clone()
        } else {
            Self::find_relay_binary()?
        };

        info!("Using relay binary at: {}", binary_path.display());
        let ohttp_key_workspace = OhttpKeyWorkspace::new()?;

        Ok(Self {
            config,
            relays: Vec::new(),
            binary_path,
            ohttp_key_workspace,
        })
    }

    /// Find the relay binary in the workspace.
    fn find_relay_binary() -> E2eResult<PathBuf> {
        // Try E2E_BIN_DIR first (SHA-cached binaries from build-binaries.sh)
        if let Ok(dir) = std::env::var("E2E_BIN_DIR") {
            let path = PathBuf::from(&dir).join("vauchi-relay");
            if path.exists() {
                return Ok(path);
            }
        }

        let release_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/release/vauchi-relay");
        if release_path.exists() {
            return Ok(release_path);
        }

        // Try debug binary
        let debug_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/debug/vauchi-relay");
        if debug_path.exists() {
            return Ok(debug_path);
        }

        // relay/ has its own Cargo workspace, so its binary lands in
        // relay/target/ instead of the workspace-root target/.
        let relay_own_release =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../relay/target/release/vauchi-relay");
        if relay_own_release.exists() {
            return Ok(relay_own_release);
        }
        let relay_own_debug =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../relay/target/debug/vauchi-relay");
        if relay_own_debug.exists() {
            return Ok(relay_own_debug);
        }

        Err(E2eError::relay(
            "Relay binary not found. Please run `just build-relay` first.",
        ))
    }

    /// Spawn a specified number of relay instances.
    pub async fn spawn(&mut self, count: usize) -> E2eResult<()> {
        for i in 0..count {
            self.spawn_one(i).await?;
        }
        Ok(())
    }

    /// Spawn a single relay instance at the given index.
    ///
    /// Retries with a new port if the relay crashes on startup (SIGABRT from
    /// port TOCTOU races when nextest runs parallel test binaries).
    async fn spawn_one(&mut self, index: usize) -> E2eResult<()> {
        let max_retries = 3;
        for attempt in 0..max_retries {
            match self.try_spawn_one(index).await {
                Ok(()) => return Ok(()),
                Err(e) if attempt + 1 < max_retries => {
                    info!(
                        "Relay {} spawn failed (attempt {}), retrying: {}",
                        index,
                        attempt + 1,
                        e
                    );
                }
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }

    /// Attempt to spawn a single relay instance.
    async fn try_spawn_one(&mut self, index: usize) -> E2eResult<()> {
        // Allocate ports dynamically if base_port is 0
        let (port, metrics_port) = if self.config.base_port == 0 {
            find_available_port_pair()?
        } else {
            (
                self.config.base_port + index as u16,
                self.config.base_port + index as u16 + 1000,
            )
        };

        info!("Spawning relay {} on port {}", index, port);

        let mut env_vars: HashMap<String, String> = HashMap::new();
        let mut ohttp_key_file_path: Option<PathBuf> = None;
        let mut ohttp_anchor: Option<TestAnchor> = None;
        env_vars.insert(
            "RELAY_LISTEN_ADDR".to_string(),
            format!("127.0.0.1:{}", port),
        );
        env_vars.insert(
            "RELAY_METRICS_ADDR".to_string(),
            format!("127.0.0.1:{}", metrics_port),
        );
        env_vars.insert(
            "RELAY_STORAGE_BACKEND".to_string(),
            self.config.storage_backend.clone(),
        );
        env_vars.insert(
            "RELAY_BLOB_TTL_SECS".to_string(),
            self.config.blob_ttl_secs.to_string(),
        );
        env_vars.insert(
            "RELAY_IDLE_TIMEOUT".to_string(),
            self.config.idle_timeout.to_string(),
        );
        env_vars.insert(
            "RELAY_RATE_LIMIT".to_string(),
            self.config.rate_limit.to_string(),
        );
        // Use the same rate limit for the OHTTP exchange path.
        env_vars.insert(
            "RELAY_OHTTP_EXCHANGE_RATE_LIMIT".to_string(),
            self.config.rate_limit.to_string(),
        );
        // Disable Noise encryption requirement for E2E tests.
        // The CLI doesn't support Noise NK — it uses plaintext v1 connections.
        env_vars.insert(
            "RELAY_REQUIRE_NOISE_ENCRYPTION".to_string(),
            "false".to_string(),
        );
        // Enable HTTP API v2 and OHTTP gateway when configured (defaults to true).
        if self.config.http_api_enabled {
            env_vars.insert("RELAY_HTTP_API_ENABLED".to_string(), "true".to_string());
        }
        if let Some(store) = &self.config.cohort_store {
            env_vars.insert("RELAY_COHORT_STORE".to_string(), store.clone());
        }
        if self.config.ohttp_enabled {
            env_vars.insert("RELAY_OHTTP_ENABLED".to_string(), "true".to_string());
            env_vars.insert(
                "RELAY_OHTTP_KEY_ROTATION_HOURS".to_string(),
                self.config.ohttp_key_rotation_hours.to_string(),
            );
            if let Some(secs) = self.config.ohttp_key_rotation_secs {
                env_vars.insert(
                    "RELAY_OHTTP_KEY_ROTATION_SECS".to_string(),
                    secs.to_string(),
                );
            }
            // Persist the OHTTP key across relay restarts. Without this,
            // `restart_relay` generates a fresh ephemeral keypair and the
            // CLI's injected bundled key (set by the orchestrator) no
            // longer matches, causing HTTP 400 on the next sync.
            let key_file = self
                .config
                .ohttp_key_file_path
                .clone()
                .unwrap_or_else(|| self.ohttp_key_workspace.key_path(port));
            env_vars.insert(
                "RELAY_OHTTP_KEY_FILE_PATH".to_string(),
                key_file.to_string_lossy().to_string(),
            );
            ohttp_key_file_path = Some(key_file);
            if self.config.ohttp_key_rotation_secs.is_none() {
                let anchor = TestAnchor::provision(
                    &self.binary_path,
                    &self.ohttp_key_workspace.anchor_dir(port),
                )
                .await?;
                anchor.insert_env(&mut env_vars);
                ohttp_anchor = Some(anchor);
            }
        }
        // Forward the parent's RUST_LOG so test runs can opt into more
        // verbose subprocess logging (e.g. `RUST_LOG=info` to see why
        // the relay rejects a request). Default to `warn` for quiet
        // happy-path runs.
        let relay_log =
            self.config.log_filter.clone().unwrap_or_else(|| {
                std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".to_string())
            });
        env_vars.insert("RUST_LOG".to_string(), relay_log);
        // Strip ANSI colour codes — the subprocess's tty detection
        // treats the inherited stdout/stderr as a colour-capable
        // terminal, but the bytes are then re-emitted by the test's
        // own subscriber, which double-renders escape sequences as
        // literal text. NO_COLOR is the de-facto standard.
        env_vars.insert("NO_COLOR".to_string(), "1".to_string());
        self.add_version_policy_env_vars(&mut env_vars);

        let mut cmd = Command::new(&self.binary_path);
        // Pipe both stdout and stderr — vauchi-relay's tracing
        // subscriber writes to stdout by default (RUST_LOG INFO and
        // above), while panics and unconfigured eprintln! land on
        // stderr. Draining both surfaces the relay's actual diagnosis
        // when a request fails.
        cmd.envs(env_vars)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| E2eError::relay(format!("Failed to spawn relay {}: {}", index, e)))?;

        let output_capture = OutputCapture::default();
        spawn_relay_drains(&mut child, index, output_capture.clone());

        // Verify the relay is actually listening and serving requests
        let url = format!("ws://127.0.0.1:{}", port);
        let http_url = format!("http://127.0.0.1:{}", metrics_port);
        self.wait_for_health(port, metrics_port, index, &mut child)
            .await?;

        let instance = RelayInstance {
            url,
            http_url,
            port,
            metrics_port,
            ohttp_key_file_path,
            ohttp_anchor,
            ohttp_clock: AtomicU64::new(unix_now()),
            process: Some(child),
            output_capture,
        };

        self.relays.push(instance);
        info!("Relay {} started successfully on port {}", index, port);

        Ok(())
    }

    /// Wait for a relay to become healthy.
    ///
    /// Polls both the main port (`/health`) and the HTTP API / metrics port.
    /// Both must respond before the relay is considered ready.  Previously only
    /// the main port was checked, so a relay whose metrics port failed to bind
    /// (port conflict) passed the health check while the CLI — which connects
    /// to the metrics port — got "Connection refused".
    async fn wait_for_health(
        &self,
        port: u16,
        metrics_port: u16,
        index: usize,
        child: &mut Child,
    ) -> E2eResult<()> {
        let health_url = format!("http://127.0.0.1:{}/health", port);
        let metrics_url = format!("http://127.0.0.1:{}/health", metrics_port);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(|e| E2eError::relay(format!("Failed to create HTTP client: {}", e)))?;

        let check_health = async {
            for attempt in 0..60 {
                // Check process liveness first — fail fast if relay crashed
                if let Some(exit_status) = child.try_wait().map_err(|e| {
                    E2eError::relay(format!("Failed to check relay {} status: {}", index, e))
                })? {
                    return Err(E2eError::relay(format!(
                        "Relay {} exited during startup with status: {}",
                        index, exit_status
                    )));
                }

                let main_ok = match client.get(&health_url).send().await {
                    Ok(resp) if resp.status().is_success() => true,
                    Ok(resp) => {
                        debug!(
                            "Relay {} returned {} (attempt {})",
                            index,
                            resp.status(),
                            attempt + 1
                        );
                        false
                    }
                    Err(_) => false,
                };

                // Check metrics / HTTP API port (where the CLI connects)
                let metrics_ok = main_ok
                    && matches!(
                        client.get(&metrics_url).send().await,
                        Ok(resp) if resp.status().is_success()
                    );

                if main_ok && metrics_ok {
                    debug!("Relay {} healthy (attempt {})", index, attempt + 1);
                    return Ok(());
                }

                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(E2eError::timeout(format!(
                "Relay {} failed to start within timeout (health: {}, metrics: {})",
                index, health_url, metrics_url
            )))
        };

        timeout(STARTUP_TIMEOUT, check_health)
            .await
            .map_err(|_| E2eError::timeout(format!("Relay {} startup timed out", index)))?
    }

    /// Get the WebSocket URL for a relay by index.
    pub fn relay_url(&self, index: usize) -> Option<&str> {
        self.relays.get(index).map(|r| r.url.as_str())
    }

    /// Get the HTTP API URL for a relay by index.
    ///
    /// The v2 endpoints (OHTTP, exchange, sync) are served on the
    /// HTTP/metrics port, not the WebSocket port.
    pub fn relay_http_url(&self, index: usize) -> Option<&str> {
        self.relays.get(index).map(|r| r.http_url.as_str())
    }

    /// Get a relay instance by index.
    pub fn relay(&self, index: usize) -> Option<&RelayInstance> {
        self.relays.get(index)
    }

    /// Get all relay URLs.
    pub fn all_urls(&self) -> Vec<&str> {
        self.relays.iter().map(|r| r.url.as_str()).collect()
    }

    /// Get the number of running relays.
    pub fn count(&self) -> usize {
        self.relays.len()
    }

    /// Add version policy env vars if configured.
    fn add_version_policy_env_vars(&self, env_vars: &mut HashMap<String, String>) {
        if let Some(min) = self.config.version_min {
            env_vars.insert("RELAY_VERSION_MIN".to_string(), min.to_string());
        }
        if let Some(warn) = self.config.version_warn {
            env_vars.insert("RELAY_VERSION_WARN".to_string(), warn.to_string());
        }
        if let Some(grace) = self.config.version_grace_days {
            env_vars.insert("RELAY_VERSION_GRACE_DAYS".to_string(), grace.to_string());
        }
        if let Some(t) = self.config.version_changed_at_secs {
            env_vars.insert("RELAY_VERSION_CHANGED_AT_SECS".to_string(), t.to_string());
        }
    }

    /// Stop a specific relay.
    pub async fn stop_relay(&mut self, index: usize) -> E2eResult<()> {
        if let Some(relay) = self.relays.get_mut(index) {
            if let Some(mut process) = relay.process.take() {
                info!("Stopping relay {}", index);
                process.kill().await.map_err(|e| {
                    E2eError::relay(format!("Failed to stop relay {}: {}", index, e))
                })?;
            }
            Ok(())
        } else {
            Err(E2eError::relay(format!("Relay {} not found", index)))
        }
    }

    /// Restart a specific relay.
    pub async fn restart_relay(&mut self, index: usize) -> E2eResult<()> {
        // Get the port and existing OHTTP key file from the current relay
        // instance. Reusing the same key file keeps the CLI's injected
        // bundled key valid after the restart.
        let (port, metrics_port, existing_key_file, existing_anchor, output_capture) =
            if let Some(relay) = self.relays.get(index) {
                (
                    relay.port,
                    relay.metrics_port,
                    relay.ohttp_key_file_path.clone(),
                    relay.ohttp_anchor.clone(),
                    relay.output_capture.clone(),
                )
            } else {
                return Err(E2eError::relay(format!("Relay {} not found", index)));
            };

        if let Some(relay) = self.relays.get_mut(index)
            && let Some(mut process) = relay.process.take()
        {
            info!("Stopping relay {} for restart", index);
            let _ = process.kill().await;
        }

        // Small delay before restart
        tokio::time::sleep(Duration::from_millis(500)).await;

        let mut env_vars: HashMap<String, String> = HashMap::new();
        let mut ohttp_key_file_path: Option<PathBuf> = None;
        let mut ohttp_anchor: Option<TestAnchor> = None;
        env_vars.insert(
            "RELAY_LISTEN_ADDR".to_string(),
            format!("127.0.0.1:{}", port),
        );
        env_vars.insert(
            "RELAY_METRICS_ADDR".to_string(),
            format!("127.0.0.1:{}", metrics_port),
        );
        env_vars.insert(
            "RELAY_STORAGE_BACKEND".to_string(),
            self.config.storage_backend.clone(),
        );
        env_vars.insert(
            "RELAY_BLOB_TTL_SECS".to_string(),
            self.config.blob_ttl_secs.to_string(),
        );
        env_vars.insert(
            "RELAY_IDLE_TIMEOUT".to_string(),
            self.config.idle_timeout.to_string(),
        );
        env_vars.insert(
            "RELAY_RATE_LIMIT".to_string(),
            self.config.rate_limit.to_string(),
        );
        env_vars.insert(
            "RELAY_OHTTP_EXCHANGE_RATE_LIMIT".to_string(),
            self.config.rate_limit.to_string(),
        );
        env_vars.insert(
            "RELAY_REQUIRE_NOISE_ENCRYPTION".to_string(),
            "false".to_string(),
        );
        if self.config.http_api_enabled {
            env_vars.insert("RELAY_HTTP_API_ENABLED".to_string(), "true".to_string());
        }
        if let Some(store) = &self.config.cohort_store {
            env_vars.insert("RELAY_COHORT_STORE".to_string(), store.clone());
        }
        if self.config.ohttp_enabled {
            env_vars.insert("RELAY_OHTTP_ENABLED".to_string(), "true".to_string());
            env_vars.insert(
                "RELAY_OHTTP_KEY_ROTATION_HOURS".to_string(),
                self.config.ohttp_key_rotation_hours.to_string(),
            );
            if let Some(secs) = self.config.ohttp_key_rotation_secs {
                env_vars.insert(
                    "RELAY_OHTTP_KEY_ROTATION_SECS".to_string(),
                    secs.to_string(),
                );
            }
            // Reuse the same OHTTP key file so the CLI's injected bundled
            // key remains valid after the restart. Fall back to the
            // configured/default path only if the original instance had
            // none (should not happen).
            let key_file = existing_key_file
                .clone()
                .or_else(|| self.config.ohttp_key_file_path.clone())
                .unwrap_or_else(|| self.ohttp_key_workspace.key_path(port));
            env_vars.insert(
                "RELAY_OHTTP_KEY_FILE_PATH".to_string(),
                key_file.to_string_lossy().to_string(),
            );
            ohttp_key_file_path = Some(key_file);
            // The same anchor and intermediate: a restart must not change
            // the key clients already trust.
            if let Some(anchor) = existing_anchor {
                anchor.insert_env(&mut env_vars);
                ohttp_anchor = Some(anchor);
            }
        }
        // Forward the parent's RUST_LOG so test runs can opt into more
        // verbose subprocess logging (e.g. `RUST_LOG=info` to see why
        // the relay rejects a request). Default to `warn` for quiet
        // happy-path runs.
        let relay_log =
            self.config.log_filter.clone().unwrap_or_else(|| {
                std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".to_string())
            });
        env_vars.insert("RUST_LOG".to_string(), relay_log);
        // Strip ANSI colour codes — the subprocess's tty detection
        // treats the inherited stdout/stderr as a colour-capable
        // terminal, but the bytes are then re-emitted by the test's
        // own subscriber, which double-renders escape sequences as
        // literal text. NO_COLOR is the de-facto standard.
        env_vars.insert("NO_COLOR".to_string(), "1".to_string());
        self.add_version_policy_env_vars(&mut env_vars);

        let mut cmd = Command::new(&self.binary_path);
        // See spawn-site comment above on why both pipes are drained.
        cmd.envs(env_vars)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| E2eError::relay(format!("Failed to restart relay {}: {}", index, e)))?;

        spawn_relay_drains(&mut child, index, output_capture);

        self.wait_for_health(port, metrics_port, index, &mut child)
            .await?;

        // Update the instance
        if let Some(relay) = self.relays.get_mut(index) {
            relay.process = Some(child);
            relay.ohttp_key_file_path = ohttp_key_file_path;
            relay.ohttp_anchor = ohttp_anchor;
            // A restarted relay's test clock starts again from the system clock.
            relay.ohttp_clock.store(unix_now(), Ordering::SeqCst);
            info!("Relay {} restarted successfully", index);
        }

        Ok(())
    }

    /// Stop all relays.
    pub async fn stop_all(&mut self) {
        info!("Stopping all {} relays", self.relays.len());
        for relay in &mut self.relays {
            if let Some(mut process) = relay.process.take() {
                let _ = process.kill().await;
            }
        }
    }
}

impl Drop for RelayManager {
    fn drop(&mut self) {
        // Kill all relay processes and wait for exit so ports are released
        // before the next test starts. Without waiting, TCP TIME_WAIT can
        // cause port conflicts in subsequent tests.
        let mut children: Vec<_> = self
            .relays
            .iter_mut()
            .filter_map(|r| r.process.take())
            .collect();
        for child in &mut children {
            let _ = child.start_kill();
        }
        if !children.is_empty() {
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                if let Ok(rt) = rt {
                    rt.block_on(async {
                        for child in &mut children {
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(5),
                                child.wait(),
                            )
                            .await;
                        }
                    });
                }
            })
            .join()
            .ok();
        }
    }
}

/// Spawn OS-thread drainers for `child`'s stdout and stderr pipes,
/// emitting each line as a `tracing::warn!(target = "relay", ...)`.
///
/// vauchi-relay's tracing-subscriber writes log records to **stdout**
/// (the default `fmt::Subscriber` writer); panics and unconfigured
/// `eprintln!` lines hit stderr. The orchestrator pipes both so the
/// next time a test fails because the relay rejected a request, the
/// relay's own log line explaining the rejection surfaces.
fn spawn_relay_drains(child: &mut Child, index: usize, output_capture: OutputCapture) {
    if let Some(stdout) = child.stdout.take() {
        let fd = stdout
            .into_owned_fd()
            .expect("ChildStdout → OwnedFd (Unix only)");
        let capture = output_capture.clone();
        crate::subprocess_log::drain_pipe(fd, format!("relay-{index}-stdout"), move |line| {
            capture.record(line);
            warn!(target: "relay", relay = index, "{}", line);
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let fd = stderr
            .into_owned_fd()
            .expect("ChildStderr → OwnedFd (Unix only)");
        crate::subprocess_log::drain_pipe(fd, format!("relay-{index}-stderr"), move |line| {
            output_capture.record(line);
            warn!(target: "relay", relay = index, "{}", line);
        });
    }
}

// INLINE_TEST_REQUIRED: tests exercise private function find_available_port
#[cfg(test)]
mod tests {
    use super::*;

    /// Bind a test listener with SO_REUSEADDR so the port can be reclaimed
    /// immediately after `find_available_port` releases it. Without this,
    /// macOS keeps the socket in TIME_WAIT and the rebind assertion flakes.
    /// A short retry loop tolerates transient port pressure from parallel
    /// tests that allocate from the same ephemeral range.
    fn bind_test_listener(port: u16) -> std::io::Result<TcpListener> {
        let addr: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let mut last_err = None;
        for attempt in 0..10 {
            match try_bind_reusable(&addr) {
                Ok(listener) => return Ok(listener),
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(Duration::from_millis(10 * (attempt + 1)));
                }
            }
        }
        Err(last_err.unwrap())
    }

    fn try_bind_reusable(addr: &std::net::SocketAddr) -> std::io::Result<TcpListener> {
        let socket = socket2::Socket::new(
            socket2::Domain::for_address(*addr),
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )?;
        socket.set_reuse_address(true)?;
        socket.bind(&(*addr).into())?;
        socket.listen(1)?;
        Ok(socket.into())
    }

    #[test]
    fn test_relay_config_default() {
        let config = RelayConfig::default();
        // base_port 0 means dynamic allocation
        assert_eq!(config.base_port, 0);
        assert_eq!(config.storage_backend, "memory");
        assert!(config.log_filter.is_none());
        assert_eq!(config.cohort_store.as_deref(), Some("memory"));
    }

    // @internal
    #[test]
    fn test_ohttp_key_workspace_same_port_paths_are_isolated() {
        let first = OhttpKeyWorkspace::new().expect("create first OHTTP key workspace");
        let second = OhttpKeyWorkspace::new().expect("create second OHTTP key workspace");

        let first_path = first.key_path(19443);
        let second_path = second.key_path(19443);

        assert_ne!(first_path, second_path);
        assert!(first_path.starts_with(first.directory.path()));
        assert!(second_path.starts_with(second.directory.path()));
    }

    // @internal
    #[test]
    fn test_ohttp_key_workspace_key_survives_restart_path_lookup() {
        let workspace = OhttpKeyWorkspace::new().expect("create OHTTP key workspace");

        let before_restart = workspace.key_path(19443);
        std::fs::write(&before_restart, b"test HPKE seed").expect("write test OHTTP key");
        let after_restart = workspace.key_path(19443);

        assert_eq!(after_restart, before_restart);
        assert_eq!(std::fs::read(after_restart).unwrap(), b"test HPKE seed");
    }

    // @internal
    #[test]
    fn test_ohttp_key_workspace_drop_removes_key() {
        let key_path = {
            let workspace = OhttpKeyWorkspace::new().expect("create OHTTP key workspace");
            let path = workspace.key_path(19443);
            std::fs::write(&path, b"test HPKE seed").expect("write test OHTTP key");
            assert!(path.exists());
            path
        };

        assert!(!key_path.exists());
    }

    // @internal
    #[test]
    fn test_find_available_port() {
        let port1 = find_available_port().expect("Should find port");
        let port2 = find_available_port().expect("Should find port");

        assert_ne!(port1, port2, "consecutive ports must differ");
        assert!(port1 > 1024, "port {port1} should be non-privileged");
        assert!(port2 > 1024, "port {port2} should be non-privileged");

        // Port must be bindable right after allocation.
        let listener = bind_test_listener(port1);
        assert!(
            listener.is_ok(),
            "port {port1} should be bindable after allocation"
        );
    }

    // @internal
    #[test]
    fn test_find_available_port_pair() {
        let (relay, metrics) = find_available_port_pair().expect("Should find port pair");

        assert_ne!(relay, metrics, "relay and metrics ports must differ");
        assert!(relay > 1024, "relay port {relay} should be non-privileged");
        assert!(
            metrics > 1024,
            "metrics port {metrics} should be non-privileged"
        );

        // Both ports must be bindable right after allocation.
        let r = bind_test_listener(relay);
        assert!(r.is_ok(), "relay port {relay} should be bindable");
        let m = bind_test_listener(metrics);
        assert!(m.is_ok(), "metrics port {metrics} should be bindable");
    }
}
