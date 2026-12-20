// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! CLI Configuration

use std::path::{Path, PathBuf};

use anyhow::Result;
use vauchi_core::{Identity, IdentityBackup, SymmetricKey};

#[cfg(feature = "secure-storage")]
use vauchi_core::storage::secure::{PlatformKeyring, SecureStorage};

#[cfg(not(feature = "secure-storage"))]
use vauchi_core::storage::secure::{FileKeyStorage, SecureStorage};

/// Writes data to a file only its owner can read (0o600).
///
/// The file is created with that mode, so it is never briefly readable under
/// a permissive umask, and an existing file is narrowed to it. Other
/// platforms are refused rather than written unprotected: the CLI is not
/// shipped for them (private#285).
pub fn write_restricted(path: &Path, data: impl AsRef<[u8]>) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use anyhow::Context;
        use std::io::Write as _;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("Failed to create {}", path.display()))?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("Failed to set permissions on {}", path.display()))?;
        file.write_all(data.as_ref())
            .with_context(|| format!("Failed to write {}", path.display()))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = data;
        anyhow::bail!(
            "Refusing to write {}: owner-only file permissions are implemented on Unix only",
            path.display()
        )
    }
}

/// A secret passed to the CLI through the environment. Secrets never come
/// from argv, which every local user can read (private#285); an empty
/// value counts as unset.
pub fn secret_from_env(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|value| !value.is_empty())
}

/// Where the CLI keeps its data: `--data-dir` when given, otherwise
/// `vauchi` under the platform's data directory. Without either it is an
/// error, never the working directory, which may be shared (private#285).
pub fn resolve_data_dir(
    explicit: Option<PathBuf>,
    platform: Option<PathBuf>,
) -> anyhow::Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    platform
        .map(|dir| dir.join("vauchi"))
        .ok_or_else(|| anyhow::anyhow!("No platform data directory found; pass --data-dir <path>"))
}

/// Seconds between collects while `sync` waits for its delayed answers.
pub const DEFAULT_DELAYED_POLL_SECS: u64 = 30;
/// Longest a `sync` waits: the outer relay's default delay (900 s) plus a
/// minute.
pub const DEFAULT_DELAYED_WAIT_SECS: u64 = 960;

/// How a sync waits for its own delayed answers: one CLI process runs one
/// sync and its pending answers die with it (private#628, KU-F7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelayedWait {
    pub poll: std::time::Duration,
    pub max_wait: std::time::Duration,
}

impl Default for DelayedWait {
    fn default() -> Self {
        Self {
            poll: std::time::Duration::from_secs(DEFAULT_DELAYED_POLL_SECS),
            max_wait: std::time::Duration::from_secs(DEFAULT_DELAYED_WAIT_SECS),
        }
    }
}

/// CLI configuration.
#[derive(Debug, Clone)]
pub struct CliConfig {
    /// Data directory for storage.
    pub data_dir: PathBuf,
    /// Relay server URL.
    pub relay_url: String,
    /// Explicit OHTTP-relay URL override (where OHTTP traffic is sent).
    /// `None` lets core derive it from `relay_url` (production →
    /// `ohttp.vauchi.app`; self-hosted/local → `relay_url`).
    pub ohttp_relay_url: Option<String>,
    /// The relay's OHTTP trust anchor (#288); `None` for none.
    pub relay_anchor: Option<[u8; 32]>,
    /// Fetch and acknowledge through the delayed path even when the outer
    /// relay advertises no window (#628).
    pub ohttp_delayed: bool,
    /// Permit only in-person operation and block every relay request.
    pub offline: bool,
    /// How long `sync` waits for its delayed answers whenever fetches take
    /// the delayed path, forced or advertised (#628).
    pub delayed_wait: DelayedWait,
    /// Output raw JSON instead of formatted text.
    pub raw: bool,
}

/// Key name used for SecureStorage (non-keychain path).
const KEY_NAME: &str = "storage_key";

