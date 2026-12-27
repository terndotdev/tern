//! Capture the compositor's current viewport, even while a script dialog
//! holds the page. No page script, desktop pixels or temporary file involved.

use tern_preview::host::Answer;
use webview2_com::CapturePreviewCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, ICoreWebView2,
};
use windows::Win32::System::Com::{IStream, STREAM_SEEK_END, STREAM_SEEK_SET};
use windows::Win32::UI::Shell::SHCreateMemStream;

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
