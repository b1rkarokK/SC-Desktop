//! Route the wheel to our hovered, inactive WebView without activating its window.
//! Other applications and active-window input retain their normal routing.
#[cfg(windows)]
mod native {
    use std::{ptr::null_mut, sync::{atomic::{AtomicUsize, Ordering}, Once}};
    use windows_sys::Win32::{Foundation::{HWND, LPARAM, LRESULT, WPARAM}, UI::WindowsAndMessaging::*};

    static WINDOW: AtomicUsize = AtomicUsize::new(0);
    static START: Once = Once::new();

    pub fn attach(window: &tauri::WebviewWindow) {
        let Ok(hwnd) = window.hwnd() else { return };
        WINDOW.store(hwnd.0 as usize, Ordering::Release);
        START.call_once(|| {
            let _ = std::thread::Builder::new().name("inactive-wheel".into()).spawn(|| unsafe {
                let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), null_mut(), 0);
                if hook.is_null() {
                    tracing::warn!("inactive window wheel routing unavailable");
                    return;
                }
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                UnhookWindowsHookEx(hook);
            });
        });
    }

    pub fn detach() { WINDOW.store(0, Ordering::Release); }

    unsafe extern "system" fn mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
        // No IPC, waits, allocation or file access on the input hook thread.
        if code == HC_ACTION as i32 && message == WM_MOUSEWHEEL as usize && data != 0 {
            let main = WINDOW.load(Ordering::Acquire) as HWND;
            if !main.is_null() && IsWindow(main) != 0 && IsWindowVisible(main) != 0 && IsIconic(main) == 0 {
                let event = &*(data as *const MSLLHOOKSTRUCT);
                let target = WindowFromPoint(event.pt);
                let hovered = GetAncestor(target, GA_ROOT);
                let foreground = GetAncestor(GetForegroundWindow(), GA_ROOT);
                let mut pid = 0;
                GetWindowThreadProcessId(hovered, &mut pid);
                if super::should_route(main as usize, hovered as usize, foreground as usize, pid, std::process::id()) {
                    let position = super::pack_position(event.pt.x, event.pt.y);
                    // Preserve the signed wheel delta in the high word. Post rather than
                    // SendMessage: a stalled renderer must never stall desktop input.
                    if PostMessageW(target, WM_MOUSEWHEEL, (event.mouseData & 0xffff0000) as usize, position) != 0 {
                        return 1; // Prevent a second delivery by Windows' hover routing.
                    }
                }
            }
        }
        CallNextHookEx(null_mut(), code, message, data)
    }
}

#[cfg(any(windows, test))]
fn should_route(main: usize, hovered: usize, foreground: usize, owner: u32, own_pid: u32) -> bool {
    main != 0 && main == hovered && main != foreground && owner == own_pid
}

#[cfg(any(windows, test))]
fn pack_position(x: i32, y: i32) -> isize {
    ((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize
}

pub fn attach(window: &tauri::WebviewWindow) {
    #[cfg(windows)] native::attach(window);
    #[cfg(not(windows))] let _ = window;
}
pub fn detach() {
    #[cfg(windows)] native::detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routing_is_limited_to_our_hovered_inactive_window() {
        assert!(should_route(10, 10, 20, 7, 7));
        assert!(!should_route(10, 10, 10, 7, 7));
        assert!(!should_route(10, 20, 30, 7, 7));
        assert!(!should_route(0, 0, 20, 7, 7));
        assert!(!should_route(10, 10, 20, 8, 7));
    }
    #[test]
    fn screen_coordinates_preserve_negative_monitors() {
        let packed = pack_position(-1920, -100) as u32;
        assert_eq!(packed as u16 as i16, -1920);
        assert_eq!((packed >> 16) as u16 as i16, -100);
    }
}
