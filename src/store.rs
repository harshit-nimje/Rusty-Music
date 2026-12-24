//! Keeps the Client ID and refresh token in Windows Credential Manager.

#[cfg(windows)]
pub fn load() -> Option<(String, String)> {
    let text = keyring::Entry::new("Rustify", "session").ok()?.get_password().ok()?;
    let (id, refresh) = text.split_once('\n')?;
    Some((id.into(), refresh.into()))
}

#[cfg(windows)]
pub fn save(client_id: &str, refresh: &str) {
    if let Ok(entry) = keyring::Entry::new("Rustify", "session") {
        let _ = entry.set_password(&format!("{client_id}\n{refresh}"));
    }
}

#[cfg(windows)]
pub fn forget() {
    if let Ok(entry) = keyring::Entry::new("Rustify", "session") {
        let _ = entry.delete_credential();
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
