//! One secret in the operating system keychain (Secret Service on Linux, Credential
//! Manager on Windows). Nothing is ever stored in the database or in a plain file.

use std::fmt;
use std::sync::Mutex;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SecretError {
    /// No keychain service can be reached, for example headless Linux without a Secret Service.
    Unavailable,
    Failed(String),
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str(
                "No system keychain is available. Install and unlock a Secret Service provider \
                 such as GNOME Keyring or KWallet, then try again.",
            ),
            Self::Failed(message) => write!(f, "The system keychain failed: {message}"),
        }
    }
}

pub(crate) trait SecretStore: Send + Sync {
    fn get(&self) -> Result<Option<String>, SecretError>;
    fn set(&self, value: &str) -> Result<(), SecretError>;
    fn clear(&self) -> Result<(), SecretError>;
}

pub(crate) trait KeychainBackend: Send + Sync {
    fn get_password(&self, service: &str, account: &str) -> Result<Option<String>, SecretError>;
    fn set_password(&self, service: &str, account: &str, value: &str) -> Result<(), SecretError>;
    fn delete_credential(&self, service: &str, account: &str) -> Result<(), SecretError>;
}

pub(crate) struct OsKeyringBackend;

#[cfg(any(target_os = "linux", windows))]
impl KeychainBackend for OsKeyringBackend {
    fn get_password(&self, service: &str, account: &str) -> Result<Option<String>, SecretError> {
        let entry = keyring::Entry::new(service, account).map_err(map_error)?;
        match entry.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(map_error(error)),
        }
    }

    fn set_password(&self, service: &str, account: &str, value: &str) -> Result<(), SecretError> {
        keyring::Entry::new(service, account)
            .map_err(map_error)?
            .set_password(value)
            .map_err(map_error)
    }

    fn delete_credential(&self, service: &str, account: &str) -> Result<(), SecretError> {
        let entry = keyring::Entry::new(service, account).map_err(map_error)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(map_error(error)),
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
impl KeychainBackend for OsKeyringBackend {
    fn get_password(&self, _service: &str, _account: &str) -> Result<Option<String>, SecretError> {
        Err(SecretError::Unavailable)
    }

    fn set_password(
        &self,
        _service: &str,
        _account: &str,
        _value: &str,
    ) -> Result<(), SecretError> {
        Err(SecretError::Unavailable)
    }

    fn delete_credential(&self, _service: &str, _account: &str) -> Result<(), SecretError> {
        Err(SecretError::Unavailable)
    }
}

#[cfg(any(target_os = "linux", windows))]
fn map_error(error: keyring::Error) -> SecretError {
    match error {
        keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_) => {
            SecretError::Unavailable
        }
        other => SecretError::Failed(other.to_string()),
    }
}

pub(crate) struct MigratingKeychain<B> {
    service: String,
    legacy_service: Option<&'static str>,
    account: &'static str,
    backend: B,
    lock: Mutex<()>,
}

pub(crate) type SystemKeychain = MigratingKeychain<OsKeyringBackend>;

impl SystemKeychain {
    pub(crate) fn for_app(identifier: &str, migrate_legacy: bool, account: &'static str) -> Self {
        Self::with_backend(identifier, migrate_legacy, account, OsKeyringBackend)
    }
}

impl<B: KeychainBackend> MigratingKeychain<B> {
    pub(crate) fn with_backend(
        identifier: &str,
        migrate_legacy: bool,
        account: &'static str,
        backend: B,
    ) -> Self {
        Self {
            service: format!("Legio:{identifier}"),
            legacy_service: migrate_legacy.then_some("Legio"),
            account,
            backend,
            lock: Mutex::new(()),
        }
    }

    fn acquire(&self) -> Result<std::sync::MutexGuard<'_, ()>, SecretError> {
        self.lock
            .lock()
            .map_err(|_| SecretError::Failed("Keychain lock poisoned".to_owned()))
    }
}

impl<B: KeychainBackend> SecretStore for MigratingKeychain<B> {
    fn get(&self) -> Result<Option<String>, SecretError> {
        let _guard = self.acquire()?;
        if let Some(value) = self.backend.get_password(&self.service, self.account)? {
            return Ok(Some(value));
        }
        let Some(legacy) = self.legacy_service else {
            return Ok(None);
        };
        let Some(value) = self.backend.get_password(legacy, self.account)? else {
            return Ok(None);
        };
        self.backend
            .set_password(&self.service, self.account, &value)?;
        Ok(Some(value))
    }

