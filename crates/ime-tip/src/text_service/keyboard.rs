use windows::Win32::Foundation::LPARAM;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardState, ToUnicode, VK_CONTROL, VK_MENU,
};

pub(super) fn is_key_down(vk: i32) -> bool {
    unsafe { (GetKeyState(vk) as u16 & 0x8000) != 0 }
}

/// Translates virtual key + scancode using the active Windows keyboard layout (full JIS 106/109
/// & US 101 support for all letters, digits, brackets `「」()`, `!`, `?`, `@`, `+`, `=`, etc.).
pub(super) fn vkey_to_char(vkey: u16, lparam: LPARAM) -> Option<char> {
    let mut key_state = [0u8; 256];
    unsafe {
        if GetKeyboardState(&mut key_state).is_err() {
            return None;
        }
    }
    // Clear Ctrl/Alt bits in our snapshot just in case; callers already filter shortcuts
    key_state[VK_CONTROL.0 as usize] = 0;
    key_state[VK_MENU.0 as usize] = 0;

    let scancode = ((lparam.0 >> 16) & 0xFF) as u32;
    let mut buf = [0u16; 4];
    let count = unsafe { ToUnicode(vkey as u32, scancode, Some(&key_state), &mut buf, 0x4) };
    if count == 1 {
        let ch = char::from_u32(buf[0] as u32)?;
        // Printable ASCII characters excluding space (Space is handled separately)
        if ch.is_ascii_graphic() {
            return Some(ch);
        }
    }
    None
}
