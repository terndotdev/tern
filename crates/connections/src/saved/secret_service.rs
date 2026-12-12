//! Saved connection tokens in the desktop's Secret Service collection.

use std::cell::OnceCell;
use std::future::Future;
use std::time::{Duration, Instant};

use oo7::dbus::{Collection, Error, Item, Service, ServiceError};

use super::{StoreError, TokenStore};

const SCHEMA: &str = "io.github.terndotdev.tern.saved-connection";
const TIMEOUT: Duration = Duration::from_secs(3);

/// One connection to the keyring for a saved-connections operation. A load
/// uses the same collection for all origins and tries to open it only once.
pub(super) struct SecretService {
    collection: OnceCell<Result<Collection, StoreError>>,
    deadline: Instant,
}

impl Default for SecretService {
    fn default() -> Self {
        Self {
            collection: OnceCell::new(),
            deadline: Instant::now() + TIMEOUT,
        }
    }
}

fn locked() -> StoreError {
    StoreError("The desktop keyring is locked. Unlock it and try again".into())
}

fn refused(error: Error) -> StoreError {
    // A service can supply arbitrary text in an error reply.
    match error {
        Error::Service(ServiceError::IsLocked(_)) => locked(),
        _ => StoreError("Linux Secret Service could not access the saved token".into()),
    }
}

async fn open() -> Result<Collection, StoreError> {
    let service = Service::encrypted().await.map_err(|_| {
        StoreError("Linux Secret Service is unavailable. Start your desktop keyring".into())
    })?;
    let collection = service
        .with_alias(Service::DEFAULT_COLLECTION)
        .await
        .map_err(refused)?
        .ok_or_else(|| StoreError("Create a default collection in your desktop keyring".into()))?;
    if collection.is_locked().await.map_err(refused)? {
        return Err(locked());
    }
    Ok(collection)
}

fn attributes(origin: &str) -> Result<[(&str, &str); 2], StoreError> {
    // Lookup attributes are public within the keyring. Only a bare server
    // origin belongs there, including when it came from an old settings file.
    let valid = url::Url::parse(origin).is_ok_and(|url| {
        matches!(url.scheme(), "ws" | "wss")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
    });
    if !valid {
        return Err(StoreError("The saved server address is invalid".into()));
    }
    Ok([(oo7::XDG_SCHEMA_ATTRIBUTE, SCHEMA), ("origin", origin)])
}

async fn find(
    collection: &Collection,
    attributes: &[(&str, &str); 2],
) -> Result<Option<Item>, StoreError> {
    if collection.is_locked().await.map_err(refused)? {
        return Err(locked());
    }
    let mut matches = collection.search_items(attributes).await.map_err(refused)?;
    if matches.len() > 1 {
        return Err(StoreError(
            "The desktop keyring has duplicate saved connection entries".into(),
        ));
    }
    let Some(item) = matches.pop() else {
        return Ok(None);
    };
    if item.is_locked().await.map_err(refused)? {
        return Err(locked());
    }
    Ok(Some(item))
}

impl SecretService {
    fn wait<T>(
        &self,
        operation: impl Future<Output = Result<T, StoreError>>,
    ) -> Result<T, StoreError> {
        let timed_out = || StoreError("Linux Secret Service did not respond".into());
        if Instant::now() >= self.deadline {
            return Err(timed_out());
        }
        futures_lite::future::block_on(futures_lite::future::race(operation, async {
            async_io::Timer::at(self.deadline).await;
            Err(timed_out())
        }))
    }

    fn collection(&self) -> Result<&Collection, StoreError> {
        self.collection
            .get_or_init(|| self.wait(open()))
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl TokenStore for SecretService {
    fn get(&self, origin: &str) -> Result<Option<String>, StoreError> {
        let attributes = attributes(origin)?;
        let collection = self.collection()?;
        self.wait(async {
            let Some(item) = find(collection, &attributes).await? else {
                return Ok(None);
            };
            let secret = item.secret().await.map_err(refused)?;
            let token = std::str::from_utf8(secret.as_bytes())
                .map_err(|_| StoreError("The desktop keyring entry is not a valid token".into()))?;
            if token.is_empty() {
                return Err(StoreError("The desktop keyring entry is empty".into()));
            }
            Ok(Some(token.to_owned()))
        })
    }

    fn set(&self, origin: &str, token: &str) -> Result<(), StoreError> {
        if token.is_empty() {
            return Err(StoreError("The server supplied an empty token".into()));
        }
        let attributes = attributes(origin)?;
        let collection = self.collection()?;
        self.wait(async {
            if let Some(item) = find(collection, &attributes).await? {
                item.set_secret(oo7::Secret::text(token))
                    .await
                    .map_err(refused)?;
            } else {
                collection
                    .create_item(
                        "tern saved connection",
                        &attributes,
                        oo7::Secret::text(token),
                        true,
                        None,
                    )
                    .await
                    .map_err(refused)?;
            }
            Ok(())
        })
    }

    fn delete(&self, origin: &str) -> Result<(), StoreError> {
        let attributes = attributes(origin)?;
        let collection = self.collection()?;
        self.wait(async {
            if let Some(item) = find(collection, &attributes).await? {
                item.delete(None).await.map_err(refused)?;
            }
            Ok(())
        })
    }
}
