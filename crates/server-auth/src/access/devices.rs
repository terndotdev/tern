//! Paired devices: the sessions that pairing codes were traded for, which a person may look over
//! and revoke.
//!
//! The other sessions are no devices, so they are neither listed nor revoked here: the one of
//! tern's own app, which would cut off the app that asks, and the ones the server prints for
//! development.

use std::collections::HashSet;
use std::sync::PoisonError;

use rusqlite::OptionalExtension;
use rusqlite::types::Value as SqlValue;

use super::{Access, Error, iso, name, pairing};
use crate as auth;

/// The longest name a device is shown with, in characters.
const MAX_NAME: usize = 100;

/// A paired device. It holds nothing that opens a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub session_id: String,
    /// What it is called, on one line. The device may have chosen it.
    pub label: String,
    pub scopes: Vec<String>,
    /// These times are ISO 8601, as the row has them.
    pub issued_at: String,
    pub expires_at: String,
    /// When its first socket last opened, if one ever did.
    pub last_connected_at: Option<String>,
    /// Whether it has a socket open now.
    pub connected: bool,
}

/// How revoking a device ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revocation {
    Revoked,
    /// It was revoked before, or there is no such session.
    Gone,
    /// The session is no paired device's, and goes on.
    NotADevice,
}

impl Access {
    /// The devices that may still connect, the one paired last first.
    pub fn devices(&self, now_ms: i64) -> Result<Vec<Device>, Error> {
        let rows: Vec<Vec<SqlValue>> = self.db.snapshot(|transaction| {
            transaction
                .prepare(
                    "SELECT session_id, subject, scopes, method, client_label, \
                     client_ip_address, client_user_agent, client_device_type, client_os, \
                     client_browser, issued_at, expires_at, last_connected_at, revoked_at \
                     FROM auth_sessions \
                     WHERE subject = ?1 AND revoked_at IS NULL AND expires_at > ?2 \
                     ORDER BY issued_at DESC, session_id DESC",
                )?
                .query_map([pairing::SUBJECT, iso(now_ms).as_str()], |row| {
                    (0..14).map(|i| row.get(i)).collect()
                })?
                .collect::<Result<_, rusqlite::Error>>()
        })?;
        let connected: HashSet<String> = self
            .connected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        Ok(rows
            .iter()
            .filter_map(|columns| {
                let device = read(columns, &connected);
                if device.is_none() {
                    // Its credential is refused for the same reason.
                    tracing::warn!("a paired device's row could not be read");
                }
                device
            })
            .collect())
    }

    /// Revokes a paired device's session, which closes its connections at once.
    pub fn revoke_device(&self, session_id: &str, now_ms: i64) -> Result<Revocation, Error> {
        // A session's subject never changes, so it still holds when the session is revoked.
        let subject: Option<String> = self.db.snapshot(|transaction| {
            transaction
                .query_row(
                    "SELECT subject FROM auth_sessions WHERE session_id = ?1",
                    [session_id],
                    |row| row.get(0),
                )
                .optional()
        })?;
        Ok(match subject.as_deref() {
            None => Revocation::Gone,
            Some(pairing::SUBJECT) if self.revoke(session_id, now_ms)? => Revocation::Revoked,
            Some(pairing::SUBJECT) => Revocation::Gone,
            Some(_) => Revocation::NotADevice,
        })
    }
}

fn read(columns: &[SqlValue], connected: &HashSet<String>) -> Option<Device> {
    let session = auth::decode_row(columns)?;
    let text = |i: usize| match columns.get(i)? {
        SqlValue::Text(text) => Some(text.clone()),
        _ => None,
    };
    let shown = |i: usize| text(i).and_then(|text| one_line(&text));
    let session_id = text(0)?;
    Some(Device {
        label: name(shown(4), shown(9), shown(8)),
        scopes: session.scopes,
        issued_at: text(10)?,
        expires_at: text(11)?,
        last_connected_at: text(12),
        connected: connected.contains(&session_id),
        session_id,
    })
}

