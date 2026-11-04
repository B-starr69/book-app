//! API keys in the OS credential store (Secret Service, Keychain, Credential Manager).
//! Calls block on IPC with the store, so run them on a blocking thread.

use anyhow::Result;

const SERVICE: &str = "book-app";

fn entry(account: &str) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(SERVICE, account)?)
}

/// The stored secret for `account`, or `None` if there isn't one.
pub fn get(account: &str) -> Result<Option<String>> {
    match entry(account)?.get_password() {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn set(account: &str, secret: &str) -> Result<()> {
    Ok(entry(account)?.set_password(secret)?)
}

pub fn delete(account: &str) -> Result<()> {
    match entry(account)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}
