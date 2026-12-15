//! API keys in the desktop's password store (KWallet, GNOME Keyring). Every
//! call may wait for the user to unlock it, so never on the window's thread.

use rune::credentials::Credentials;

fn service(account: &str) -> String {
    format!("freefall.{account}")
}

pub fn read(account: &str) -> Result<Option<String>, String> {
    let found = Credentials::system()
        .read(&service(account))
        .map_err(|e| e.to_string())?;
    Ok(found
        .and_then(|c| String::from_utf8(c.secret().to_vec()).ok())
        .filter(|k| !k.is_empty()))
}

pub fn write(account: &str, key: &str) -> Result<(), String> {
    Credentials::system()
        .write(&service(account), account, key.as_bytes())
        .map_err(|e| e.to_string())
}

pub fn delete(account: &str) -> Result<(), String> {
    Credentials::system()
        .delete(&service(account))
        .map_err(|e| e.to_string())
}

/// Whether the brain finds this key: in the store, or in the environment
/// Freefall was started with.
pub fn available(account: &str) -> bool {
    std::env::var(account).is_ok_and(|v| !v.is_empty()) || matches!(read(account), Ok(Some(_)))
}
