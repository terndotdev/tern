//! Saved connection tokens in the current Windows user's Credential Manager.

// Win32 returns an allocated credential and takes pointers into buffers on
// writes. The read allocation stays alive until its bytes have been copied,
// and all input buffers stay alive for the full synchronous API call.
#![allow(unsafe_code)]

use std::io;
use std::ptr::{self, NonNull};
use std::slice;

use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_MAX_GENERIC_TARGET_NAME_LENGTH, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
};

use super::{StoreError, TokenStore};

pub(super) struct CredentialManager;

fn target(origin: &str) -> Result<Vec<u16>, StoreError> {
    const PREFIX: &str = "tern:server-session:";
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if origin.len() > (CRED_MAX_GENERIC_TARGET_NAME_LENGTH as usize - PREFIX.len()) / 2 {
        return Err(StoreError(
            "The server address is too long for Windows Credential Manager".into(),
        ));
    }
    // Target names are case-insensitive. Encode the exact bytes, so origins
    // that differ by case never address the same credential.
    Ok(PREFIX
        .encode_utf16()
        .chain(
            origin.bytes().flat_map(|byte| {
                [HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]].map(u16::from)
            }),
        )
        .chain([0])
        .collect())
}

fn missing(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_NOT_FOUND as i32)
}

fn refused(operation: &str, error: io::Error) -> StoreError {
    StoreError(format!(
        "Windows Credential Manager could not {operation} the saved token: {error}"
    ))
}

struct ReadCredential(NonNull<CREDENTIALW>);

impl Drop for ReadCredential {
    fn drop(&mut self) {
        // SAFETY: CredReadW returned this one allocation and only this
        // owner frees it.
        unsafe { CredFree(self.0.as_ptr().cast()) };
    }
}

impl TokenStore for CredentialManager {
    fn get(&self, origin: &str) -> Result<Option<String>, StoreError> {
        let target = target(origin)?;
        let mut credential = ptr::null_mut();
        // SAFETY: The target is NUL-terminated and the output is writable.
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
            let error = io::Error::last_os_error();
            return if missing(&error) {
                Ok(None)
            } else {
                Err(refused("read", error))
            };
        }
        let credential = NonNull::new(credential)
            .map(ReadCredential)
            .ok_or_else(|| {
                StoreError("Windows Credential Manager returned no credential".into())
            })?;
        // SAFETY: The returned structure lives as long as the owner above.
        let entry = unsafe { credential.0.as_ref() };
        if entry.CredentialBlobSize == 0 {
            return Ok(Some(String::new()));
        }
        if entry.CredentialBlob.is_null()
            || entry.CredentialBlobSize > CRED_MAX_CREDENTIAL_BLOB_SIZE
        {
            return Err(StoreError(
                "Windows Credential Manager returned an invalid token".into(),
            ));
        }
        // SAFETY: CredReadW supplies this many bytes within the allocation.
        // Copy them before the owner frees it.
        let bytes = unsafe {
            slice::from_raw_parts(entry.CredentialBlob, entry.CredentialBlobSize as usize)
        };
        String::from_utf8(bytes.to_vec())
            .map(Some)
            .map_err(|_| StoreError("The saved Windows credential is not UTF-8".into()))
    }

    fn set(&self, origin: &str, token: &str) -> Result<(), StoreError> {
        let mut target = target(origin)?;
        if token.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err(StoreError(
                "The token is too long for Windows Credential Manager".into(),
            ));
        }
        let mut bytes = token.as_bytes().to_vec();
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: bytes.len() as u32,
            CredentialBlob: if bytes.is_empty() {
                ptr::null_mut()
            } else {
                bytes.as_mut_ptr()
            },
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..CREDENTIALW::default()
        };
        // SAFETY: The target and blob point to live buffers and the lengths
        // satisfy Win32's limits. The call does not retain the pointers.
        if unsafe { CredWriteW(&credential, 0) } == 0 {
            return Err(refused("write", io::Error::last_os_error()));
        }
        Ok(())
    }

    fn delete(&self, origin: &str) -> Result<(), StoreError> {
        let target = target(origin)?;
        // SAFETY: The target is NUL-terminated and lives through the call.
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            let error = io::Error::last_os_error();
            if !missing(&error) {
                return Err(refused("delete", error));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_names_distinguish_origins_without_touching_the_user_store() {
        let upper = target("wss://fixture.invalid/A").unwrap();
        let lower = target("wss://fixture.invalid/a").unwrap();
        assert_ne!(upper, lower);
        assert_eq!(upper.last(), Some(&0));
        assert!(!upper[..upper.len() - 1].contains(&0));
        assert!(target(&"a".repeat(CRED_MAX_GENERIC_TARGET_NAME_LENGTH as usize)).is_err());
    }
}
