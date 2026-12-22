//! Removing a managed Google account is an explicit operation. A legacy
//! settings-only removal must never delete a directory or sign anybody out.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_wire::encoding::sha256_hex;

use super::{Settings, UpdateInput, read, shadows};

fn failure(detail: &str) -> Value {
    json!({"_tag":"ServerSettingsError","operation":"remove-google","detail":detail, "cause":detail})
}

fn changed() -> Value {
    failure("The Google account changed. Check its settings and try again.")
}

#[derive(PartialEq)]
struct Profile {
    path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(not(unix))]
    identity: std::time::SystemTime,
}

impl Profile {
    fn read(path: PathBuf) -> Result<Self, Value> {
        let metadata = path.symlink_metadata().map_err(|_| changed())?;
        if !metadata.is_dir() {
            return Err(changed());
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            path,
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino()),
            #[cfg(not(unix))]
            identity: metadata.created().map_err(|_| changed())?,
        })
    }

    fn has_store(&self) -> Result<bool, Value> {
        let acp = self.path.join("antigravity-acp");
        match acp.symlink_metadata() {
            Ok(meta) if meta.is_dir() => (),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            _ => return Err(changed()),
        }
        let mut present = false;
        for name in [
            "antigravity-oauth-token",
            "antigravity-oauth-token-unified",
            "antigravity-oauth-token-unified-session",
        ] {
            match acp.join(name).symlink_metadata() {
                Ok(meta) if meta.is_file() => present = true,
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                _ => return Err(changed()),
            }
        }
        Ok(present)
    }

    fn retire(self) -> Result<(PathBuf, PathBuf), Value> {
        if self.has_store()? {
            return Err(failure(
                "Google sign-out could not be verified. The profile was kept.",
            ));
        }
        // Never recursively delete a directory a new instance can start using.
        let retired = self
            .path
            .with_file_name(format!(".removed-{}", uuid::Uuid::new_v4()));
        fs::rename(&self.path, &retired)
            .map_err(|_| failure("Could not retire this Google profile. The instance was kept."))?;
        // Check the directory that actually moved, including a last-minute
        // replacement between the initial inspection and rename.
        let moved = Self::read(retired.clone());
        if !moved.is_ok_and(|m| m.identity == self.identity && matches!(m.has_store(), Ok(false))) {
            restore(&retired, &self.path)?;
            return Err(changed());
        }
        Ok((self.path, retired))
    }
}

