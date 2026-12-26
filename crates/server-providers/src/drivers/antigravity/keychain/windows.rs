//! go-keyring names Windows generic credentials as service:username.

#[cfg(windows)]
pub(super) async fn read() -> Option<String> {
    tokio::task::spawn_blocking(|| lookup(credential))
        .await
        .ok()?
}

// Only absence permits selecting a potentially different, older account.
fn lookup(mut get: impl FnMut(&str) -> Result<Option<String>, ()>) -> Option<String> {
    get("gemini:antigravity-unified")
        .ok()?
        .or_else(|| get("gemini:antigravity").ok()?)
}

#[cfg(windows)]
// Win32 owns the one allocation until CredFree. Only a validated, owned string escapes.
#[allow(unsafe_code)]
fn credential(name: &str) -> Result<Option<String>, ()> {
    use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
    use windows_sys::Win32::Security::Credentials::{
        CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_TYPE_GENERIC, CredFree, CredReadW,
    };

    let target: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut ptr = std::ptr::null_mut();
    // SAFETY: the fixed target is NUL-terminated and the output pointer is writable.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) } == 0 {
        return match std::io::Error::last_os_error().raw_os_error() {
            Some(code) if code == ERROR_NOT_FOUND as i32 => Ok(None),
            _ => Err(()),
        };
    }
    // SAFETY: on success the structure and its blob live together until CredFree below.
    let entry = unsafe { ptr.as_ref() }.ok_or(())?;
    let size = entry.CredentialBlobSize;
    let result =
        if entry.CredentialBlob.is_null() || size == 0 || size > CRED_MAX_CREDENTIAL_BLOB_SIZE {
            Err(())
        } else {
            // SAFETY: Win32 supplies exactly this many bytes in the live allocation.
            let bytes = unsafe { std::slice::from_raw_parts(entry.CredentialBlob, size as usize) };
            std::str::from_utf8(bytes)
                .map(|s| Some(s.to_owned()))
                .map_err(|_| ())
        };
    // SAFETY: this is the sole release of the successful CredReadW result.
    unsafe { CredFree(ptr.cast()) };
    result
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::super::super::probe::{KeychainReader, read_local_auth};
    use super::lookup;

    const UNIFIED: &str = "gemini:antigravity-unified";
    const LEGACY: &str = "gemini:antigravity";
    const SIGN_IN: &str =
        r#"{"token":{"refresh_token":"fake"},"id_token_email":"test@example.invalid"}"#;

    #[test]
    fn only_a_missing_unified_entry_allows_the_legacy_target() {
        for (first, expected) in [
            (Ok(Some(SIGN_IN.to_owned())), Some(SIGN_IN)),
            (Ok(Some("invalid".to_owned())), Some("invalid")),
            (Err(()), None),
        ] {
            let mut calls = Vec::new();
            let found = lookup(|target| {
                calls.push(target.to_owned());
                first.clone()
            });
            assert_eq!(calls, [UNIFIED]);
            assert_eq!(found.as_deref(), expected);
        }
        for legacy in [Ok(None), Err(()), Ok(Some(SIGN_IN.to_owned()))] {
            let mut calls = Vec::new();
            let found = lookup(|target| {
                calls.push(target.to_owned());
                if target == UNIFIED {
                    Ok(None)
                } else {
                    legacy.clone()
                }
            });
            assert_eq!(calls, [UNIFIED, LEGACY]);
            assert_eq!(found, legacy.ok().flatten());
        }
    }

    #[tokio::test]
    async fn the_existing_mode_recognizes_either_entry_without_a_file() {
        let home = tempfile::tempdir().unwrap();
        for name in [UNIFIED, LEGACY] {
            let reader: KeychainReader = Arc::new(move || {
                Box::pin(async move {
                    lookup(|target| Ok((target == name).then(|| SIGN_IN.to_owned())))
                })
            });
            let auth = read_local_auth(&HashMap::new(), home.path(), Some(&reader)).await;
            assert!(auth.authenticated);
            assert_eq!(auth.email.as_deref(), Some("test@example.invalid"));
            assert!(auth.token_path.is_none());
        }
    }

    #[tokio::test]
    async fn file_only_modes_never_call_the_windows_reader() {
        let home = tempfile::tempdir().unwrap();
        let cli = home.path().join("antigravity-cli");
        std::fs::create_dir(&cli).unwrap();
        let path = cli.join("antigravity-oauth-token");
        std::fs::write(&path, SIGN_IN).unwrap();
        let forbidden: KeychainReader = Arc::new(|| panic!("unexpected credential lookup"));
        for (name, value) in [
            ("TERN_KEYCHAIN", "off"),
            ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", " 1 "),
            ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", " tRuE "),
        ] {
            let key = if cfg!(windows) {
                name.to_lowercase()
            } else {
                name.to_owned()
            };
            let env = HashMap::from([(key, value.to_owned())]);
            let auth = read_local_auth(&env, home.path(), Some(&forbidden)).await;
            assert_eq!(auth.token_path.as_ref(), Some(&path));
        }
    }
}
