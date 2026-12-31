use anyhow::{Context as _, ensure};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GWL_STYLE, GetWindowLongPtrW, GetWindowTextW, HWND_TOPMOST,
    SET_WINDOW_POS_FLAGS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetWindowLongPtrW, SetWindowPos, WS_MAXIMIZEBOX,
};
use windows::core::BOOL;

const KEEP_PLACE_AND_FOCUS: SET_WINDOW_POS_FLAGS =
    SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0 | SWP_FRAMECHANGED.0);

/// Keeps the window of this thread above all others, and takes its way to fill the screen.
pub fn keep_on_top(title: &str) -> anyhow::Result<()> {
    let window = find_window(title).context("the window is not there")?;
    // SAFETY: the handle is a window of this thread, so it can't go away during these calls.
    let style = unsafe { GetWindowLongPtrW(window, GWL_STYLE) };
    ensure!(style != 0, "could not read the style of the window");
    let style = style & !(WS_MAXIMIZEBOX.0 as isize);
    // SAFETY: as above, and it only clears a bit of the style we just read.
    unsafe { SetWindowLongPtrW(window, GWL_STYLE, style) };

    // SAFETY: as above.
    unsafe { SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, KEEP_PLACE_AND_FOCUS) }
        .context("could not keep the window above the others")
}

struct Search<'a> {
    title: &'a str,
    found: Option<HWND>,
}

/// GPUI keeps the handle for itself, so we look for the window by its title.
fn find_window(title: &str) -> Option<HWND> {
    let mut search = Search { title, found: None };
    // SAFETY: takes nothing and can't fail.
    let thread = unsafe { GetCurrentThreadId() };
    let search_address = LPARAM((&raw mut search) as isize);
    // SAFETY: the call returns after its last callback, and `search` lives longer than that.
    let _ = unsafe { EnumThreadWindows(thread, Some(compare_title), search_address) };

    search.found
}

unsafe extern "system" fn compare_title(window: HWND, search: LPARAM) -> BOOL {
    // SAFETY: `find_window` passes its own `Search` and doesn't touch it meanwhile.
    let search = unsafe { &mut *(search.0 as *mut Search) };
    let mut text = [0; 64];
    // SAFETY: Windows gave us the handle, and the call knows how long the text may be.
    let length = unsafe { GetWindowTextW(window, &mut text) } as usize;
    if String::from_utf16_lossy(&text[..length]) == search.title {
        search.found = Some(window);
    }

    search.found.is_none().into()
}
