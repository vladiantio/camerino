//! Profile lifecycle wrappers bound to the desktop keyring adapter.

use crate::config::{self, Profile};
use crate::secrets::KeyringStore;

pub fn create_profile(name: &str, profile: &Profile) -> Result<String, String> {
    config::create_profile_with_store(&KeyringStore, name, profile)
}

pub fn duplicate_profile(from: &str, to: &str) -> Result<String, String> {
    config::duplicate_profile_with_store(&KeyringStore, from, to)
}

pub fn rename_profile(old: &str, new: &str) -> Result<String, String> {
    config::rename_profile_with_store(&KeyringStore, old, new)
}

pub fn delete_profile(name: &str) -> Result<(), String> {
    config::delete_profile_with_store(&KeyringStore, name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use camerino_model::secrets::SecretStore;
    use std::ffi::OsString;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct TempConfigDir {
        previous: Option<OsString>,
        path: PathBuf,
    }

    impl TempConfigDir {
        fn new(tag: &str) -> Self {
            let unique = format!(
                "camerino-app-test-{}-{}-{}",
                std::process::id(),
                tag,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let path = std::env::temp_dir().join(unique);
            fs::create_dir_all(&path).unwrap();
            let previous = std::env::var_os("CAMERINO_CONFIG_DIR");
            std::env::set_var("CAMERINO_CONFIG_DIR", &path);
            Self { previous, path }
        }
    }

    impl Drop for TempConfigDir {
        fn drop(&mut self) {
            match &self.previous {
                Some(prev) => std::env::set_var("CAMERINO_CONFIG_DIR", prev),
                None => std::env::remove_var("CAMERINO_CONFIG_DIR"),
            }
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    #[ignore = "requires a running desktop keyring"]
    fn real_keyring_migration_roundtrip() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = TempConfigDir::new("real-keyring");
        let name = format!("camerino-selftest-{}", std::process::id());
        let store = KeyringStore;
        let _ = config::delete_profile_with_store(&store, &name);
        fs::create_dir_all(config::profiles_dir()).unwrap();
        fs::write(
            config::profile_path(&name).unwrap(),
            "[stream]\nurl = \"rtmp://example.invalid/app\"\nkey = \"legacy-secret\"\n",
        )
        .unwrap();
        let mut profile = config::load_profile(&name).unwrap();
        config::migrate_legacy_key(&store, &name, &mut profile).unwrap();
        assert_eq!(store.get(&name).unwrap().as_deref(), Some("legacy-secret"));
        let text = fs::read_to_string(config::profile_path(&name).unwrap()).unwrap();
        assert!(!text.contains("legacy-secret"));
        store.delete(&name).unwrap();
        assert!(!store.exists(&name).unwrap());
    }
}