/// Derives a stable per-install keychain key name from the install_id stored
/// at `<data_dir>/install_id`.
///
/// The install_id moves with the data directory on rename — so the OS keychain
/// entry stays reachable even if the user relocates `data_dir`. Two installs
/// with distinct data directories get distinct ids and distinct keychain
/// entries.
#[cfg_attr(not(feature = "secure-storage"), allow(dead_code))]
fn keychain_key_name(data_dir: &std::path::Path) -> Result<String> {
    let install_id = vauchi_core::install_id::read_or_create_install_id(data_dir)?;
    Ok(format!("storage_key_{install_id}"))
}

/// Loads or generates a per-installation random fallback key from `data_dir/.fallback-key`.
///
/// Used only when the `secure-storage` feature is disabled. Each installation
/// gets a unique random key instead of a hardcoded constant.
#[cfg(not(feature = "secure-storage"))]
pub(crate) fn load_or_generate_fallback_key(data_dir: &std::path::Path) -> Result<SymmetricKey> {
    use anyhow::Context;

    let key_path = data_dir.join(".fallback-key");

    if key_path.exists() {
        let bytes = std::fs::read(&key_path).context("Failed to read fallback key")?;
        if bytes.len() != 32 {
            anyhow::bail!(
                "Invalid fallback key length ({}), expected 32. Delete {} to regenerate.",
                bytes.len(),
                key_path.display()
            );
        }
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&bytes);
        return Ok(SymmetricKey::from_bytes(arr));
    }

    let key = SymmetricKey::generate();

    std::fs::create_dir_all(data_dir).context("Failed to create data directory")?;

    write_restricted(&key_path, key.as_bytes())?;

    Ok(key)
}

/// Loads or generates a per-installation random backup password from `data_dir/.backup-password`.
///
/// Each installation gets a unique random password (32 random bytes, hex-encoded)
/// instead of the old hardcoded `"vauchi-local-storage"` constant.
fn load_or_generate_backup_password(data_dir: &std::path::Path) -> Result<String> {
    use anyhow::Context;

    let password_path = data_dir.join(".backup-password");

    if password_path.exists() {
        let content =
            std::fs::read_to_string(&password_path).context("Failed to read backup password")?;
        let trimmed = content.trim().to_string();
        if trimmed.len() != 64 {
            anyhow::bail!(
                "Invalid backup password length ({}), expected 64 hex chars. Delete {} to regenerate.",
                trimmed.len(),
                password_path.display()
            );
        }
        return Ok(trimmed);
    }

    // Generate a new random password (32 random bytes, hex-encoded = 64 chars)
    let key = SymmetricKey::generate();
    let password: String = key
        .as_bytes()
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect();

    std::fs::create_dir_all(data_dir).context("Failed to create data directory")?;

    write_restricted(&password_path, &password)?;

    Ok(password)
}

impl CliConfig {
    /// Returns the storage path for Vauchi data.
    pub fn storage_path(&self) -> PathBuf {
        self.data_dir.join("vauchi.db")
    }

    /// Returns the identity file path.
    pub fn identity_path(&self) -> PathBuf {
        self.data_dir.join("identity.json")
    }

    /// Returns true if the identity file exists.
    pub fn is_initialized(&self) -> bool {
        self.identity_path().exists()
    }

    /// Returns the per-installation backup password for identity persistence.
    pub fn backup_password(&self) -> Result<String> {
        load_or_generate_backup_password(&self.data_dir)
    }

    /// Imports the local identity under the per-installation password. A
    /// file under the shared password installs used before that is refused
    /// (private#745).
    pub fn import_local_identity(&self) -> Result<Identity> {
        let password = self.backup_password()?;
        let backup_data = std::fs::read(self.identity_path())?;
        let backup = IdentityBackup::new(backup_data);
        Identity::import_backup(&backup, &password, crate::clock::shared().unix_seconds())
            .map_err(|e| anyhow::anyhow!("Failed to import identity: {:?}", e))
    }

