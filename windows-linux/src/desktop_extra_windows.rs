//! Windows halves of quit_app and set_window (see desktop_extra.rs).

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_STYLE, GetForegroundWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, PostMessageW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE,
    SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SetForegroundWindow, SetWindowPos, ShowWindow, WM_CLOSE,
    WS_MINIMIZEBOX,
};
use windows::core::BOOL;

use super::{WindowChange, WindowRow, WindowState, still_running, window_now};
use crate::platform::{DesktopError, Result};

fn hwnd(id: u64) -> HWND {
    HWND(id as usize as *mut _)
}

/// The visible top-level windows of a process.
fn top_level_windows(pid: u32) -> Vec<HWND> {
    struct Search {
        pid: u32,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn visit(window: HWND, param: LPARAM) -> BOOL {
        // SAFETY: `param` is the `&mut Search` passed to EnumWindows below,
        // which outlives the enumeration.
        let search = unsafe { &mut *(param.0 as *mut Search) };
        let mut owner = 0u32;
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        if owner == search.pid && unsafe { IsWindowVisible(window) }.as_bool() {
            search.found.push(window);
        }
        BOOL(1)
    }
    let mut search = Search { pid, found: Vec::new() };
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize)) };
    search.found
}

/// The AppID (AppUserModelID) a window gives the taskbar, which tells whose
/// Store app a frame shows whatever its title says.
pub fn app_user_model_id(id: u64) -> Option<String> {
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
    let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(hwnd(id)) }.ok()?;
    let value = unsafe { store.GetValue(&PKEY_AppUserModel_ID) }.ok()?;
    let text = value.to_string();
    (!text.trim().is_empty()).then_some(text)
}

