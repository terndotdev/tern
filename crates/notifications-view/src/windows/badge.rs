//! A taskbar overlay attached to the main HWND. Explorer asks for the
//! current icon again when it recreates the taskbar button.

#![allow(unsafe_code)] // The subclass and icon APIs use the main HWND on its UI thread.

use std::cell::Cell;

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, HICON, LR_DEFAULTCOLOR, RegisterWindowMessageW,
    WM_NCDESTROY,
};
use windows::core::{HSTRING, PCWSTR, w};

const SUBCLASS: usize = 1;

#[derive(Clone, Copy)]
struct Target {
    hwnd: HWND,
    created: u32,
    ready: bool,
    count: usize,
}

thread_local! {
    static TARGET: Cell<Option<Target>> = const { Cell::new(None) };
}

pub(crate) fn attach(window: &Window) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    // SAFETY: This is GPUI's main window on this thread. The subclass owns
    // no pointer data; it removes itself on WM_NCDESTROY.
    let created = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) };
    if created == 0 {
        return;
    }
    TARGET.with(|target| {
        if target.get().is_none()
            && unsafe { SetWindowSubclass(hwnd, Some(on_message), SUBCLASS, 0) }.as_bool()
        {
            target.set(Some(Target {
                hwnd,
                created,
                ready: false,
                count: 0,
            }));
        }
    });
}

pub(super) fn update(count: usize) {
    let current = TARGET.with(|target| {
        let mut current = target.get()?;
        current.count = count;
        target.set(Some(current));
        current.ready.then_some(current)
    });
    if let Some(current) = current {
        let _ = super::checked("set taskbar overlay", paint(current));
    }
}

unsafe extern "system" fn on_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    let current = TARGET.with(|target| {
        let mut current = target.get().filter(|current| current.hwnd == hwnd)?;
        if message == WM_NCDESTROY {
            target.set(None);
        } else if message == current.created {
            current.ready = true;
            target.set(Some(current));
            return Some(current);
        }
        None
    });
    if let Some(current) = current {
        let _ = super::checked("set taskbar overlay", paint(current));
    }
    // SAFETY: The window calls the subclass on its own thread; forward the
    // original values after revoking the subclass if the HWND is dying.
    unsafe {
        if message == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(on_message), SUBCLASS);
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

fn paint(target: Target) -> windows::core::Result<()> {
    // SAFETY: TaskbarButtonCreated has arrived on this live window. Shell
    // copies an overlay icon during the call, so the original can be freed.
    unsafe {
        let taskbar: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
        taskbar.HrInit()?;
        if target.count == 0 {
            return taskbar.SetOverlayIcon(target.hwnd, HICON::default(), PCWSTR::null());
        }
        let image = icon_resource(target.count);
        let icon = CreateIconFromResourceEx(&image, true, 0x0003_0000, 16, 16, LR_DEFAULTCOLOR)?;
        let label = HSTRING::from(target.count.to_string());
        let result = taskbar.SetOverlayIcon(target.hwnd, icon, &label);
        let _ = DestroyIcon(icon);
        result
    }
}

const DIGITS: [[u8; 5]; 11] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
    [0, 2, 7, 2, 0],
];

fn icon_resource(count: usize) -> Vec<u8> {
    const SIDE: usize = 16;
    let text = if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    };
    let width = text.len() * 4 - 1;
    let start = (SIDE - width) / 2;
    let mut bgra = [0_u8; SIDE * SIDE * 4];
    let mut mask = [0xff_u8; SIDE * 4];
    let mut pixel = |x: usize, y: usize, color: [u8; 4]| {
        let row = SIDE - 1 - y;
        let offset = (row * SIDE + x) * 4;
        bgra[offset..offset + 4].copy_from_slice(&color);
        mask[row * 4 + x / 8] &= !(0x80 >> (x % 8));
    };
    for y in 1..SIDE - 1 {
        for x in 1..SIDE - 1 {
            if (2 * x as isize - 15).pow(2) + (2 * y as isize - 15).pow(2) <= 14 * 14 {
                pixel(x, y, [63, 25, 161, 255]);
            }
        }
    }
    for (index, digit) in text.bytes().enumerate() {
        let glyph = DIGITS[if digit == b'+' {
            10
        } else {
            usize::from(digit - b'0')
        }];
        for (y, row) in glyph.into_iter().enumerate() {
            for x in 0..3 {
                if row & (4 >> x) != 0 {
                    pixel(start + index * 4 + x, 5 + y, [255; 4]);
                }
            }
        }
    }

    // BITMAPINFOHEADER, bottom-up 32-bit color, then DWORD-aligned mask.
    let mut resource = vec![0; 40];
    resource[0..4].copy_from_slice(&40_u32.to_le_bytes());
    resource[4..8].copy_from_slice(&(SIDE as u32).to_le_bytes());
    resource[8..12].copy_from_slice(&(2 * SIDE as u32).to_le_bytes());
    resource[12..14].copy_from_slice(&1_u16.to_le_bytes());
    resource[14..16].copy_from_slice(&32_u16.to_le_bytes());
    resource.extend(bgra);
    resource.extend(mask);
    resource
}