/// Text from another computer as one short line that shows all it says: without line breaks and
/// control characters, and without the ones that turn the direction of the text around it. `None`
/// when nothing is left.
fn one_line(text: &str) -> Option<String> {
    let turns = |letter: &char| {
        matches!(
            letter,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
    };
    let plain: String = text
        .chars()
        .filter(|letter| !turns(letter))
        .map(|letter| if letter.is_control() { ' ' } else { letter })
        .collect();
    let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then(|| line.chars().take(MAX_NAME).collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::{Client, Issue, Issued};
    use super::*;
    use tern_server_store::db::Database;

    fn access() -> (tempfile::TempDir, Arc<Access>) {
        let state = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open(state.path()).unwrap());
        let access = Access::new(db, state.path());
        (state, access)
    }

    fn pair(access: &Access, label: Option<&str>, ttl_ms: i64, now_ms: i64) -> Issued {
        let client = Client {
            label: label.map(str::to_owned),
            browser: Some("Safari".into()),
            os: Some("iOS".into()),
            ..Client::default()
        };
        access
            .issue(
                &Issue {
                    subject: pairing::SUBJECT,
                    scopes: &["orchestration:read".to_owned()],
                    method: "bearer-access-token",
                    ttl_ms,
                    renewal_window_ms: None,
                    proof_key: None,
                    client: &client,
                },
                now_ms,
            )
            .unwrap()
    }

    #[test]
    fn only_paired_devices_that_may_still_connect_are_listed() {
        let (_state, access) = access();
        access.issue_app_session(1).unwrap();
        access.issue_cli_session("dev", 1).unwrap();
        let expired = pair(&access, Some("old"), 10, 1);
        let revoked = pair(&access, Some("lost"), 1_000, 1);
        access.revoke(&revoked.session_id, 2).unwrap();
        let phone = pair(&access, Some("phone"), 1_000, 1);
        let tablet = pair(&access, None, 1_000, 2);
        access.mark_connected(&phone.session_id, 3);

        assert_eq!(access.devices(5).unwrap().len(), 3);
        let devices = access.devices(20).unwrap();
        assert!(devices.iter().all(|it| it.session_id != expired.session_id));
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].session_id, tablet.session_id);
        assert_eq!(devices[0].label, "Safari on iOS");
        assert_eq!(devices[0].last_connected_at, None);
        assert!(!devices[0].connected);
        assert_eq!(
            devices[1],
            Device {
                session_id: phone.session_id.clone(),
                label: "phone".into(),
                scopes: vec!["orchestration:read".into()],
                issued_at: iso(1),
                expires_at: iso(1_001),
                last_connected_at: Some(iso(3)),
                connected: true,
            }
        );
        access.mark_disconnected(&phone.session_id);
        assert!(!access.devices(20).unwrap()[1].connected);
    }

    #[test]
    fn a_device_is_revoked_once_and_other_sessions_are_not() {
        let (_state, access) = access();
        let app = access.issue_app_session(1).unwrap();
        let cli = access.issue_cli_session("dev", 1).unwrap();
        for other in [&app, &cli] {
            let revoked = access.revoke_device(&other.session_id, 2).unwrap();
            assert_eq!(revoked, Revocation::NotADevice);
            assert!(access.is_live(&other.session_id, 2));
        }
        let phone = pair(&access, None, 1_000, 1);
        // Two clients ask at once: both find the device gone, and one of them did it.
        let mut both = std::thread::scope(|scope| {
            let ask = || access.revoke_device(&phone.session_id, 2).unwrap();
            let (first, second) = (scope.spawn(ask), scope.spawn(ask));
            [first.join().unwrap(), second.join().unwrap()]
        });
        both.sort_by_key(|end| *end == Revocation::Gone);
        assert_eq!(both, [Revocation::Revoked, Revocation::Gone]);
        assert!(!access.is_live(&phone.session_id, 2));
        assert_eq!(
            access.revoke_device("unknown", 2).unwrap(),
            Revocation::Gone
        );
        // One that expired since it was listed is revoked all the same.
        let expired = pair(&access, None, 10, 1);
        assert!(!access.is_live(&expired.session_id, 20));
        assert_eq!(
            access.revoke_device(&expired.session_id, 20).unwrap(),
            Revocation::Revoked
        );
    }

    #[test]
    fn a_name_from_another_computer_stays_one_plain_line() {
        assert_eq!(
            one_line(" My\nphone\u{0}\t2 ").as_deref(),
            Some("My phone 2")
        );
        assert_eq!(one_line("\u{202e}enohp\u{2069}").as_deref(), Some("enohp"));
        assert_eq!(one_line("\u{200f}\n"), None);
        let long = "가".repeat(MAX_NAME + 1);
        assert_eq!(one_line(&long).unwrap().chars().count(), MAX_NAME);
    }
}
