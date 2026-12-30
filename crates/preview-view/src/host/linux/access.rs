//! WebKitGTK gives no requesting frame with a permission request. Only a
//! document with no other frame can safely use its own origin as the caller.

use std::cell::Cell;
use std::rc::Rc;

use gtk::{gio, prelude::*};
use tern_preview::access::{Access, Permission, Problem};
use tern_preview::host::{HostEvent, HostEvents};
use tern_preview::profiles::Profile;
use webkit6::{PermissionRequest, UserMediaPermissionRequest, WebView, prelude::*};

#[derive(Default)]
pub(super) struct Site {
    access: Access,
    profile: Option<Profile>,
    retried: Cell<bool>,
    generation: Cell<u64>,
}

impl Site {
    pub fn new(shows: super::Shows) -> Self {
        Self {
            access: shows.access(),
            profile: match shows {
                super::Shows::Tab(id) => Some(id),
                _ => None,
            },
            ..Self::default()
        }
    }
    fn available(&self) -> bool {
        self.profile.is_some_and(|id| !super::reset::blocked(id))
    }
    pub fn leave(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.access.leave();
    }

    pub fn commit(&self, url: &str) {
        self.leave();
        self.retried.set(false);
        self.access.commit(url);
    }

    pub fn permission(&self, events: &HostEvents, view: &WebView, request: &PermissionRequest) {
        let Some(kind) = permission(request).filter(|_| self.available()) else {
            request.deny();
            return;
        };
        let url = view.uri().unwrap_or_default();
        let request = request.clone();
        self.access.request(events, &url, kind, move |allow| {
            if allow {
                request.allow();
            } else {
                request.deny();
            }
        });
    }

    pub fn failed(
        self: &Rc<Self>,
        events: &HostEvents,
        view: &WebView,
        url: &str,
        tls: &gio::TlsCertificate,
        errors: gio::TlsCertificateFlags,
    ) {
        self.leave();
        let offer = problem(errors)
            .filter(|_| self.available())
            .and_then(|problem| {
                let certificate = self
                    .access
                    .leaf(url, problem, tls.certificate_pem()?.into())?;
                let uri = url::Url::parse(url).ok()?;
                let host = uri.host_str()?.to_owned();
                Some((certificate, host, view.network_session()?, self.profile?))
            });
        let failure = HostEvent::Failed {
            url: url.into(),
            failure: tern_preview::failure::Failure::Certificate,
        };
        let Some((certificate, host, session, profile)) = offer else {
            let _ = events.send(failure);
            return;
        };
        let generation = self.generation.get();
        let site = Rc::downgrade(self);
        let view = view.downgrade();
        let events = events.clone();
        let url = url.to_owned();
        let tls = tls.clone();
        gtk::glib::spawn_future_local(async move {
            let guard = super::isolation::Guard::prepare(&host, profile, &session).await;
            let (Some(view), Some(site)) = (view.upgrade(), site.upgrade()) else {
                return;
            };
            if site.generation.get() != generation
                || !site.available()
                || !certificate.matches(&url)
            {
                return;
            }
            let Some(guard) = guard else {
                let _ = events.send(failure);
                return;
            };
            let trust = move || {
                guard.keep();
                super::reset::trusting(profile);
                session.allow_tls_certificate_for_host(&tls, host.trim_matches(['[', ']']));
            };
            if certificate.trusted() && !site.retried.replace(true) {
                trust();
                view.load_uri(&url);
                return;
            }
            let _ = events.send(failure);
            site.access
                .certificate(&events, &url, certificate, move |allow| {
                    if allow {
                        trust();
                    }
                });
        });
    }
}

fn permission(request: &PermissionRequest) -> Option<Permission> {
    if request.is::<webkit6::GeolocationPermissionRequest>() {
        return Some(Permission::Location);
    }
    // Keep the 2.40 runtime floor. This type arrived in 2.42.
    if request.type_().name() == "WebKitClipboardPermissionRequest" {
        return Some(Permission::ReadClipboard);
    }
    let media = request.downcast_ref::<UserMediaPermissionRequest>()?;
    if webkit6::functions::user_media_permission_is_for_display_device(media) {
        return None;
    }
    match (media.is_for_video_device(), media.is_for_audio_device()) {
        (true, true) => Some(Permission::CameraAndMicrophone),
        (true, false) => Some(Permission::Camera),
        (false, true) => Some(Permission::Microphone),
        (false, false) => None,
    }
}

fn problem(flags: gio::TlsCertificateFlags) -> Option<Problem> {
    use gio::TlsCertificateFlags as Flags;
    if flags.is_empty()
        || !(Flags::UNKNOWN_CA | Flags::BAD_IDENTITY | Flags::EXPIRED).contains(flags)
    {
        None
    } else if flags.contains(Flags::BAD_IDENTITY) {
        Some(Problem::WrongName)
    } else if flags.contains(Flags::EXPIRED) {
        Some(Problem::Expired)
    } else {
        Some(Problem::Untrusted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gio::TlsCertificateFlags as Flags;

    #[test]
    fn revoked_and_unknown_errors_override_even_an_expired_or_self_signed_leaf() {
        for flags in [
            Flags::REVOKED,
            Flags::GENERIC_ERROR,
            Flags::INSECURE,
            Flags::NOT_ACTIVATED,
        ] {
            assert_eq!(problem(flags | Flags::EXPIRED | Flags::UNKNOWN_CA), None);
        }
        assert_eq!(problem(Flags::empty()), None);
        assert_eq!(problem(Flags::EXPIRED), Some(Problem::Expired));
        assert_eq!(problem(Flags::UNKNOWN_CA), Some(Problem::Untrusted));
        assert_eq!(problem(Flags::BAD_IDENTITY), Some(Problem::WrongName));
    }
}