    /// Saves the identity to the local persistence file.
    ///
    /// Test-only: production no longer writes identity.json — core persists
    /// identities into its own storage. Kept for tests that stage the legacy
    /// file to exercise the `open_vauchi` migration fallback.
    #[cfg(test)]
    pub fn save_local_identity(&self, identity: &Identity) -> Result<()> {
        let password = self.backup_password()?;
        let backup = identity
            .export_backup(&password)
            .map_err(|e| anyhow::anyhow!("Failed to export backup: {:?}", e))?;
        std::fs::create_dir_all(&self.data_dir)?;
        write_restricted(&self.identity_path(), backup.as_bytes())?;
        Ok(())
    }

    /// Loads or creates the storage encryption key using SecureStorage.
    ///
    /// When the `secure-storage` feature is enabled, uses the OS keychain
    /// with a key name derived from the install_id stored next to the data
    /// directory. Otherwise, falls back to encrypted file storage.
    pub fn storage_key(&self) -> Result<SymmetricKey> {
        #[cfg(feature = "secure-storage")]
        {
            storage_key_from_keychain(&self.data_dir)
        }
        #[cfg(not(feature = "secure-storage"))]
        {
            storage_key_from_file(&self.data_dir)
        }
    }
}

#[cfg(feature = "secure-storage")]
fn storage_key_from_keychain(data_dir: &std::path::Path) -> Result<SymmetricKey> {
    let storage = PlatformKeyring::new("vauchi-cli");
    let key_name = keychain_key_name(data_dir)?;

    match storage.load_key(&key_name) {
        Ok(Some(bytes)) if bytes.len() == 32 => {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&bytes);
            Ok(SymmetricKey::from_bytes(arr))
        }
        Ok(Some(_)) => {
            anyhow::bail!("Invalid storage key length in keychain");
        }
        Ok(None) => {
            let key = SymmetricKey::generate();
            storage
                .save_key(&key_name, key.as_bytes())
                .map_err(|e| anyhow::anyhow!("Failed to save key to keychain: {}", e))?;
            Ok(key)
        }
        Err(e) => {
            anyhow::bail!("Keychain error: {}", e);
        }
    }
}

#[cfg(not(feature = "secure-storage"))]
fn storage_key_from_file(data_dir: &std::path::Path) -> Result<SymmetricKey> {
    let fallback_key = load_or_generate_fallback_key(data_dir)?;
    let storage = FileKeyStorage::new(data_dir.join("keys"), fallback_key);

    match storage.load_key(KEY_NAME) {
        Ok(Some(bytes)) if bytes.len() == 32 => {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&bytes);
            Ok(SymmetricKey::from_bytes(arr))
        }
        Ok(Some(_)) => {
            anyhow::bail!("Invalid storage key length");
        }
        Ok(None) => {
            let key = SymmetricKey::generate();
            storage
                .save_key(KEY_NAME, key.as_bytes())
                .map_err(|e| anyhow::anyhow!("Failed to save storage key: {}", e))?;
            Ok(key)
        }
        Err(e) => {
            anyhow::bail!("Storage error: {}", e);
        }
    }
}

