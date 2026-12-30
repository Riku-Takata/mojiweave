#[cfg(all(windows, not(test)))]
mod win_ui {
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use protocol::{Candidate, CandidateKind, CaretRect};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
    LoadCursorW, IDC_ARROW, PostMessageW, RegisterClassW, SetWindowPos, ShowWindow, TranslateMessage, CS_DROPSHADOW,
    CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE,
    SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_PAINT, WNDCLASSW,
    WS_BORDER, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::emoji::detect_badge;

const WM_APP_UPDATE: u32 = WM_APP + 1;
const MA_NOACTIVATE: isize = 3;
const HEADER_HEIGHT: i32 = 24;
const ROW_HEIGHT: i32 = 30;
const PADDING: i32 = 6;
const POPUP_WIDTH: i32 = 380;
pub const MAX_VISIBLE_ROWS: usize = 7;

#[derive(Default, Clone)]
struct UiState {
    visible: bool,
    candidates: Vec<Candidate>,
    selected_index: usize,
    caret_rect: Option<CaretRect>,
    header: Option<String>,
}

static GLOBAL_UI_STATE: OnceLock<Arc<Mutex<UiState>>> = OnceLock::new();

#[derive(Clone)]
pub struct CandidateUiHandle {
    hwnd_raw: Arc<AtomicIsize>,
    state: Arc<Mutex<UiState>>,
}

impl CandidateUiHandle {
    pub fn spawn() -> Self {
        let state = GLOBAL_UI_STATE
            .get_or_init(|| Arc::new(Mutex::new(UiState::default())))
            .clone();
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let hwnd_clone = hwnd_raw.clone();

        thread::spawn(move || {
            run_ui_thread(hwnd_clone);
        });

        Self { hwnd_raw, state }
    }

    pub fn show(
        &self,
        candidates: Vec<Candidate>,
        selected_index: usize,
        caret_rect: Option<CaretRect>,
        header: Option<String>,
    ) {
        if candidates.is_empty() {
            self.hide();
            return;
        }
        if let Ok(mut st) = self.state.lock() {
            st.visible = true;
            st.candidates = candidates;
            st.selected_index = selected_index;
            st.header = header;
            if caret_rect.is_some() {
                st.caret_rect = caret_rect;
            }
        }
        self.notify_ui();
    }

    pub fn hide(&self) {
        if let Ok(mut st) = self.state.lock() {
            if !st.visible {
                return;
            }
            st.visible = false;
            st.candidates.clear();
            st.selected_index = 0;
        }
        self.notify_ui();
    }

