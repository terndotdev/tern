//! Keep a child visible around a script dialog and any menu above it.
//! For a menu alone, capture only the WebView2 viewport.

use std::cell::Cell;

use tern_preview::host::{Answer, Frame};
use webview2_com::CapturePreviewCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, ICoreWebView2,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, RGN_DIFF, RGN_ERROR, SetWindowRgn,
};
use windows::Win32::System::Com::{IStream, STREAM_SEEK_END, STREAM_SEEK_SET};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::SHCreateMemStream;

/// The region belongs to the Wry child, in device pixels. Do not replace
/// it on each blink of the prompt's caret.
#[derive(Default)]
pub(super) struct Clip(Cell<Option<Region>>);

#[derive(Clone, Copy, PartialEq)]
struct Region {
    width: i32,
    height: i32,
    card: [i32; 4],
    menu: Option<[i32; 4]>,
    diameter: i32,
}

impl Clip {
    pub(super) fn clear(&self, hwnd: HWND) {
        // SAFETY: Wry owns the child on this thread. Windows frees its region.
        if self.0.get().is_some() && unsafe { SetWindowRgn(hwnd, None, true) } != 0 {
            self.0.set(None);
        }
    }

    pub(super) fn apply(
        &self,
        hwnd: HWND,
        page: Frame,
        card: Frame,
        radius: f32,
        menu: Option<Frame>,
    ) -> bool {
        // SAFETY: Wry owns this live child on the calling UI thread.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 || card.is_empty() {
            return false;
        }
        // Wry rounds the origin and size independently at fractional DPI.
        let px = |value: f32| (f64::from(value) * f64::from(dpi) / 96.).round() as i32;
        let rect = |bounds: Frame| {
            [
                px(bounds.x) - px(page.x),
                px(bounds.y) - px(page.y),
                px(bounds.x + bounds.width) - px(page.x),
                px(bounds.y + bounds.height) - px(page.y),
            ]
        };
        let region = Region {
            width: px(page.width),
            height: px(page.height),
            card: rect(card),
            menu: menu.map(rect),
            diameter: px(2. * radius),
        };
        if self.0.get() == Some(region) {
            return true;
        }
        // SAFETY: Windows takes the result only if SetWindowRgn succeeds.
        // The temporary regions are always ours to free.
        unsafe {
            let visible = CreateRectRgn(0, 0, region.width, region.height);
            if visible.is_invalid() {
                return false;
            }
            let ready = std::iter::once(region.card).chain(region.menu).all(
                |[left, top, right, bottom]| {
                    let hole = CreateRoundRectRgn(
                        left,
                        top,
                        right + 1,
                        bottom + 1,
                        region.diameter,
                        region.diameter,
                    );
                    if hole.is_invalid() {
                        return false;
                    }
                    let result = CombineRgn(Some(visible), Some(visible), Some(hole), RGN_DIFF);
                    let _ = DeleteObject(hole.into());
                    result != RGN_ERROR
                },
            );
            if !ready || SetWindowRgn(hwnd, Some(visible), true) == 0 {
                let _ = DeleteObject(visible.into());
                return false;
            }
        }
        self.0.set(Some(region));
        true
    }
}

pub(super) fn capture(page: &ICoreWebView2, answer: Answer<Vec<u8>>) {
    // SAFETY: The stream owns its storage. WebView2 retains the handler
    // and the handler holds the stream until the UI-thread callback.
    let Some(stream) = (unsafe { SHCreateMemStream(None) }) else {
        return;
    };
    let output = stream.clone();
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
        if !answer.is_closed() {
            let png = result
                .map_err(|e| e.to_string())
                .and_then(|()| read(&output));
            let _ = answer.send(png);
        }
        Ok(())
    }));
    // An immediate error drops the handler and closes the receiver. The
    // panel falls back to hiding the child, just as on a failed callback.
    // SAFETY: The page, stream and callback belong to this UI thread.
    let _ = unsafe {
        page.CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            &handler,
        )
    };
}

fn read(stream: &IStream) -> Result<Vec<u8>, String> {
    let mut len = 0;
    // SAFETY: The stream has finished writing. Both seeks take only local
    // outputs, and Read has exactly as many writable bytes as requested.
    unsafe {
        stream
            .Seek(0, STREAM_SEEK_END, Some(&mut len))
            .map_err(|e| e.to_string())?;
        if len == 0 || len > 64 * 1024 * 1024 {
            return Err("The page returned an invalid picture size.".into());
        }
        stream
            .Seek(0, STREAM_SEEK_SET, None)
            .map_err(|e| e.to_string())?;
        let mut bytes = vec![0u8; len as usize];
        let mut read = 0;
        stream
            .Read(bytes.as_mut_ptr().cast(), len as u32, Some(&mut read))
            .ok()
            .map_err(|e| e.to_string())?;
        if u64::from(read) != len {
            return Err("The page returned an incomplete picture.".into());
        }
        Ok(bytes)
    }
}
