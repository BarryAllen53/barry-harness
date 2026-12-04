//! Real mouse input and window foreground control for Windows.
//!
//! UI Automation's `Invoke` can click a control without moving the system
//! pointer, and a window-relative message click does not activate the window
//! under the pointer. This crate uses `SetCursorPos` and `SendInput` so the
//! click is a real desktop click, and checks the pointer position before
//! pressing a button. The unsafe calls live here, in one small crate, instead
//! of spreading through the tool layer.

#[cfg(windows)]
mod imp {
    use std::time::Duration;

    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEINPUT, SendInput,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetCursorPos, SW_RESTORE, SetCursorPos, SetForegroundWindow, ShowWindow,
    };

    pub fn click(x: i32, y: i32, right: bool, double: bool) -> Result<(), String> {
        move_pointer(x, y)?;
        let (down, up) = if right {
            (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
        } else {
            (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
        };
        press(down, up)?;
        if double {
            std::thread::sleep(Duration::from_millis(70));
            press(down, up)?;
        }
        Ok(())
    }

    pub fn move_pointer(x: i32, y: i32) -> Result<(), String> {
        // SAFETY: SetCursorPos has no pointer arguments and only moves the
        // system cursor to absolute screen coordinates.
        unsafe { SetCursorPos(x, y) }
            .map_err(|error| format!("the pointer could not move: {error}"))?;
        std::thread::sleep(Duration::from_millis(25));
        let mut point = POINT::default();
        // SAFETY: GetCursorPos writes into a valid local POINT.
        unsafe { GetCursorPos(&mut point) }
            .map_err(|error| format!("the pointer position could not be read: {error}"))?;
        if (point.x - x).abs() > 1 || (point.y - y).abs() > 1 {
            return Err(format!(
                "the pointer stopped at {},{} instead of {x},{y}, so the click was not sent; another app may be capturing the mouse or the desktop is not interactive",
                point.x, point.y
            ));
        }
        Ok(())
    }

    fn press(
        down: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
        up: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
    ) -> Result<(), String> {
        let mouse = |flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let inputs = [mouse(down), mouse(up)];
        // SAFETY: SendInput reads a contiguous array of INPUT values whose
        // length and size are passed exactly.
        let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
        if sent == u32::try_from(inputs.len()).unwrap_or(0) {
            Ok(())
        } else {
            Err(format!(
                "SendInput accepted {sent} of {} mouse events; another app may be blocking injected input",
                inputs.len()
            ))
        }
    }

    pub fn foreground(hwnd: isize) -> Result<(), String> {
        let hwnd = HWND(hwnd as *mut core::ffi::c_void);
        // SAFETY: Windows ignores invalid handles in these calls; the caller
        // passes a handle obtained from UI Automation for an existing window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = BringWindowToTop(hwnd);
            if SetForegroundWindow(hwnd).as_bool() {
                Ok(())
            } else {
                Err("Windows refused to bring that window to the foreground; click the window once, then retry".to_owned())
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{click, foreground, move_pointer};

#[cfg(not(windows))]
pub fn click(_x: i32, _y: i32, _right: bool, _double: bool) -> Result<(), String> {
    Err("real mouse input is only available on Windows".to_owned())
}

#[cfg(not(windows))]
pub fn move_pointer(_x: i32, _y: i32) -> Result<(), String> {
    Err("real mouse input is only available on Windows".to_owned())
}

#[cfg(not(windows))]
pub fn foreground(_hwnd: isize) -> Result<(), String> {
    Err("window foreground control is only available on Windows".to_owned())
}
