use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromRect, MonitorFromWindow,
};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetClassNameW,
    GetCursorPos, GetForegroundWindow, GetLastActivePopup, GetShellWindow, GetWindow,
    GetWindowLongW, GetWindowPlacement, GetWindowRect, HWND_TOP, IsHungAppWindow, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOWMAXIMIZED,
    SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetForegroundWindow, SetWindowPos, ShowWindow, ShowWindowAsync, WINDOWPLACEMENT,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_MINIMIZEBOX,
};
use windows::core::BOOL;

use crate::state::{HideEntry, HideMethod, RestoreEntry, ToggleAction, WindowEntry};

/// Shell/system window classes that should never be minimized or hidden as user app windows.
const EXCLUDED_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Shell_InputSwitchTopLevelWindow",
    "Windows.UI.Core.CoreWindow",
];

/// Returns the `HMONITOR` (as `isize`) of the monitor currently containing the mouse cursor.
pub fn cursor_monitor() -> Option<isize> {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return None;
        }
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if hmon.is_invalid() {
            None
        } else {
            Some(hmon.0 as isize)
        }
    }
}

/// Returns the set of currently connected monitor handles (`HMONITOR` as `isize`).
pub fn active_monitors() -> HashSet<isize> {
    let mut monitors = HashSet::new();
    unsafe {
        let ptr = &mut monitors as *mut HashSet<isize>;
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitors_proc),
            LPARAM(ptr as isize),
        );
    }
    monitors
}

unsafe extern "system" fn enum_monitors_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let monitors = unsafe { &mut *(lparam.0 as *mut HashSet<isize>) };
    if !hmon.is_invalid() {
        monitors.insert(hmon.0 as isize);
    }
    BOOL(1)
}

/// Computes the offset between workspace coordinates (used by `WINDOWPLACEMENT.rcNormalPosition`)
/// and virtual screen coordinates. Non-zero only when the primary taskbar is docked at top or left.
fn primary_workspace_offset() -> (i32, i32) {
    unsafe {
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if primary.is_invalid() {
            return (0, 0);
        }
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(primary, &mut info).as_bool() {
            (
                info.rcWork.left - info.rcMonitor.left,
                info.rcWork.top - info.rcMonitor.top,
            )
        } else {
            (0, 0)
        }
    }
}

/// Determines which monitor a window primarily resides on, properly handling minimized windows
/// whose live rect is moved off-screen by Windows.
unsafe fn window_monitor(hwnd: HWND, is_minimized: bool, work_offset: (i32, i32)) -> Option<isize> {
    let hmon = if is_minimized {
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if unsafe { GetWindowPlacement(hwnd, &mut placement) }.is_ok() {
            let mut rc = placement.rcNormalPosition;
            rc.left += work_offset.0;
            rc.right += work_offset.0;
            rc.top += work_offset.1;
            rc.bottom += work_offset.1;
            unsafe { MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST) }
        } else {
            unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }
        }
    } else {
        unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }
    };

    if hmon.is_invalid() {
        None
    } else {
        Some(hmon.0 as isize)
    }
}

unsafe fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let res = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
        )
    };
    res.is_ok() && cloaked != 0
}

unsafe fn is_excluded_class(hwnd: HWND) -> bool {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    let name = String::from_utf16_lossy(&buf[..len as usize]);
    EXCLUDED_CLASSES.iter().any(|&c| c == name)
}

/// Returns the nearest visible, non-cloaked ancestor owner (`GW_OWNER`) of `hwnd`, if any.
unsafe fn visible_ancestor_owner(hwnd: HWND) -> Option<HWND> {
    let mut cur = hwnd;
    for _ in 0..64 {
        let Ok(owner) = (unsafe { GetWindow(cur, GW_OWNER) }) else {
            return None;
        };
        if owner.is_invalid() || owner == cur {
            return None;
        }
        if unsafe { IsWindowVisible(owner) }.as_bool() && !unsafe { is_cloaked(owner) } {
            return Some(owner);
        }
        cur = owner;
    }
    None
}

enum WindowDisposition {
    Skip,
    Minimize,
    Hide { owner: Option<isize> },
}

/// Determines whether `hwnd` should be skipped, minimized normally, or hidden via `SW_HIDE`.
unsafe fn classify_window(hwnd: HWND, shell_hwnd: HWND) -> WindowDisposition {
    if hwnd == shell_hwnd {
        return WindowDisposition::Skip;
    }
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return WindowDisposition::Skip;
    }
    if unsafe { is_cloaked(hwnd) } {
        return WindowDisposition::Skip;
    }

    // Allow a disabled root window only when it is disabled by an active visible owned popup
    // (e.g., a modal dialog), so minimizing the owner hides both cleanly.
    if !unsafe { IsWindowEnabled(hwnd) }.as_bool() {
        let popup = unsafe { GetLastActivePopup(hwnd) };
        let has_active_popup = !popup.is_invalid()
            && popup != hwnd
            && unsafe { IsWindowVisible(popup) }.as_bool()
            && unsafe { IsWindowEnabled(popup) }.as_bool();
        if !has_active_popup {
            return WindowDisposition::Skip;
        }
    }

    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    let is_app_window = (ex_style & WS_EX_APPWINDOW.0) != 0;
    let is_tool_window = (ex_style & WS_EX_TOOLWINDOW.0) != 0;
    let is_no_activate = (ex_style & WS_EX_NOACTIVATE.0) != 0;

    if !is_app_window && (is_tool_window || is_no_activate) {
        return WindowDisposition::Skip;
    }

    if unsafe { is_excluded_class(hwnd) } {
        return WindowDisposition::Skip;
    }

    let is_minimized = unsafe { IsIconic(hwnd) }.as_bool();

    // Reject zero-area invisible helper windows when not minimized.
    if !is_minimized {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok()
            && (rect.right <= rect.left || rect.bottom <= rect.top)
        {
            return WindowDisposition::Skip;
        }
    }

    // Owned popups/dialogs (such as a pinned Technorino UserInfoPopup): Windows does not reliably
    // hide Qt/frameless owned popups when their owner is minimized via ShowWindow, and minimizing
    // an owned popup directly collapses it into a broken stub. Hide and restore cleanly via SW_HIDE.
    if !is_app_window
        && let Some(owner) = unsafe { visible_ancestor_owner(hwnd) }
    {
        return WindowDisposition::Hide {
            owner: Some(owner.0 as isize),
        };
    }

    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    let has_minimize_box = (style & WS_MINIMIZEBOX.0) != 0;
    if has_minimize_box || is_minimized {
        WindowDisposition::Minimize
    } else {
        // Frameless/non-minimizable top-level window (e.g., detached pinned usercard):
        // hide cleanly with SW_HIDE instead of collapsing via SW_MINIMIZE.
        WindowDisposition::Hide { owner: None }
    }
}

