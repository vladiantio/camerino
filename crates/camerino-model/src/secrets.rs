#[cfg(test)]
use std::collections::HashMap;

pub trait SecretStore {
    fn get(&self, profile: &str) -> Result<Option<String>, String>;
    fn set(&self, profile: &str, key: &str) -> Result<(), String>;
    fn delete(&self, profile: &str) -> Result<(), String>;
    fn exists(&self, profile: &str) -> Result<bool, String>;
}

#[cfg(test)]
pub struct MemoryStore {
    pub keys: std::cell::RefCell<HashMap<String, String>>,
    pub fail: std::cell::Cell<bool>,
}

#[cfg(test)]
impl Default for MemoryStore {
    fn default() -> Self {
        Self {
            keys: std::cell::RefCell::new(HashMap::new()),
            fail: std::cell::Cell::new(false),
        }
    }
}

#[cfg(test)]
impl SecretStore for MemoryStore {
    fn get(&self, profile: &str) -> Result<Option<String>, String> {
        if self.fail.get() {
            return Err("keyring unavailable".to_string());
        }
        Ok(self.keys.borrow().get(profile).cloned())
    }

    fn set(&self, profile: &str, key: &str) -> Result<(), String> {
        if self.fail.get() {
            return Err("keyring unavailable".to_string());
        }
        self.keys
            .borrow_mut()
            .insert(profile.to_string(), key.to_string());
        Ok(())
    }

    fn delete(&self, profile: &str) -> Result<(), String> {
        if self.fail.get() {
            return Err("keyring unavailable".to_string());
        }
        self.keys.borrow_mut().remove(profile);
        Ok(())
    }

    fn exists(&self, profile: &str) -> Result<bool, String> {
        if self.fail.get() {
            return Err("keyring unavailable".to_string());
        }
        Ok(self.keys.borrow().contains_key(profile))
    }
}
