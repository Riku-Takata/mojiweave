use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::{HMODULE, MAX_PATH};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};

static NEXT_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
static CURRENT_EXE_NAME: OnceLock<String> = OnceLock::new();
static IS_PASSTHROUGH_HOST: OnceLock<bool> = OnceLock::new();

pub(super) fn current_exe_name() -> &'static str {
    CURRENT_EXE_NAME
        .get_or_init(|| {
            let mut buf = [0u16; MAX_PATH as usize];
            let len = unsafe { GetModuleFileNameW(HMODULE::default(), &mut buf) } as usize;
            if len == 0 {
                return String::new();
            }
            let full = String::from_utf16_lossy(&buf[..len]);
            full.rsplit(['\\', '/']).next().unwrap_or("").to_string()
        })
        .as_str()
}

pub(super) fn is_passthrough_host() -> bool {
    *IS_PASSTHROUGH_HOST.get_or_init(|| {
        let exe = current_exe_name().to_ascii_lowercase();
        matches!(
            exe.as_str(),
            "mstsc.exe"
                | "msrdc.exe"
                | "windowsapp.exe"
                | "vmconnect.exe"
                | "vmware.exe"
                | "vmware-vmx.exe"
                | "virtualboxvm.exe"
                | "parsec.exe"
                | "rustdesk.exe"
                | "anydesk.exe"
                | "moonlight.exe"
                | "vncviewer.exe"
        )
    })
}

pub(super) fn foreground_window_title() -> Option<String> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
    if len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len]))
}

pub(super) fn is_passthrough_window_title() -> bool {
    let Some(title) = foreground_window_title() else {
        return false;
    };
    let lower = title.to_ascii_lowercase();
    title.contains("リモート デスクトップ")
        || title.contains("リモートデスクトップ")
        || lower.contains("remote desktop")
        || lower.contains("novnc")
}

pub(super) fn alloc_session_id() -> u64 {
    let pid = std::process::id() as u64;
    let seq = NEXT_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    (pid << 32) | (seq & 0xFFFF_FFFF)
}
