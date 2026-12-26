//! The Secret Service collection and attributes used by zalando/go-keyring.
use oo7::dbus::api::Service;
use oo7::zbus::{
    Address, address::transport::Transport, connection::Builder, zvariant::OwnedObjectPath,
};
use oo7::{Key, crypto};

pub(super) async fn read() -> Option<String> {
    read_from(Address::session().ok()?).await
}

async fn read_from(address: Address) -> Option<String> {
    if !matches!(address.transport(), Transport::Unix(_)) {
        return None;
    }
    let bus = Builder::address(address).ok()?.build().await.ok()?;
    let service = Service::new(&bus).await.ok()?;
    let login = "/org/freedesktop/secrets/collection/login";
    let all = service.collections().await.ok()?;
    let collection = match all.into_iter().find(|c| c.inner().path().as_str() == login) {
        Some(login) => login,
        None => service.read_alias("default").await.ok()??,
    };
    if collection.is_locked().await.ok()? {
        return None;
    }
    // Only an absent Unified entry permits using an older sign-in.
    let attrs = |username| [("service", "gemini"), ("username", username)];
    let unified = attrs("antigravity-unified");
    let mut items = collection.search_items(&unified).await.ok()?;
    if items.is_empty() {
        items = collection.search_items(&attrs("antigravity")).await.ok()?;
    }
    let [item] = items.as_slice() else {
        return None;
    };
    if item.is_locked().await.ok()? {
        return None;
    }

    // go-keyring sends "text/plain; charset=utf-8", which oo7's ContentType rejects.
    // Keep the encrypted session, but decode the MIME field as a string.
    let private = Key::generate_private_key().ok()?;
    let public = Key::generate_public_key(&private).ok()?;
    let (peer, session) = service.open_session(Some(public)).await.ok()?;
    let peer = peer?;
    if peer.as_ref().is_empty() || peer.as_ref().len() > 128 {
        return None;
    }
    let key = Key::generate_aes_key(&private, &peer).ok()?;
    let (path, iv, data, _mime): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) =
        item.inner().call("GetSecret", &session).await.ok()?;
    if path.as_str() != session.inner().path().as_str()
        || iv.len() != 16
        || data.len() as u64 > super::OUTPUT_LIMIT
    {
        return None;
    }
    let raw = crypto::decrypt(data, &key, iv).ok()?;
    std::str::from_utf8(&raw).ok().map(str::to_owned)
}

#[cfg(test)]
#[path = "linux_tests.rs"]
mod tests;
