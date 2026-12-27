//! Windows exposes a ready queue and system-wide low/high memory events.

use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Memory::{
    CreateMemoryResourceNotification, HighMemoryResourceNotification,
    LowMemoryResourceNotification, MEMORY_RESOURCE_NOTIFICATION_TYPE,
    QueryMemoryResourceNotification,
};
use windows_sys::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_RAW_COUNTER, PdhAddEnglishCounterW,
    PdhCloseQuery, PdhCollectQueryData, PdhGetRawCounterValue, PdhOpenQueryW,
};
use windows_sys::core::w;

use super::super::Snapshot;

pub(super) fn snapshot() -> Snapshot {
    Snapshot::windows(
        memory_event(LowMemoryResourceNotification),
        memory_event(HighMemoryResourceNotification),
        queue_length(),
        std::thread::available_parallelism().ok(),
    )
}

fn memory_event(kind: MEMORY_RESOURCE_NOTIFICATION_TYPE) -> Option<bool> {
    // SAFETY: The notification handle belongs to this call. Query writes to a
    // live BOOL and returns synchronously before we close the handle.
    #[allow(unsafe_code)]
    unsafe {
        let event = CreateMemoryResourceNotification(kind);
        if event.is_null() {
            return None;
        }
        let mut state = 0;
        let ok = QueryMemoryResourceNotification(event, &mut state);
        CloseHandle(event);
        (ok != 0).then_some(state != 0)
    }
}

fn queue_length() -> Option<u64> {
    // SAFETY: PDH borrows a static terminated path and writes to live outputs.
    // Only use a counter after its query has created it. Closing the query also
    // frees the counter, including on a failed collection or read.
    #[allow(unsafe_code)]
    unsafe {
        let mut query = null_mut();
        if PdhOpenQueryW(null(), 0, &mut query) != 0 {
            return None;
        }
        let mut counter = null_mut();
        let mut raw = PDH_RAW_COUNTER::default();
        let path = w!(r"\System\Processor Queue Length");
        let ok = PdhAddEnglishCounterW(query, path, 0, &mut counter) == 0
            && PdhCollectQueryData(query) == 0
            && PdhGetRawCounterValue(counter, null_mut(), &mut raw) == 0
            && matches!(raw.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA);
        PdhCloseQuery(query);
        ok.then_some(raw.FirstValue)?.try_into().ok()
    }
}
