use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, GetCursorPos, GetMessageW, HICON, IDI_APPLICATION, IMAGE_ICON,
    IsIconic, KillTimer, LR_DEFAULTSIZE, LoadIconW, LoadImageW, MF_CHECKED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, MSGFLT_ALLOW, OBJID_WINDOW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
    WINDOW_EX_STYLE, WINDOW_STYLE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP,
    WM_COMMAND, WM_DESTROY, WM_DISPLAYCHANGE, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};
use windows::core::{PCWSTR, Result, w};

use crate::hotkey::{HotkeyMode, KeyboardHook, WM_APP_TOGGLE};
use crate::state::ToggleTracker;
use crate::win_ops;

const WM_APP_TRAY: u32 = WM_APP + 2;
const TRAY_ICON_ID: u32 = 1;
const ICON_RESOURCE_ID: u16 = 1;

const TIMER_TRAY_RETRY: usize = 1;
const TRAY_RETRY_INTERVAL_MS: u32 = 1000;
const TRAY_MAX_RETRIES: u32 = 60;

const MENU_TITLE: usize = 1000;
const MENU_TOGGLE_ENABLED: usize = 1001;
const MENU_MODE_WIN_D: usize = 1002;
const MENU_MODE_WIN_SHIFT_D: usize = 1003;
const MENU_EXIT: usize = 1004;

static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

struct AppState {
    hwnd: HWND,
    hicon: HICON,
    owns_icon: bool,
    tray_added: bool,
    tray_retries: u32,
    hook: KeyboardHook,
    event_hooks: [HWINEVENTHOOK; 2],
    tracker: ToggleTracker,
}

thread_local! {
    static APP_STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn copy_wide_str<const N: usize>(dst: &mut [u16; N], text: &str) {
    dst.fill(0);
    for (slot, unit) in dst.iter_mut().take(N.saturating_sub(1)).zip(text.encode_utf16()) {
        *slot = unit;
    }
}

fn load_app_icon(hinstance: HINSTANCE) -> (HICON, bool) {
    unsafe {
        if let Ok(handle) = LoadImageW(
            Some(hinstance),
            PCWSTR(ICON_RESOURCE_ID as usize as *const u16),
            IMAGE_ICON,
            0,
            0,
            LR_DEFAULTSIZE,
        ) {
            return (HICON(handle.0), true);
        }
        let fallback = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
        (fallback, false)
    }
}

fn tooltip_for(enabled: bool, mode: HotkeyMode) -> &'static str {
    if !enabled {
        "One Desktop (Paused)"
    } else {
        match mode {
            HotkeyMode::WinD => "One Desktop (Win + D)",
            HotkeyMode::WinShiftD => "One Desktop (Win + Shift + D)",
        }
    }
}

