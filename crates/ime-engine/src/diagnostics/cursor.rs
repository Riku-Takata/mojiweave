use super::{now_ms, record};
use serde_json::json;
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorInfo, LoadCursorW, CURSORINFO, CURSOR_SHOWING, IDC_APPSTARTING, IDC_WAIT,
};

fn busy() -> Option<&'static str> {
    let mut info = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        GetCursorInfo(&mut info).ok()?;
        if info.flags == CURSOR_SHOWING {
            if info.hCursor == LoadCursorW(None, IDC_APPSTARTING).ok()? {
                return Some("appstarting");
            }
            if info.hCursor == LoadCursorW(None, IDC_WAIT).ok()? {
                return Some("wait");
            }
        }
    }
    Some("normal")
}

fn launches(previous: &mut HashSet<u32>) -> windows::core::Result<Vec<String>> {
    let mut current = HashSet::new();
    let mut names = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut next = Process32FirstW(snapshot, &mut entry);
        while next.is_ok() {
            let id = entry.th32ProcessID;
            current.insert(id);
            if !previous.is_empty() && !previous.contains(&id) && names.len() < 32 {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                names.push(String::from_utf16_lossy(&entry.szExeFile[..len]));
            }
            next = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot)?;
        if current.is_empty() {
            next?;
        }
    }
    *previous = current;
    Ok(names)
}

#[derive(Default)]
struct State {
    recent: VecDeque<(Instant, u128, Vec<String>)>,
    active: Option<(&'static str, Instant)>,
}

impl State {
    fn sample(
        &mut self,
        now: Instant,
        shape: &'static str,
        names: Vec<String>,
        mut emit: impl FnMut(serde_json::Value),
    ) {
        if !names.is_empty() {
            self.recent.push_back((now, now_ms(), names));
        }
        self.recent
            .retain(|(t, _, _)| now.duration_since(*t) < Duration::from_secs(5));
        let was_active = self.active.is_some();
        if let Some((kind, start)) = self.active {
            if kind != shape {
                emit(
                    json!({"event":"cursor_end","kind":kind,"elapsed_ms":now.duration_since(start).as_millis()}),
                );
                self.active = None;
            }
        }
        if shape != "normal" && self.active.is_none() {
            self.active = Some((shape, now));
            emit(json!({"event":"cursor_start","kind":shape}));
        }
        if shape != "normal" || was_active {
            for (_, ts, names) in self.recent.drain(..) {
                emit(json!({"event":"processes","observed_ms":ts,"names":names}));
            }
        }
    }
}

pub(super) fn monitor() {
    let mut state = State::default();
    let mut previous = HashSet::new();
    let mut failed = false;
    loop {
        let processes = launches(&mut previous);
        let shape = busy();
        let error = processes.is_err() || shape.is_none();
        if error && !failed {
            record(
                json!({"event":"monitor_error","cursor":shape.is_none(),"processes":processes.is_err()}),
            );
        }
        failed = error;
        if let Some(shape) = shape {
            state.sample(Instant::now(), shape, processes.unwrap_or_default(), record);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_recent_processes_and_transitions() {
        let mut state = State::default();
        let t = Instant::now();
        let mut events = vec![];
        for (sec, shape, name) in [
            (0, "normal", "old"),
            (5, "normal", "recent"),
            (6, "appstarting", "during"),
            (7, "appstarting", ""),
            (8, "normal", ""),
        ] {
            let names = if name.is_empty() {
                vec![]
            } else {
                vec![name.to_string()]
            };
            state.sample(t + Duration::from_secs(sec), shape, names, |e| {
                events.push(e)
            });
        }
        assert_eq!(events.len(), 4);
        assert_eq!(events[0]["event"], "cursor_start");
        assert_eq!(events[1]["names"][0], "recent");
        assert_eq!(events[2]["names"][0], "during");
        assert_eq!(events[3]["elapsed_ms"], 2000);
    }
    #[test]
    fn first_snapshot_is_a_baseline() {
        let mut previous = HashSet::new();
        assert!(launches(&mut previous).unwrap().is_empty());
        assert!(previous.contains(&std::process::id()));
    }
}
