//! WebView2 reports a failed navigation *before* the certificate event,
//! which also fires for subresources. Only a matching main load gets a button.

use std::cell::RefCell;
use std::rc::Rc;

use tern_preview::access::{Access, Permission, Problem};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CoTaskMemPWSTR, PermissionRequestedEventHandler, ServerCertificateErrorDetectedEventHandler,
};
use windows::core::Interface as _;

use super::State;

#[derive(Default)]
pub(super) struct Site {
    pub access: Access,
    pub failed: RefCell<Option<(u64, String)>>,
}

impl Site {
    pub fn leave(&self) {
        self.failed.take();
        self.access.leave();
    }
}

pub(super) fn connect(page: &ICoreWebView2, state: &Rc<State>) -> webview2_com::Result<()> {
    let permissions = state.clone();
    let tls = state.clone();
    // SAFETY: the view owns the handlers on this thread. The permission
    // deferral keeps its arguments alive until exactly one completion.
    unsafe {
        page.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let Ok(profile) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() else {
                    return args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                };
                args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                profile.SetSavesInProfile(false)?;
                if permissions.inline.is_some() {
                    return Ok(());
                }
                let mut kind = Default::default();
                args.PermissionKind(&mut kind)?;
                let permission = match kind {
                    COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => Permission::Location,
                    COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ => Permission::ReadClipboard,
                    COREWEBVIEW2_PERMISSION_KIND_CAMERA => Permission::Camera,
                    COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => Permission::Microphone,
                    _ => return Ok(()),
                };
                let mut url = Default::default();
                args.Uri(&mut url)?;
                let url = CoTaskMemPWSTR::from(url).to_string();
                let pending = args.GetDeferral()?;
                permissions.site.access.request(
                    &permissions.events,
                    &url,
                    permission,
                    move |allow| {
                        if allow {
                            let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW);
                        }
                        let _ = pending.Complete();
                    },
                );
                Ok(())
            })),
            &mut 0,
        )?;
        page.cast::<ICoreWebView2_14>()?
            .add_ServerCertificateErrorDetected(
                &ServerCertificateErrorDetectedEventHandler::create(Box::new(move |page, args| {
                    let Some(args) = args else { return Ok(()) };
                    args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)?;
                    if tls.inline.is_some() {
                        return Ok(());
                    }
                    let mut status = Default::default();
                    args.ErrorStatus(&mut status)?;
                    let problem = match status {
                        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT => {
                            Problem::WrongName
                        }
                        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED => Problem::Expired,
                        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID => Problem::Untrusted,
                        // Including CERTIFICATE_REVOKED, even for a known leaf.
                        _ => return Ok(()),
                    };
                    let mut url = Default::default();
                    args.RequestUri(&mut url)?;
                    let url = CoTaskMemPWSTR::from(url).to_string();
                    let mut pem = Default::default();
                    args.ServerCertificate()?.ToPemEncoding(&mut pem)?;
                    let Some(certificate) =
                        tls.site
                            .access
                            .leaf(&url, problem, CoTaskMemPWSTR::from(pem).to_string())
                    else {
                        return Ok(());
                    };
                    let main = tls
                        .site
                        .failed
                        .borrow()
                        .as_ref()
                        .is_some_and(|(_, failed)| *failed == url);
                    if certificate.trusted() {
                        args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW)?;
                        if main
                            && let Some((id, requested)) = tls.site.failed.take()
                            && let Some(page) = page
                        {
                            tls.loading.set(Some(id));
                            tls.requested.replace(Some(requested));
                            tls.report(&page, None);
                        }
                    } else if main {
                        tls.site.failed.take();
                        tls.site
                            .access
                            .certificate(&tls.events, &url, certificate, |_| {});
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
    }
    Ok(())
}

/// Called on the same controller that cleared the site's cookies. Keep it
/// alive until WebView2 has actually dropped its environment-wide exceptions.
pub(super) async fn clear_certificate_actions(page: &ICoreWebView2) -> bool {
    use webview2_com::ClearServerCertificateErrorActionsCompletedHandler;
    let Ok(tls) = page.cast::<ICoreWebView2_14>() else {
        return false;
    };
    let (done, result) = tokio::sync::oneshot::channel();
    let finished =
        ClearServerCertificateErrorActionsCompletedHandler::create(Box::new(move |status| {
            let _ = done.send(status.is_ok());
            Ok(())
        }));
    // SAFETY: the controller stays on the UI thread and retains the callback
    // until completion. Dropping a cancelled receiver is harmless.
    unsafe { tls.ClearServerCertificateErrorActions(&finished) }.is_ok()
        && result.await.unwrap_or(false)
}
