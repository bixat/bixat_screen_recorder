//! `exclude_this_app`: hide this process's windows from screen capture with
//! `WDA_EXCLUDEFROMCAPTURE` (Windows 10 2004+) while recording.

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, SetWindowDisplayAffinity,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
};

/// The windows that were excluded; [`Excluded::restore`] (or drop) puts
/// them back. Handles are stored as integers so this can cross threads.
pub(crate) struct Excluded {
    windows: Vec<isize>,
}

/// Visible top-level windows of this process.
fn own_windows() -> Vec<HWND> {
    struct Search {
        pid: u32,
        found: Vec<HWND>,
    }

    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `&mut Search` passed below, alive for the
        // duration of EnumWindows.
        let search = unsafe { &mut *(data.0 as *mut Search) };
        let mut pid = 0u32;
        // SAFETY: `hwnd` comes from EnumWindows; `pid` is writable.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        // SAFETY: as above.
        if pid == search.pid && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            search.found.push(hwnd);
        }
        true.into()
    }

    let mut search = Search {
        // SAFETY: no preconditions.
        pid: unsafe { GetCurrentProcessId() },
        found: Vec::new(),
    };
    // SAFETY: the callback only runs during this call and only touches
    // `search`.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize));
    }
    search.found
}

pub(crate) fn exclude_own_windows() -> Excluded {
    let windows = own_windows()
        .into_iter()
        .filter(|&hwnd| {
            // SAFETY: `hwnd` is a window of this process.
            unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.is_ok()
        })
        .map(|hwnd| hwnd.0 as isize)
        .collect();
    Excluded { windows }
}

impl Excluded {
    pub(crate) fn restore(mut self) {
        self.restore_now();
    }

    fn restore_now(&mut self) {
        for raw in self.windows.drain(..) {
            // SAFETY: a window of this process; if it was destroyed since,
            // the call fails harmlessly.
            let _ = unsafe { SetWindowDisplayAffinity(HWND(raw as *mut _), WDA_NONE) };
        }
    }
}

impl Drop for Excluded {
    fn drop(&mut self) {
        self.restore_now();
    }
}