impl AppState {
    fn build_notify_data(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: self.hicon,
            ..Default::default()
        };
        let tip = tooltip_for(self.hook.is_enabled(), self.hook.mode());
        copy_wide_str(&mut nid.szTip, tip);
        nid
    }

    fn try_add_tray_icon(&mut self) -> bool {
        let nid = self.build_notify_data();
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
        if ok {
            self.tray_added = true;
            self.tray_retries = 0;
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_TRAY_RETRY);
            }
        }
        ok
    }

    fn update_tray_tooltip(&self) {
        if !self.tray_added {
            return;
        }
        let nid = self.build_notify_data();
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn remove_tray_icon(&mut self) {
        if !self.tray_added {
            return;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.tray_added = false;
    }

    fn compute_toggle_action(&mut self) -> crate::state::ToggleAction {
        let Some(monitor_id) = win_ops::cursor_monitor() else {
            return crate::state::ToggleAction::NoOp;
        };
        let windows = win_ops::windows_on_monitor(monitor_id);
        self.tracker.toggle_monitor(monitor_id, &windows)
    }

    fn handle_display_change(&mut self) -> Vec<isize> {
        let active = win_ops::active_monitors();
        self.tracker.retain_monitors(&active)
    }
}

fn show_context_menu(hwnd: HWND, enabled: bool, mode: HotkeyMode) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, MENU_TITLE, w!("One Desktop"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let enabled_flag = if enabled { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(
            menu,
            MF_STRING | enabled_flag,
            MENU_TOGGLE_ENABLED,
            w!("Enabled"),
        );

        let win_d_flag = if mode == HotkeyMode::WinD {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
        let _ = AppendMenuW(
            menu,
            MF_STRING | win_d_flag,
            MENU_MODE_WIN_D,
            w!("Shortcut: Win + D"),
        );

        let win_shift_d_flag = if mode == HotkeyMode::WinShiftD {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
        let _ = AppendMenuW(
            menu,
            MF_STRING | win_shift_d_flag,
            MENU_MODE_WIN_SHIFT_D,
            w!("Shortcut: Win + Shift + D"),
        );

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT, w!("Exit"));

        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }

        let _ = DestroyMenu(menu);
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        for hook in self.event_hooks {
            if !hook.is_invalid() {
                unsafe {
                    let _ = UnhookWinEvent(hook);
                }
            }
        }
        let stranded = self.tracker.clear();
        if !stranded.is_empty() {
            win_ops::restore_hidden_windows(&stranded);
        }
        self.remove_tray_icon();
        if self.owns_icon && !self.hicon.is_invalid() {
            unsafe {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.is_invalid() {
        return;
    }
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return;
    }

    let popups = APP_STATE.with(|cell| {
        // Use try_borrow_mut so any nested event while state is borrowed can never panic.
        cell.try_borrow_mut()
            .ok()
            .and_then(|mut guard| {
                guard
                    .as_mut()
                    .map(|state| state.tracker.take_hidden_popups_for_owner(hwnd.0 as isize))
            })
            .unwrap_or_default()
    });

    if !popups.is_empty() {
        win_ops::restore_hidden_windows(&popups);
    }
}

/// Runs the hidden message window, system tray icon, and global keyboard hook loop.
pub fn run(initial_mode: HotkeyMode) -> Result<()> {
    unsafe {
        let hmodule = GetModuleHandleW(None)?;
        let hinstance = HINSTANCE(hmodule.0);
        let class_name = w!("OneDesktopMessageWindow");

        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: hinstance,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("One Desktop"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )?;

        let wm_taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        WM_TASKBAR_CREATED.store(wm_taskbar_created, Ordering::Release);
        if wm_taskbar_created != 0 {
            // Allow TaskbarCreated from Medium-integrity explorer.exe even when elevated.
            let _ = ChangeWindowMessageFilterEx(hwnd, wm_taskbar_created, MSGFLT_ALLOW, None);
        }

        let hook = KeyboardHook::install(hwnd, initial_mode)?;
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let event_hooks = [
            SetWinEventHook(
                EVENT_SYSTEM_MINIMIZEEND,
                EVENT_SYSTEM_MINIMIZEEND,
                None,
                Some(win_event_proc),
                0,
                0,
                flags,
            ),
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event_proc),
                0,
                0,
                flags,
            ),
        ];
        let (hicon, owns_icon) = load_app_icon(hinstance);

        let mut state = AppState {
            hwnd,
            hicon,
            owns_icon,
            tray_added: false,
            tray_retries: 0,
            hook,
            event_hooks,
            tracker: ToggleTracker::new(),
        };

        if !state.try_add_tray_icon() {
            // Explorer may still be starting (e.g. Task Scheduler at logon); retry cleanly.
            SetTimer(Some(hwnd), TIMER_TRAY_RETRY, TRAY_RETRY_INTERVAL_MS, None);
        }

        APP_STATE.with(|cell| {
            *cell.borrow_mut() = Some(state);
        });

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Ensure resources (hook + tray icon) are dropped cleanly before exit.
        APP_STATE.with(|cell| {
            let _ = cell.borrow_mut().take();
        });

        Ok(())
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_APP_TOGGLE {
        let action = APP_STATE.with(|cell| {
            cell.borrow_mut()
                .as_mut()
                .map(|state| state.compute_toggle_action())
        });
        if let Some(action) = action {
            win_ops::apply_action(action);
        }
        return LRESULT(0);
    }

    if msg == WM_APP_TRAY {
        let event = (lparam.0 & 0xFFFF) as u32;
        if event == WM_RBUTTONUP {
            let menu_state = APP_STATE.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .map(|state| (state.hwnd, state.hook.is_enabled(), state.hook.mode()))
            });
            if let Some((menu_hwnd, enabled, mode)) = menu_state {
                show_context_menu(menu_hwnd, enabled, mode);
            }
        }
        return LRESULT(0);
    }

    if msg == WM_COMMAND {
        let cmd = wparam.0 & 0xFFFF;
        match cmd {
            MENU_TOGGLE_ENABLED => {
                let stranded = APP_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        let next = !state.hook.is_enabled();
                        state.hook.set_enabled(next);
                        let stranded = if !next {
                            state.tracker.clear()
                        } else {
                            Vec::new()
                        };
                        state.update_tray_tooltip();
                        stranded
                    } else {
                        Vec::new()
                    }
                });
                if !stranded.is_empty() {
                    win_ops::restore_hidden_windows(&stranded);
                }
            }
            MENU_MODE_WIN_D => {
                APP_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        state.hook.set_mode(HotkeyMode::WinD);
                        state.update_tray_tooltip();
                    }
                });
            }
            MENU_MODE_WIN_SHIFT_D => {
                APP_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        state.hook.set_mode(HotkeyMode::WinShiftD);
                        state.update_tray_tooltip();
                    }
                });
            }
            MENU_EXIT => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            _ => {}
        }
        return LRESULT(0);
    }

    if msg == WM_DISPLAYCHANGE {
        let stranded = APP_STATE.with(|cell| {
            cell.borrow_mut()
                .as_mut()
                .map(|state| state.handle_display_change())
                .unwrap_or_default()
        });
        if !stranded.is_empty() {
            win_ops::restore_hidden_windows(&stranded);
        }
        return LRESULT(0);
    }

    if msg == WM_TIMER && wparam.0 == TIMER_TRAY_RETRY {
        APP_STATE.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut()
                && !state.tray_added
            {
                state.tray_retries += 1;
                if !state.try_add_tray_icon() && state.tray_retries >= TRAY_MAX_RETRIES {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_TRAY_RETRY);
                    }
                }
            }
        });
        return LRESULT(0);
    }

    if msg == WM_DESTROY {
        APP_STATE.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.remove_tray_icon();
            }
        });
        unsafe {
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }

    // Handle TaskbarCreated dynamically (explorer.exe restart or delayed logon initialization).
    let wm_taskbar_created = WM_TASKBAR_CREATED.load(Ordering::Acquire);
    if wm_taskbar_created != 0 && msg == wm_taskbar_created {
        APP_STATE.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.tray_added = false;
                let _ = state.try_add_tray_icon();
            }
        });
        return LRESULT(0);
    }

    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