fn restore(retired: &std::path::Path, profile: &std::path::Path) -> Result<(), Value> {
    if matches!(profile.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
        && fs::rename(retired, profile).is_ok()
    {
        return Ok(());
    }
    Err(failure(
        "Could not restore the Google profile. Its files were preserved.",
    ))
}

impl Settings {
    /// Validate the on-disk row, not a path or configuration supplied by the client.
    fn google_profile(&self, id: &str, expected: &Value) -> Result<Option<Profile>, Value> {
        let file = read(&self.path).map_err(|_| changed())?;
        let settings = self.file_settings(&file);
        let mut entry = settings["providerInstances"][id].clone();
        self.apply_provider_defaults(&mut entry);
        if id.is_empty()
            || id == "antigravity"
            || shadows::reserved(id)
            || entry["driver"] != "antigravity"
            || entry["config"]
                .get("setupMode")
                .is_some_and(|mode| mode != "managed")
            || entry["config"]["authMethod"]
                .as_str()
                .unwrap_or("oauth-personal")
                != "oauth-personal"
            || self.for_client(&settings)["providerInstances"][id] != *expected
        {
            return Err(changed());
        }
        let mut path = self.path.parent().ok_or_else(changed)?.to_owned();
        for component in ["providers", "antigravity", &sha256_hex(id.as_bytes())] {
            path.push(component);
            match path.symlink_metadata() {
                Ok(meta) if meta.is_dir() => (),
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                _ => return Err(changed()),
            }
        }
        Profile::read(path).map(Some)
    }

    /// Serialize with settings writes. Never hold the synchronous commit lock
    /// across the external sign-out. A file edit during logout invalidates the removal.
    pub async fn remove_managed_google<F: Future<Output = Result<(), Value>> + Send>(
        self: &Arc<Self>,
        id: &str,
        expected: Value,
        sign_out: impl FnOnce(bool) -> F + Send,
    ) -> Result<Value, Value> {
        let _writing = self.writing.lock().await;
        let settings = self.clone();
        let id = id.to_owned();
        let (id, expected, before, signed_in) = tokio::task::spawn_blocking(move || {
            let before = settings.google_profile(&id, &expected)?;
            let signed_in = before
                .as_ref()
                .map(Profile::has_store)
                .transpose()?
                .unwrap_or(false);
            Ok::<_, Value>((id, expected, before, signed_in))
        })
        .await
        .map_err(|_| changed())??;
        sign_out(signed_in).await?;
        let settings = self.clone();
        tokio::task::spawn_blocking(move || settings.finish_google_removal(id, expected, before))
            .await
            .map_err(|_| changed())?
    }

    fn finish_google_removal(
        &self,
        id: String,
        expected: Value,
        before: Option<Profile>,
    ) -> Result<Value, Value> {
        let commit = self.lock_commit()?;
        let profile = self.google_profile(&id, &expected)?;
        if profile != before {
            return Err(changed());
        }
        let retired = profile.map(Profile::retire).transpose()?;
        let input = UpdateInput {
            patch: Default::default(),
            provider_instance_mutation: Some(super::Mutation::Remove { instance_id: id }),
        };
        let result = self.update_locked(input, None);
        drop(commit);
        if let Some((profile, retired)) = retired {
            if result.is_err() {
                restore(&retired, &profile)?;
            } else {
                fs::remove_dir_all(retired).map_err(|_| {
                    failure(
                        "The Google account was removed, but some signed-out profile files remain.",
                    )
                })?;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "antigravity_work";

    fn fixture() -> (tempfile::TempDir, Arc<Settings>, Value, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let row = json!({"driver":"antigravity","enabled":true,"config":{"setupMode":"managed"}});
        fs::write(
            &file,
            json!({"providerInstances":{(ID):row,"other":row}}).to_string(),
        )
        .unwrap();
        let store = Settings::open(file);
        let expected = store.for_client(&store.current())["providerInstances"][ID].clone();
        let profile = dir
            .path()
            .join("providers/antigravity")
            .join(sha256_hex(ID.as_bytes()));
        fs::create_dir_all(profile.join("antigravity-acp")).unwrap();
        (dir, store, expected, profile)
    }

    #[tokio::test]
    async fn failed_or_unverified_sign_out_preserves_the_instance_and_profile() {
        let (_dir, store, expected, profile) = fixture();
        let token = profile.join("antigravity-acp/antigravity-oauth-token");
        fs::write(&token, "fake").unwrap();
        let error = store
            .remove_managed_google(ID, expected.clone(), |present| async move {
                assert!(present);
                Err(json!("sign-out failed"))
            })
            .await
            .unwrap_err();
        assert_eq!(error, "sign-out failed");
        fs::write(&token, "").unwrap();
        assert!(
            store
                .remove_managed_google(ID, expected.clone(), |_| async { Ok(()) })
                .await
                .is_err()
        );
        assert!(token.exists());
        assert_eq!(store.current()["providerInstances"][ID], expected);
        let other = profile.with_file_name(sha256_hex(b"other"));
        fs::create_dir(&other).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, profile.join("linked-config")).unwrap();
        let after = store
            .remove_managed_google(ID, expected, |present| async move {
                assert!(present);
                fs::remove_file(token).unwrap();
                Ok(())
            })
            .await
            .unwrap();
        assert!(after["providerInstances"].get(ID).is_none());
        assert!(after["providerInstances"]["other"].is_object());
        assert!(!profile.exists());
        assert!(other.is_dir());
    }

    #[tokio::test]
    async fn changed_or_replaced_profiles_are_not_removed() {
        let (_dir, store, expected, profile) = fixture();
        for (id, row) in [("antigravity", expected.clone()), (ID, json!({}))] {
            assert!(
                store
                    .remove_managed_google(id, row, |_| async { panic!("must not log out") })
                    .await
                    .is_err()
            );
        }
        let retired = profile.with_file_name("old");
        let result = store
            .remove_managed_google(ID, expected, |present| {
                assert!(!present);
                async {
                    fs::rename(&profile, &retired).unwrap();
                    fs::create_dir(&profile).unwrap();
                    Ok(())
                }
            })
            .await;
        assert!(result.is_err());
        assert!(profile.is_dir() && retired.is_dir());
        assert!(store.current()["providerInstances"][ID].is_object());
    }

    #[tokio::test]
    async fn never_signed_in_needs_no_installed_runtime() {
        let (_dir, store, expected, profile) = fixture();
        fs::remove_dir_all(&profile).unwrap();
        store
            .remove_managed_google(ID, expected, |present| async move {
                assert!(!present);
                Ok(())
            })
            .await
            .unwrap();
        assert!(store.current()["providerInstances"].get(ID).is_none());
        assert!(!profile.exists());
    }
}
