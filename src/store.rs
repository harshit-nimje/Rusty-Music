//! Keeps the Client ID and refresh token in Windows Credential Manager.
use std::path::PathBuf;

/// `%LOCALAPPDATA%\\Rusty Music`. A folder left by the old name is moved over once.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let (new, old) = (base.join("Rusty Music"), base.join("Rustify"));
    if !new.exists() && old.exists() {
        let _ = std::fs::rename(old, &new);
    }
    new
}

#[cfg(windows)]
pub fn load() -> Option<(String, String)> {
    let read = |name| keyring::Entry::new(name, "session").ok()?.get_password().ok();
    let text = read("Rusty Music").or_else(|| read("Rustify"))?;
    let (id, refresh) = text.split_once('\n')?;
    Some((id.into(), refresh.into()))
}

#[cfg(windows)]
pub fn save(client_id: &str, refresh: &str) {
    if let Ok(entry) = keyring::Entry::new("Rusty Music", "session") {
        let _ = entry.set_password(&format!("{client_id}\n{refresh}"));
    }
}

#[cfg(windows)]
pub fn forget() {
    for name in ["Rusty Music", "Rustify"] {
        if let Ok(entry) = keyring::Entry::new(name, "session") {
            let _ = entry.delete_credential();
        }
    }
}

#[cfg(not(windows))]
pub fn load() -> Option<(String, String)> {
    None
}
#[cfg(not(windows))]
pub fn save(_: &str, _: &str) {}
#[cfg(not(windows))]
pub fn forget() {}

/// Player choices kept between runs: volume, shuffle, repeat, aura.
pub fn load_prefs() -> serde_json::Value {
    std::fs::read(data_dir().join("prefs.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_prefs(prefs: serde_json::Value) {
    let _ = std::fs::create_dir_all(data_dir());
    let _ = std::fs::write(data_dir().join("prefs.json"), prefs.to_string());
}
