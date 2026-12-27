use camerino_model::secrets::SecretStore;
use secret_service::blocking::SecretService;
use secret_service::EncryptionType;
use std::collections::HashMap;

const APPLICATION_ID: &str = "io.github.camerino.Camerino";
const KEYRING_LOCKED: &str = "Desktop keyring is locked; unlock it and try again";

pub struct KeyringStore;

fn attributes(profile: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", APPLICATION_ID), ("profile", profile)])
}

fn map_error(err: secret_service::Error) -> String {
    match err {
        secret_service::Error::Locked => KEYRING_LOCKED.to_string(),
        secret_service::Error::Unavailable => "Desktop keyring is not available".to_string(),
        other => format!("Desktop keyring is not available: {other}"),
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, profile: &str) -> Result<Option<String>, String> {
        let ss = SecretService::connect(EncryptionType::Dh).map_err(map_error)?;
        let collection = ss.get_default_collection().map_err(map_error)?;
        if collection.is_locked().map_err(map_error)? {
            return Err(KEYRING_LOCKED.to_string());
        }
        let items = collection
            .search_items(attributes(profile))
            .map_err(map_error)?;
        if let Some(item) = items.into_iter().next() {
            if item.is_locked().map_err(map_error)? {
                return Err(KEYRING_LOCKED.to_string());
            }
            let bytes = item.get_secret().map_err(map_error)?;
            let key = String::from_utf8(bytes)
                .map_err(|_| "Stored stream key is not valid UTF-8".to_string())?;
            return Ok(Some(key));
        }
        Ok(None)
    }

    fn set(&self, profile: &str, key: &str) -> Result<(), String> {
        if key.is_empty() {
            return Err("Stream key cannot be empty".to_string());
        }
        let ss = SecretService::connect(EncryptionType::Dh).map_err(map_error)?;
        let collection = ss.get_default_collection().map_err(map_error)?;
        if collection.is_locked().map_err(map_error)? {
            return Err(KEYRING_LOCKED.to_string());
        }
        let label = format!("Camerino stream key ({profile})");
        collection
            .create_item(
                &label,
                attributes(profile),
                key.as_bytes(),
                true,
                "text/plain",
            )
            .map_err(map_error)?;
        Ok(())
    }

    fn delete(&self, profile: &str) -> Result<(), String> {
        let ss = SecretService::connect(EncryptionType::Dh).map_err(map_error)?;
        let collection = ss.get_default_collection().map_err(map_error)?;
        if collection.is_locked().map_err(map_error)? {
            return Err(KEYRING_LOCKED.to_string());
        }
        let items = collection
            .search_items(attributes(profile))
            .map_err(map_error)?;
        for item in items {
            if item.is_locked().map_err(map_error)? {
                return Err(KEYRING_LOCKED.to_string());
            }
            item.delete().map_err(map_error)?;
        }
        Ok(())
    }

    fn exists(&self, profile: &str) -> Result<bool, String> {
        let ss = SecretService::connect(EncryptionType::Dh).map_err(map_error)?;
        let collection = ss.get_default_collection().map_err(map_error)?;
        if collection.is_locked().map_err(map_error)? {
            return Err(KEYRING_LOCKED.to_string());
        }
        let items = collection
            .search_items(attributes(profile))
            .map_err(map_error)?;
        if items.iter().any(|item| item.is_locked().unwrap_or(false)) {
            return Err(KEYRING_LOCKED.to_string());
        }
        Ok(!items.is_empty())
    }
}

pub fn get_stream_key(profile: &str) -> Result<Option<String>, String> {
    KeyringStore.get(profile)
}

pub fn set_stream_key(profile: &str, key: &str) -> Result<(), String> {
    KeyringStore.set(profile, key)
}

pub fn delete_stream_key(profile: &str) -> Result<(), String> {
    KeyringStore.delete(profile)
}

pub fn exists_stream_key(profile: &str) -> Result<bool, String> {
    KeyringStore.exists(profile)
}

#[test]
#[ignore = "requires a running desktop keyring"]
fn keyring_roundtrip_real() {
    let profile = format!("camerino-selftest-{}", std::process::id());
    let store = KeyringStore;
    store.delete(&profile).unwrap();
    assert!(!store.exists(&profile).unwrap());
    store.set(&profile, "first-secret").unwrap();
    assert!(store.exists(&profile).unwrap());
    assert_eq!(
        store.get(&profile).unwrap().as_deref(),
        Some("first-secret")
    );
    store.set(&profile, "second-secret").unwrap();
    assert_eq!(
        store.get(&profile).unwrap().as_deref(),
        Some("second-secret")
    );
    store.delete(&profile).unwrap();
    assert!(!store.exists(&profile).unwrap());
    assert!(store.get(&profile).unwrap().is_none());
}