struct EnumContext {
    target_monitor: isize,
    shell_hwnd: HWND,
    work_offset: (i32, i32),
    windows: Vec<WindowEntry>,
}

/// Enumerates eligible windows belonging to `target_monitor` in top-to-bottom Z-order.
pub fn windows_on_monitor(target_monitor: isize) -> Vec<WindowEntry> {
    let mut ctx = EnumContext {
        target_monitor,
        shell_hwnd: unsafe { GetShellWindow() },
        work_offset: primary_workspace_offset(),
        windows: Vec::new(),
    };

    unsafe {
        let ptr = &mut ctx as *mut EnumContext;
        let _ = EnumWindows(Some(enum_windows_proc), LPARAM(ptr as isize));
    }

    ctx.windows
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumContext) };

    let disposition = unsafe { classify_window(hwnd, ctx.shell_hwnd) };
    let (can_minimize, owner) = match disposition {
        WindowDisposition::Skip => return BOOL(1),
        WindowDisposition::Minimize => (true, None),
        WindowDisposition::Hide { owner } => (false, owner),
    };

    let is_minimized = unsafe { IsIconic(hwnd) }.as_bool();
    if unsafe { window_monitor(hwnd, is_minimized, ctx.work_offset) } == Some(ctx.target_monitor) {
        let is_maximized = unsafe { IsZoomed(hwnd) }.as_bool();
        ctx.windows.push(WindowEntry {
            hwnd: hwnd.0 as isize,
            is_minimized,
            is_maximized,
            can_minimize,
            owner,
        });
    }

    BOOL(1)
}

/// Executes the [`ToggleAction`] computed by [`crate::state::ToggleTracker`].
pub fn apply_action(action: ToggleAction) {
    match action {
        ToggleAction::NoOp => {}
        ToggleAction::MinimizeOrHide(entries) => minimize_or_hide_windows(&entries),
        ToggleAction::Restore(entries) => restore_windows(&entries),
    }
}

/// Re-shows any windows previously hidden via `SW_HIDE` (used on owner restore, pause,
/// disconnect, or exit so no popup is ever left stranded hidden).
pub fn restore_hidden_windows(hwnds: &[isize]) {
    for &raw_hwnd in hwnds {
        let hwnd = HWND(raw_hwnd as *mut c_void);
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            continue;
        }
        unsafe {
            if IsHungAppWindow(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

fn minimize_or_hide_windows(entries: &[HideEntry]) {
    let fg = unsafe { GetForegroundWindow() };
    let fg_root = if fg.is_invalid() {
        fg
    } else {
        unsafe { GetAncestor(fg, GA_ROOTOWNER) }
    };

    for entry in entries {
        let hwnd = HWND(entry.hwnd as *mut c_void);
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            continue;
        }

        let cmd = if !entry.can_minimize {
            SW_HIDE
        } else if hwnd == fg || hwnd == fg_root {
            // Use SW_MINIMIZE for the foreground window (or its root owner when an owned popup
            // holds focus) so keyboard focus is cleanly released.
            SW_MINIMIZE
        } else {
            // Avoid stealing focus from other monitors when minimizing background windows.
            SW_SHOWMINNOACTIVE
        };

        unsafe {
            if IsHungAppWindow(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, cmd);
            } else {
                let _ = ShowWindow(hwnd, cmd);
            }
        }
    }
}

fn restore_windows(entries: &[RestoreEntry]) {
    let mut last_minimizable: Option<HWND> = None;

    for entry in entries {
        let hwnd = HWND(entry.hwnd as *mut c_void);
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            continue;
        }

        match entry.method {
            HideMethod::Minimize { was_maximized } => {
                let cmd = if was_maximized {
                    SW_SHOWMAXIMIZED
                } else {
                    SW_RESTORE
                };
                unsafe {
                    if IsHungAppWindow(hwnd).as_bool() {
                        let _ = ShowWindowAsync(hwnd, cmd);
                    } else {
                        let _ = ShowWindow(hwnd, cmd);
                    }
                }
                last_minimizable = Some(hwnd);
            }
            HideMethod::Hide { .. } => {
                unsafe {
                    if IsHungAppWindow(hwnd).as_bool() {
                        let _ = ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE);
                    } else {
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOP),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }
    }

    if let Some(top_hwnd) = last_minimizable {
        unsafe {
            let _ = SetForegroundWindow(top_hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_monitors_and_windows_safely() {
        let monitors = active_monitors();
        assert!(!monitors.is_empty(), "expected at least one active monitor");

        if let Some(mon) = cursor_monitor() {
            assert!(monitors.contains(&mon));
            let _windows = windows_on_monitor(mon);
        }
    }
}