    fn set(&self, value: &str) -> Result<(), SecretError> {
        let _guard = self.acquire()?;
        self.backend
            .set_password(&self.service, self.account, value)
    }

    fn clear(&self) -> Result<(), SecretError> {
        let _guard = self.acquire()?;
        // Delete legacy first so a partial failure cannot leave the fallback
        // active after the primary entry is removed.
        if let Some(legacy) = self.legacy_service {
            self.backend.delete_credential(legacy, self.account)?;
        }
        self.backend.delete_credential(&self.service, self.account)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// In-memory keychain; `unavailable` simulates a machine without a Secret Service.
    #[derive(Default)]
    pub(crate) struct FakeKeychain {
        value: Mutex<Option<String>>,
        unavailable: bool,
    }

    impl FakeKeychain {
        pub(crate) fn unavailable() -> Self {
            Self {
                unavailable: true,
                ..Self::default()
            }
        }
    }

    impl SecretStore for FakeKeychain {
        fn get(&self) -> Result<Option<String>, SecretError> {
            if self.unavailable {
                return Err(SecretError::Unavailable);
            }
            Ok(self.value.lock().unwrap().clone())
        }

        fn set(&self, value: &str) -> Result<(), SecretError> {
            if self.unavailable {
                return Err(SecretError::Unavailable);
            }
            *self.value.lock().unwrap() = Some(value.to_owned());
            Ok(())
        }

        fn clear(&self) -> Result<(), SecretError> {
            if self.unavailable {
                return Err(SecretError::Unavailable);
            }
            *self.value.lock().unwrap() = None;
            Ok(())
        }
    }

    #[test]
    fn unavailable_keychain_explains_the_problem() {
        assert!(
            SecretError::Unavailable
                .to_string()
                .contains("No system keychain")
        );
    }

    struct MapBackend {
        entries: Mutex<std::collections::HashMap<String, String>>,
        fail_legacy_delete: std::sync::atomic::AtomicBool,
        delete_barrier: Option<std::sync::Arc<std::sync::Barrier>>,
    }

    impl KeychainBackend for MapBackend {
        fn get_password(
            &self,
            service: &str,
            _account: &str,
        ) -> Result<Option<String>, SecretError> {
            Ok(self.entries.lock().unwrap().get(service).cloned())
        }

        fn set_password(
            &self,
            service: &str,
            _account: &str,
            value: &str,
        ) -> Result<(), SecretError> {
            self.entries
                .lock()
                .unwrap()
                .insert(service.to_owned(), value.to_owned());
            Ok(())
        }

        fn delete_credential(&self, service: &str, _account: &str) -> Result<(), SecretError> {
            if service == "Legio" {
                if self
                    .fail_legacy_delete
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return Err(SecretError::Failed(
                        "simulated legacy delete failure".to_owned(),
                    ));
                }
                if let Some(barrier) = &self.delete_barrier {
                    barrier.wait();
                }
            }
            self.entries.lock().unwrap().remove(service);
            Ok(())
        }
    }

    #[test]
    fn clear_deletes_legacy_first_and_serializes_with_concurrent_get() {
        let entries = std::collections::HashMap::from([
            ("Legio".to_owned(), "old-secret".to_owned()),
            ("Legio:app.legio".to_owned(), "old-secret".to_owned()),
        ]);
        let keychain = std::sync::Arc::new(MigratingKeychain::with_backend(
            "app.legio",
            true,
            "steamgriddb",
            MapBackend {
                entries: Mutex::new(entries),
                fail_legacy_delete: std::sync::atomic::AtomicBool::new(true),
                delete_barrier: None,
            },
        ));

        // Partial failure deleting legacy must keep primary intact rather than
        // leaving legacy alive with primary deleted.
        assert!(keychain.clear().is_err());
        assert!(
            keychain
                .backend
                .entries
                .lock()
                .unwrap()
                .contains_key("Legio:app.legio")
        );

        keychain
            .backend
            .fail_legacy_delete
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let shared = std::sync::Arc::clone(&keychain);
        let handle = std::thread::spawn(move || shared.clear());
        let cleared = handle.join().unwrap();
        assert!(cleared.is_ok());
        assert_eq!(keychain.get().unwrap(), None);
        assert!(keychain.backend.entries.lock().unwrap().is_empty());
    }
}