// INLINE_TEST_REQUIRED: Binary crate without lib.rs - tests cannot be external
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// Creates a v2 backup encrypted with `password` without enforcing password
    /// strength. Tests use this to simulate legacy backups that were created
    /// before core started rejecting weak passwords.
    fn create_test_backup(identity: &Identity, password: &str) -> IdentityBackup {
        use vauchi_core::crypto::{encryption::encrypt, password_kdf::derive_key_argon2id};

        let salt: [u8; 16] = vauchi_core::crypto::random_bytes();
        let encryption_key = derive_key_argon2id(password.as_bytes(), &salt).unwrap();
        let plaintext = identity.to_storage_bytes();
        let ciphertext = encrypt(&encryption_key, &plaintext).unwrap();

        let mut backup_data = Vec::with_capacity(1 + 16 + ciphertext.len());
        backup_data.push(0x02); // BACKUP_VERSION_V2
        backup_data.extend_from_slice(&salt);
        backup_data.extend_from_slice(&ciphertext);

        IdentityBackup::new(backup_data)
    }

    #[cfg(not(feature = "secure-storage"))]
    // @internal
    #[test]
    fn a_stored_key_of_the_wrong_length_is_refused() {
        let temp_dir = tempdir().unwrap();
        let config = CliConfig {
            data_dir: temp_dir.path().to_path_buf(),
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };
        let fallback = load_or_generate_fallback_key(&config.data_dir).unwrap();
        FileKeyStorage::new(config.data_dir.join("keys"), fallback)
            .save_key(KEY_NAME, &[7u8; 31])
            .unwrap();

        let error = config.storage_key().unwrap_err().to_string();

        assert_eq!(error, "Invalid storage key length");
    }

    // @internal
    #[test]
    fn test_storage_key_creates_key_on_first_call() {
        let temp_dir = tempdir().unwrap();
        let config = CliConfig {
            data_dir: temp_dir.path().to_path_buf(),
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };

        let key = config.storage_key().expect("should create key");

        assert_eq!(key.as_bytes().len(), 32);
    }

    // Note: When secure-storage feature is enabled, these tests use the OS keychain
    // which is shared across all tests and may not support the same persistence
    // semantics in test environments. These tests verify FileKeyStorage persistence.
    #[cfg(not(feature = "secure-storage"))]
    // @internal
    #[test]
    fn test_storage_key_persists_across_calls() {
        let temp_dir = tempdir().unwrap();
        let config = CliConfig {
            data_dir: temp_dir.path().to_path_buf(),
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };

        let key1 = config.storage_key().expect("should create key");

        let key2 = config.storage_key().expect("should load key");

        assert_eq!(key1.as_bytes(), key2.as_bytes());
    }

    // @internal
    #[test]
    fn keychain_key_name_is_stable_across_calls() {
        let temp_dir = tempdir().unwrap();
        let name1 = keychain_key_name(temp_dir.path()).unwrap();
        let name2 = keychain_key_name(temp_dir.path()).unwrap();
        assert_eq!(name1, name2);
    }

    // @internal
    #[test]
    fn keychain_key_name_survives_data_dir_rename() {
        // Regression: pre-fix, the key name was derived from `fnv1a(data_dir)`,
        // so renaming the data directory orphaned the OS keychain entry. Now
        // the name is derived from the install_id file, which moves with the
        // data — rename is invisible to the keychain lookup.
        let parent = tempdir().unwrap();
        let original = parent.path().join("original");
        std::fs::create_dir_all(&original).unwrap();
        let name_before = keychain_key_name(&original).unwrap();

        let renamed = parent.path().join("renamed");
        std::fs::rename(&original, &renamed).unwrap();
        let name_after = keychain_key_name(&renamed).unwrap();

        assert_eq!(name_before, name_after);
    }

    // @internal
    #[test]
    fn keychain_key_name_differs_per_data_dir() {
        let dir_a = tempdir().unwrap();
        let dir_b = tempdir().unwrap();
        let name_a = keychain_key_name(dir_a.path()).unwrap();
        let name_b = keychain_key_name(dir_b.path()).unwrap();
        assert_ne!(name_a, name_b);
    }

    // === Backup Password Tests ===
    // Trace: codebase-review-tracker item #27

    // @internal
    #[test]
    fn test_backup_password_is_not_hardcoded() {
        let temp_dir = tempdir().unwrap();
        let config = CliConfig {
            data_dir: temp_dir.path().to_path_buf(),
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };

        let password = config.backup_password().expect("should generate password");
        assert_ne!(password, "vauchi-local-storage");
        assert_eq!(password.len(), 64); // 32 bytes hex-encoded
    }

    // @internal
    #[test]
    fn test_backup_password_persists_across_calls() {
        let temp_dir = tempdir().unwrap();
        let config = CliConfig {
            data_dir: temp_dir.path().to_path_buf(),
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };

        let pw1 = config.backup_password().unwrap();
        let pw2 = config.backup_password().unwrap();
        assert_eq!(pw1, pw2);
    }

    // @internal
    #[test]
    fn test_backup_password_differs_per_install() {
        let temp1 = tempdir().unwrap();
        let temp2 = tempdir().unwrap();
        let config1 = CliConfig {
            data_dir: temp1.path().to_path_buf(),
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };
        let config2 = CliConfig {
            data_dir: temp2.path().to_path_buf(),
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };

        let pw1 = config1.backup_password().unwrap();
        let pw2 = config2.backup_password().unwrap();
        assert_ne!(pw1, pw2);
    }

    // The data directory never falls back to the working directory, which
    // may be shared or a download folder (private#285).
    // An unset secret stays None so the interactive prompt still runs: a
    // default would encrypt a backup under a password nobody chose.
    // @internal
    #[test]
    fn test_unset_secret_is_none_so_the_prompt_still_runs() {
        assert_eq!(secret_from_env("VAUCHI_TEST_SECRET_NEVER_SET_285"), None);
    }

    // @internal
    #[test]
    fn test_data_dir_is_the_explicit_one_when_given() {
        let dir = resolve_data_dir(
            Some(PathBuf::from("/explicit")),
            Some(PathBuf::from("/platform")),
        )
        .unwrap();
        assert_eq!(dir, PathBuf::from("/explicit"));
    }

    // @internal
    #[test]
    fn test_data_dir_is_vauchi_under_the_platform_data_dir() {
        let dir = resolve_data_dir(None, Some(PathBuf::from("/platform"))).unwrap();
        assert_eq!(dir, PathBuf::from("/platform/vauchi"));
    }

    // @internal
    #[test]
    fn test_data_dir_without_platform_dir_or_flag_is_refused() {
        let err = resolve_data_dir(None, None).unwrap_err();
        assert!(err.to_string().contains("--data-dir"), "{err}");
    }

    // The shared password every install used before per-installation
    // passwords; installs never migrated off it are no longer opened
    // (private#745, owner decision 2026-10-21).
    // @internal
    #[test]
    fn an_identity_file_under_the_retired_shared_password_is_refused() {
        let temp_dir = tempdir().unwrap();
        let config = CliConfig {
            data_dir: temp_dir.path().to_path_buf(),
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };

        let identity = Identity::create("Test User", crate::clock::shared().unix_seconds());
        let backup = create_test_backup(&identity, "vauchi-local-storage");
        std::fs::create_dir_all(&config.data_dir).unwrap();
        std::fs::write(config.identity_path(), backup.as_bytes()).unwrap();

        let Err(err) = config.import_local_identity() else {
            panic!("an identity under the retired password was opened");
        };

        assert!(
            err.to_string().contains("Failed to import identity"),
            "{err}"
        );
        assert_eq!(
            std::fs::read(config.identity_path()).unwrap(),
            backup.as_bytes(),
            "the refused file is left as it was"
        );
    }

    // @internal
    #[test]
    fn test_new_install_uses_generated_password() {
        let temp_dir = tempdir().unwrap();
        let config = CliConfig {
            data_dir: temp_dir.path().to_path_buf(),
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };

        let identity = Identity::create("Test User", crate::clock::shared().unix_seconds());
        config.save_local_identity(&identity).unwrap();

        let imported = config.import_local_identity().unwrap();
        assert_eq!(imported.display_name(), "Test User");
    }

    #[cfg(not(feature = "secure-storage"))]
    // @internal
    #[test]
    fn test_storage_key_persists_across_config_instances() {
        let temp_dir = tempdir().unwrap();
        let data_dir = temp_dir.path().to_path_buf();

        let config1 = CliConfig {
            data_dir: data_dir.clone(),
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };
        let key1 = config1.storage_key().expect("should create key");

        let config2 = CliConfig {
            data_dir,
            relay_url: "ws://localhost:8080".to_string(),
            ohttp_relay_url: None,
            ohttp_delayed: false,
            delayed_wait: crate::config::DelayedWait::default(),
            relay_anchor: None,
            offline: false,
            raw: false,
        };
        let key2 = config2.storage_key().expect("should load key");

        assert_eq!(key1.as_bytes(), key2.as_bytes());
    }
}