    fn notify_ui(&self) {
        let raw = self.hwnd_raw.load(Ordering::Acquire);
        if raw != 0 {
            let hwnd = HWND(raw as *mut _);
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_UPDATE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn run_ui_thread(hwnd_out: Arc<AtomicIsize>) {
    unsafe {
        let hmodule = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        let hinstance = HINSTANCE(hmodule.0);
        let class_name = w!("AiImeCandidatePopup");

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            lpszClassName: class_name,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class_name,
            w!("MojiWeave Candidates"),
            WS_POPUP | WS_BORDER,
            0,
            0,
            POPUP_WIDTH,
            ROW_HEIGHT + PADDING * 2,
            HWND::default(),
            None,
            hinstance,
            None,
        );

        let Ok(hwnd) = hwnd else {
            return;
        };

        hwnd_out.store(hwnd.0 as isize, Ordering::Release);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn kind_badge(kind: CandidateKind, text: &str) -> &'static str {
    if let Some(b) = detect_badge(text) {
        return b;
    }
    match kind {
        CandidateKind::AiBest => "AI",
        CandidateKind::Kanji => "漢字",
        CandidateKind::Hiragana => "ひら",
        CandidateKind::Katakana => "カナ",
        CandidateKind::RawAscii => "ABC",
    }
}

fn build_effective_header(snapshot: &UiState) -> Option<String> {
    let total = snapshot.candidates.len();
    let total_pages = (total + MAX_VISIBLE_ROWS - 1) / MAX_VISIBLE_ROWS;
    let current_page = (snapshot.selected_index / MAX_VISIBLE_ROWS) + 1;

    match (&snapshot.header, total_pages > 1) {
        (Some(h), true) => Some(format!("{h}  [{current_page}/{total_pages}]")),
        (Some(h), false) => Some(h.clone()),
        (None, true) => Some(format!(
            "候補ページ {current_page}/{total_pages} (全{total}件 / 1-7選択・クリック可)"
        )),
        (None, false) => None,
    }
}

fn send_digit_key(digit_offset: usize) {
    if digit_offset >= MAX_VISIBLE_ROWS {
        return;
    }
    let vk = VIRTUAL_KEY((0x31 + digit_offset) as u16);
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    ..Default::default()
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        },
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE),
        WM_LBUTTONDOWN => {
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let snapshot = GLOBAL_UI_STATE
                .get()
                .and_then(|s| s.lock().ok().map(|g| g.clone()))
                .unwrap_or_default();
            if snapshot.visible && !snapshot.candidates.is_empty() {
                let header_h = if build_effective_header(&snapshot).is_some() {
                    HEADER_HEIGHT
                } else {
                    0
                };
                let list_top = PADDING + header_h;
                if y >= list_top {
                    let row = ((y - list_top) / ROW_HEIGHT) as usize;
                    let page_start = (snapshot.selected_index / MAX_VISIBLE_ROWS) * MAX_VISIBLE_ROWS;
                    let page_len = snapshot
                        .candidates
                        .len()
                        .saturating_sub(page_start)
                        .min(MAX_VISIBLE_ROWS);
                    if row < page_len {
                        send_digit_key(row);
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_UPDATE => {
            let snapshot = GLOBAL_UI_STATE
                .get()
                .and_then(|s| s.lock().ok().map(|g| g.clone()))
                .unwrap_or_default();

            if !snapshot.visible || snapshot.candidates.is_empty() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                let page_start = (snapshot.selected_index / MAX_VISIBLE_ROWS) * MAX_VISIBLE_ROWS;
                let rows = snapshot
                    .candidates
                    .len()
                    .saturating_sub(page_start)
                    .min(MAX_VISIBLE_ROWS) as i32;
                let header_h = if build_effective_header(&snapshot).is_some() {
                    HEADER_HEIGHT
                } else {
                    0
                };
                let height = header_h + rows * ROW_HEIGHT + PADDING * 2;
                let width = POPUP_WIDTH;

                let (mut x, mut y) = if let Some(rc) = snapshot.caret_rect {
                    (rc.left, rc.bottom + 4)
                } else {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    (pt.x + 12, pt.y + 20)
                };

                let screen_w = GetSystemMetrics(SM_CXSCREEN);
                let screen_h = GetSystemMetrics(SM_CYSCREEN);
                if x + width > screen_w - 8 {
                    x = (screen_w - width - 8).max(8);
                }
                if y + height > screen_h - 48 {
                    if let Some(rc) = snapshot.caret_rect {
                        y = (rc.top - height - 4).max(8);
                    } else {
                        y = (screen_h - height - 48).max(8);
                    }
                }

                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE,
                );
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = InvalidateRect(hwnd, None, true);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);

            let snapshot = GLOBAL_UI_STATE
                .get()
                .and_then(|s| s.lock().ok().map(|g| g.clone()))
                .unwrap_or_default();

            let bg_brush = CreateSolidBrush(COLORREF(0x00241E1E)); // #1E1E24 dark slate
            let sel_brush = CreateSolidBrush(COLORREF(0x00B06C2B)); // #2B6CB0 accent blue
            FillRect(hdc, &ps.rcPaint, bg_brush);

            let font_main: HFONT = CreateFontW(
                18,
                0,
                0,
                0,
                FW_SEMIBOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32,
                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                w!("Yu Gothic UI"),
            );
            let font_badge: HFONT = CreateFontW(
                13,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32,
                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                w!("Segoe UI"),
            );

            SetBkMode(hdc, TRANSPARENT);
            let old_font = SelectObject(hdc, font_main);

            let mut list_top = PADDING;
            if let Some(header_text) = build_effective_header(&snapshot) {
                SelectObject(hdc, font_badge);
                SetTextColor(hdc, COLORREF(0x00D8B480));
                let mut h_wide: Vec<u16> = header_text.encode_utf16().collect();
                let mut h_rect = RECT {
                    left: PADDING + 6,
                    top: PADDING,
                    right: POPUP_WIDTH - PADDING - 6,
                    bottom: PADDING + HEADER_HEIGHT,
                };
                DrawTextW(
                    hdc,
                    &mut h_wide,
                    &mut h_rect,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                list_top += HEADER_HEIGHT;
            }

            let page_start = (snapshot.selected_index / MAX_VISIBLE_ROWS) * MAX_VISIBLE_ROWS;
            for (row_idx, cand) in snapshot
                .candidates
                .iter()
                .skip(page_start)
                .take(MAX_VISIBLE_ROWS)
                .enumerate()
            {
                let abs_idx = page_start + row_idx;
                let top = list_top + (row_idx as i32) * ROW_HEIGHT;
                let row_rect = RECT {
                    left: PADDING,
                    top,
                    right: POPUP_WIDTH - PADDING,
                    bottom: top + ROW_HEIGHT,
                };

                let is_selected = abs_idx == snapshot.selected_index;
                if is_selected {
                    FillRect(hdc, &row_rect, sel_brush);
                }

                SelectObject(hdc, font_main);
                SetTextColor(
                    hdc,
                    if is_selected {
                        COLORREF(0x00FFFFFF)
                    } else {
                        COLORREF(0x00EAEAEA)
                    },
                );
                let label = format!("{}.  {}", row_idx + 1, cand.text);
                let mut wide: Vec<u16> = label.encode_utf16().collect();
                let mut text_rect = RECT {
                    left: row_rect.left + 8,
                    top: row_rect.top,
                    right: row_rect.right - 56,
                    bottom: row_rect.bottom,
                };
                DrawTextW(
                    hdc,
                    &mut wide,
                    &mut text_rect,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                SelectObject(hdc, font_badge);
                SetTextColor(
                    hdc,
                    if is_selected {
                        COLORREF(0x00E0F2FF)
                    } else {
                        COLORREF(0x00999999)
                    },
                );
                let badge = format!("[{}]", kind_badge(cand.label, &cand.text));
                let mut badge_wide: Vec<u16> = badge.encode_utf16().collect();
                let mut badge_rect = RECT {
                    left: row_rect.right - 52,
                    top: row_rect.top,
                    right: row_rect.right - 8,
                    bottom: row_rect.bottom,
                };
                DrawTextW(
                    hdc,
                    &mut badge_wide,
                    &mut badge_rect,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            SelectObject(hdc, old_font);
            let _ = DeleteObject(font_main);
            let _ = DeleteObject(font_badge);
            let _ = DeleteObject(bg_brush);
            let _ = DeleteObject(sel_brush);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
} // mod win_ui

#[cfg(all(windows, not(test)))]
pub use win_ui::{CandidateUiHandle, MAX_VISIBLE_ROWS};

#[cfg(any(not(windows), test))]
pub const MAX_VISIBLE_ROWS: usize = 7;

/// On macOS/Unix, candidate UI is rendered natively by `IMKCandidates` in the Swift frontend.
#[cfg(any(not(windows), test))]
#[derive(Clone)]
pub struct CandidateUiHandle;

#[cfg(any(not(windows), test))]
impl CandidateUiHandle {
    pub fn spawn() -> Self {
        Self
    }

    pub fn show(
        &self,
        _candidates: Vec<protocol::Candidate>,
        _selected_index: usize,
        _caret_rect: Option<protocol::CaretRect>,
        _header: Option<String>,
    ) {
    }

    pub fn hide(&self) {}
}
