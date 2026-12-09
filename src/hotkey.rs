use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_CONTROL, VK_D, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HHOOK, KBDLLHOOKSTRUCT, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};
use windows::core::Result;

/// Custom window message posted to the main message window when the shortcut triggers.
pub const WM_APP_TOGGLE: u32 = WM_APP + 1;

/// Unique extra-info marker stamped onto our own Start-Menu-suppression dummy key event
/// so our hook immediately ignores it.
const DUMMY_KEY_EXTRA_INFO: usize = 0x4F4E_4544; // "ONED"

/// Unassigned virtual key used purely to prevent Windows from opening the Start Menu
/// when we swallow `D` during a `Win + D` keypress.
const START_MENU_MASK_VK: u16 = 0xFF;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyMode {
    /// Intercepts `Win + D` (either Windows key, no Shift/Ctrl/Alt).
    WinD = 0,
    /// Intercepts `Win + Shift + D` (leaves native `Win + D` for all monitors).
    WinShiftD = 1,
}

impl HotkeyMode {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::WinShiftD,
            _ => Self::WinD,
        }
    }
}

static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static HOOK_ENABLED: AtomicBool = AtomicBool::new(true);
static HOTKEY_MODE: AtomicU8 = AtomicU8::new(HotkeyMode::WinD as u8);
static D_SUPPRESSED: AtomicBool = AtomicBool::new(false);

/// Manages the global `WH_KEYBOARD_LL` hook and uninstalls it cleanly on drop.
pub struct KeyboardHook {
    handle: HHOOK,
}

impl KeyboardHook {
    pub fn install(target_hwnd: HWND, mode: HotkeyMode) -> Result<Self> {
        TARGET_HWND.store(target_hwnd.0 as isize, Ordering::Release);
        HOTKEY_MODE.store(mode as u8, Ordering::Release);
        HOOK_ENABLED.store(true, Ordering::Release);
        D_SUPPRESSED.store(false, Ordering::Release);

        let handle = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), None, 0)? };
        Ok(Self { handle })
    }

    pub fn set_enabled(&self, enabled: bool) {
        HOOK_ENABLED.store(enabled, Ordering::Release);
        if !enabled {
            D_SUPPRESSED.store(false, Ordering::Release);
        }
    }

    pub fn is_enabled(&self) -> bool {
        HOOK_ENABLED.load(Ordering::Acquire)
    }

    pub fn set_mode(&self, mode: HotkeyMode) {
        HOTKEY_MODE.store(mode as u8, Ordering::Release);
        D_SUPPRESSED.store(false, Ordering::Release);
    }

    pub fn mode(&self) -> HotkeyMode {
        HotkeyMode::from_u8(HOTKEY_MODE.load(Ordering::Acquire))
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        TARGET_HWND.store(0, Ordering::Release);
        D_SUPPRESSED.store(false, Ordering::Release);
        if !self.handle.is_invalid() {
            unsafe {
                let _ = UnhookWindowsHookEx(self.handle);
            }
        }
    }
}

#[inline]
unsafe fn is_key_down(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000) != 0
}

/// Injects an unassigned virtual key up event so Windows marks the active Windows-key
/// hold as modified and does not open the Start Menu when the Windows key is released.
unsafe fn suppress_start_menu() {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(START_MENU_MASK_VK),
                    wScan: 0,
                    dwFlags: Default::default(),
                    time: 0,
                    dwExtraInfo: DUMMY_KEY_EXTRA_INFO,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(START_MENU_MASK_VK),
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: DUMMY_KEY_EXTRA_INFO,
                },
            },
        },
    ];
    let _ = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code < 0 {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };

    // Always pass through our own Start-Menu-mask dummy event.
    if kb.dwExtraInfo == DUMMY_KEY_EXTRA_INFO {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let vk = kb.vkCode as u16;
    let msg = wparam.0 as u32;

    if vk == VK_D.0 {
        match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if !HOOK_ENABLED.load(Ordering::Acquire) {
                    return unsafe { CallNextHookEx(None, code, wparam, lparam) };
                }

                // If we already intercepted the initial keydown, swallow key-repeat events.
                if D_SUPPRESSED.load(Ordering::Acquire) {
                    return LRESULT(1);
                }

                let win_down = unsafe { is_key_down(VK_LWIN) || is_key_down(VK_RWIN) };
                let shift_down = unsafe { is_key_down(VK_SHIFT) };
                let ctrl_down = unsafe { is_key_down(VK_CONTROL) };
                let alt_down = unsafe { is_key_down(VK_MENU) };

                let mode = HotkeyMode::from_u8(HOTKEY_MODE.load(Ordering::Acquire));
                let matches = match mode {
                    HotkeyMode::WinD => win_down && !shift_down && !ctrl_down && !alt_down,
                    HotkeyMode::WinShiftD => win_down && shift_down && !ctrl_down && !alt_down,
                };

                if matches {
                    D_SUPPRESSED.store(true, Ordering::Release);
                    unsafe { suppress_start_menu() };

                    let raw_hwnd = TARGET_HWND.load(Ordering::Acquire);
                    if raw_hwnd != 0 {
                        let hwnd = HWND(raw_hwnd as *mut c_void);
                        let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_TOGGLE, WPARAM(0), LPARAM(0)) };
                    }
                    return LRESULT(1);
                }
            }
            WM_KEYUP | WM_SYSKEYUP if D_SUPPRESSED.swap(false, Ordering::AcqRel) => {
                return LRESULT(1);
            }
            _ => {}
        }
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
