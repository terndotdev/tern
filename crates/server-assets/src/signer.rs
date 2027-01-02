//! The key that signs asset and upload URLs (`AssetSigner`, `PayloadSigner.make`): a random
//! 32-byte secret `asset-access-signing-key` in `userdata/secrets`, made on first use as
//! `ServerSecretStore.getOrCreateRandom` makes one, and HMAC-SHA256 signatures as unpadded
//! base64url.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tern_server_store::secrets;
use tern_server_wire::encoding::{base64url, base64url_encode};

const KEY_NAME: &str = "asset-access-signing-key";
const KEY_BYTES: usize = 32;

pub struct Signer {
    secrets_dir: PathBuf,
    /// Loaded on first use and kept, as upstream keeps it.
    key: Mutex<Option<aws_lc_rs::hmac::Key>>,
}

impl Signer {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            secrets_dir: secrets::dir(state_dir),
            key: Mutex::new(None),
        }
    }

    fn key(&self) -> io::Result<aws_lc_rs::hmac::Key> {
        let mut key = self.key.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(key) = key.as_ref() {
            return Ok(key.clone());
        }
        let secret = secrets::get_or_create(&self.secrets_dir, KEY_NAME, KEY_BYTES)?;
        let loaded = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &secret);
        *key = Some(loaded.clone());
        Ok(loaded)
    }

    pub fn sign(&self, payload: &str) -> io::Result<String> {
        let tag = aws_lc_rs::hmac::sign(&self.key()?, payload.as_bytes());
        Ok(base64url_encode(tag.as_ref()))
    }

    pub fn verify(&self, payload: &str, signature: &str) -> io::Result<bool> {
        let Some(tag) = base64url(signature) else {
            return Ok(false);
        };
        Ok(aws_lc_rs::hmac::verify(&self.key()?, payload.as_bytes(), &tag).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_survive_a_restart_and_reject_other_payloads() {
        let state = tempfile::tempdir().unwrap();
        let signer = Signer::new(state.path());
        let signature = signer.sign("payload").unwrap();
        let again = Signer::new(state.path());
        assert!(again.verify("payload", &signature).unwrap());
        assert!(!again.verify("payload2", &signature).unwrap());
        assert!(!again.verify("payload", "%%").unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(state.path().join("secrets/asset-access-signing-key.bin"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    /// The expected signature comes from Python's `hmac`. Were it to change, the addresses a
    /// version before signed would stop working.
    #[test]
    fn a_stored_key_signs_as_it_always_did() {
        let state = tempfile::tempdir().unwrap();
        let key: Vec<u8> = (0..32).collect();
        secrets::create(&secrets::dir(state.path()), KEY_NAME, &key).unwrap();
        let signer = Signer::new(state.path());
        let signature = "aAJREYRlDgc6C-GdUJKdbJUfBgvcpsQeA3848TwCWIE";
        assert_eq!(signer.sign("payload").unwrap(), signature);
        assert!(signer.verify("payload", signature).unwrap());
        let changed = signature.replacen('a', "b", 1);
        assert!(!signer.verify("payload", &changed).unwrap());
    }
}