/// Ask every top-level window of the process to close, as its close button
/// would. Returns how many were asked.
pub fn request_quit(pid: u32) -> Result<usize> {
    let windows = top_level_windows(pid);
    for window in &windows {
        let _ = unsafe { PostMessageW(Some(*window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
    Ok(windows.len())
}

/// Whether the process has exited within `wait`. A process that cannot be
/// opened any more is gone.
pub fn wait_exit(pid: u32, wait: Duration) -> bool {
    let Ok(process) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return true;
    };
    let ended = unsafe { WaitForSingleObject(process, wait.as_millis() as u32) } == WAIT_OBJECT_0;
    let _ = unsafe { CloseHandle(process) };
    ended
}

pub fn kill(pid: u32) -> Result<()> {
    let process = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }
        .map_err(|error| DesktopError::new(format!("could not open pid {pid} to end it: {error}")))?;
    let ended = unsafe { TerminateProcess(process, 1) };
    let _ = unsafe { CloseHandle(process) };
    ended.map_err(|error| DesktopError::new(format!("could not end pid {pid}: {error}")))
}

/// A Store app (Calculator, Settings, Photos) lives in a frame window that
/// ApplicationFrameHost owns, and that one process frames every Store app:
/// close the frame windows titled like the app, the way their close button
/// does, and never end the host.
pub fn close_hosted(pid: u32, label: &str, title_hint: Option<&str>, force: bool) -> Result<String> {
    if force {
        return Err(DesktopError::new(format!(
            "{label} is a Store app framed by ApplicationFrameHost, which frames every other Store app too, so it \
             cannot be ended by force — answer its dialog, or close the window with set_window state close"
        )));
    }
    let Some(hint) = title_hint.map(str::trim).filter(|hint| !hint.is_empty() && hint.parse::<u32>().is_err()) else {
        return Err(DesktopError::new(format!(
            "pid {pid} is ApplicationFrameHost, which frames every Store app's window — pass the app's name \
             (such as \"Calculator\") instead of the pid, or close one window with list_windows and set_window"
        )));
    };
    // The windows the name means everywhere else: its own title first, so
    // "Foto" does not close "Fotocamera", and its name in other languages.
    let rows: Vec<WindowRow> = super::window_rows()?.into_iter().filter(|row| row.pid == pid).collect();
    let windows: Vec<HWND> = super::windows_of_app(rows, hint).iter().map(|row| hwnd(row.id)).collect();
    if windows.is_empty() {
        return Err(DesktopError::new(format!("no window titled like \"{hint}\" is open — call list_windows")));
    }
    for window in &windows {
        let _ = unsafe { PostMessageW(Some(*window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if windows.iter().all(|window| !unsafe { IsWindow(Some(*window)) }.as_bool()) {
            return Ok(format!("quit {label}"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(still_running(label))
}

/// The window's rectangle as Win32 moves it, invisible resize borders included.
fn outer(window: HWND) -> RECT {
    let mut rect = RECT::default();
    let _ = unsafe { GetWindowRect(window, &mut rect) };
    rect
}

/// The window's rectangle as it shows on screen, which is what list_windows
/// and screenshots give. A minimized window shows none.
fn visible(window: HWND) -> RECT {
    use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    let mut rect = RECT::default();
    let read = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if read.is_err() || rect.right <= rect.left || unsafe { IsIconic(window) }.as_bool() {
        return outer(window);
    }
    rect
}

fn frame(window: HWND) -> (i32, i32, i32, i32) {
    let rect = visible(window);
    (rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top)
}

/// The rectangle to give Win32 (x, y, width, height) for the window to show
/// at `wanted`, from the borders it has now: `outer` and `visible` are the
/// same moment's. Without them 500×400 at x 900 showed as 486×393 at 907.
fn with_borders(wanted: (i32, i32, i32, i32), outer: &RECT, visible: &RECT) -> (i32, i32, i32, i32) {
    let (left, top) = (visible.left - outer.left, visible.top - outer.top);
    let (right, bottom) = (outer.right - visible.right, outer.bottom - visible.bottom);
    (wanted.0 - left, wanted.1 - top, wanted.2 + left + right, wanted.3 + top + bottom)
}

/// The app windows that are up and can be minimized, by title: what stands
/// between the person and the desktop. Overlays have no minimize button.
fn standing() -> Vec<String> {
    let minimizable = |id: u64| unsafe { GetWindowLongW(hwnd(id), GWL_STYLE) } as u32 & WS_MINIMIZEBOX.0 != 0;
    let rows = super::window_rows().unwrap_or_default();
    rows.into_iter().filter(|row| !row.minimized && minimizable(row.id)).map(|row| row.title).collect()
}

/// Minimize every window, or with `restore` put back the ones that minimized:
/// what the desktop's own menu does, so it asks the shell. Unlike Win+D it
/// does not turn round when the desktop is already showing.
pub fn show_desktop(restore: bool) -> Result<String> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::UI::Shell::{IShellDispatch, Shell};
    crate::policy::check_foreground(if restore { "put the windows back" } else { "show the desktop" })?;
    let before = standing().len();
    if before == 0 && !restore {
        return Ok("the desktop was already showing: no window is open over it".into());
    }
    // Usually done by UI Automation on this thread; harmless to ask again.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    unsafe {
        CoCreateInstance::<_, IShellDispatch>(&Shell, None, CLSCTX_INPROC_SERVER)
            .and_then(|shell| if restore { shell.UndoMinimizeALL() } else { shell.MinimizeAll() })
    }
    .map_err(|error| DesktopError::new(format!("Windows did not change the windows: {error}")))?;
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let up = standing();
        let late = Instant::now() >= deadline;
        if restore {
            if up.len() > before {
                return Ok(format!("put the windows back: {} open", up.len()));
            } else if late {
                return Err(DesktopError::new(
                    "no window came back: there were none to put back from showing the desktop. Bring up the one that is wanted with activate_app",
                ));
            }
        } else if up.is_empty() {
            return Ok("minimized every window: the desktop is showing".into());
        } else if late {
            return Err(DesktopError::new(format!(
                "still open: {}. The other windows are minimized; try these with set_window state minimize",
                up.iter().map(|title| format!("\"{title}\"")).collect::<Vec<_>>().join(", ")
            )));
        }
    }
}

/// set_window on Windows. Moves and restores use SWP_NOACTIVATE and
/// SW_SHOWNOACTIVATE; maximizing has no such flag, so the window the user had
/// in front is given the foreground back afterwards.
pub fn set_window(id: u64, row: &WindowRow, change: &WindowChange) -> Result<String> {
    let window = hwnd(id);
    if !unsafe { IsWindow(Some(window)) }.as_bool() {
        return Err(DesktopError::new(format!("no open window w{id} — call list_windows for current ids")));
    }
    match change.state {
        Some(WindowState::Close) => {
            let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline {
                if !unsafe { IsWindow(Some(window)) }.as_bool() {
                    return Ok(format!("closed w{id} ({} \"{}\")", row.app, row.title));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            return Ok(format!(
                "asked w{id} ({} \"{}\") to close; it is still open (it may be asking to save)",
                row.app, row.title
            ));
        }
        Some(WindowState::Minimize) => {
            let _ = unsafe { ShowWindow(window, SW_SHOWMINNOACTIVE) };
        }
        Some(WindowState::Maximize) => {
            let previous = unsafe { GetForegroundWindow() };
            let _ = unsafe { ShowWindow(window, SW_MAXIMIZE) };
            if !previous.0.is_null() && previous != window {
                let _ = unsafe { SetForegroundWindow(previous) };
            }
        }
        Some(WindowState::Normal) => {
            let _ = unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
        }
        None => {}
    }
    if change.moves() {
        // A maximized or minimized window keeps its restored frame apart;
        // moving it means restoring it first.
        if unsafe { IsZoomed(window) }.as_bool() || unsafe { IsIconic(window) }.as_bool() {
            let _ = unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
        }
        let now = frame(window);
        let (x, y, width, height) = with_borders(
            (
                change.x.map_or(now.0, |value| value.round() as i32),
                change.y.map_or(now.1, |value| value.round() as i32),
                change.width.map_or(now.2, |value| value.round() as i32),
                change.height.map_or(now.3, |value| value.round() as i32),
            ),
            &outer(window),
            &visible(window),
        );
        let mut flags = SWP_NOACTIVATE | SWP_NOZORDER;
        if change.x.is_none() {
            flags |= SWP_NOMOVE;
        }
        if change.width.is_none() && change.height.is_none() {
            flags |= SWP_NOSIZE;
        }
        unsafe {
            SetWindowPos(
                window,
                None,
                x,
                y,
                width,
                height,
                flags,
            )
        }
        .map_err(|error| DesktopError::new(format!("could not move w{id}: {error}")))?;
    }
    std::thread::sleep(Duration::from_millis(150));
    Ok(window_now(
        id,
        frame(window),
        unsafe { IsIconic(window) }.as_bool(),
        unsafe { IsZoomed(window) }.as_bool(),
    ))
}

#[cfg(test)]
mod tests {
    use super::{RECT, with_borders};

    /// Minimizes this PC's real windows and puts them back:
    /// cargo test -- --ignored the_desktop_is_shown
    #[test]
    #[ignore]
    fn the_desktop_is_shown_and_the_windows_come_back() {
        use super::{show_desktop, standing};
        let before = standing();
        assert!(!before.is_empty(), "needs an open window");
        println!("{}", show_desktop(false).unwrap());
        assert!(standing().is_empty());
        assert!(show_desktop(false).unwrap().contains("already"), "asked twice, it stays");
        println!("{}", show_desktop(true).unwrap());
        assert_eq!(standing().len(), before.len());
    }

    #[test]
    fn a_window_is_moved_by_the_frame_it_shows() {
        // As Windows 11 has it: 7 px of invisible border left, right and below.
        let outer = RECT { left: 893, top: 300, right: 1407, bottom: 707 };
        let visible = RECT { left: 900, top: 300, right: 1400, bottom: 700 };
        assert_eq!(with_borders((100, 50, 640, 480), &outer, &visible), (93, 50, 654, 487));
        assert_eq!(with_borders((900, 300, 500, 400), &outer, &visible), (893, 300, 514, 407), "in place, nothing changes");
        // A window without such borders is taken as it is.
        assert_eq!(with_borders((0, 0, 640, 480), &visible, &visible), (0, 0, 640, 480));
    }
}
