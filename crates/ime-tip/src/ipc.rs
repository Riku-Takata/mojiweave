use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::FromRawHandle;

use protocol::{EngineRequest, EngineResponse, PIPE_NAME};
use windows::core::{HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING,
};

use windows::Win32::System::Pipes::WaitNamedPipeW;

pub struct PipeClient {
    reader: Option<BufReader<File>>,
    writer: Option<File>,
}

impl Default for PipeClient {
    fn default() -> Self {
        Self {
            reader: None,
            writer: None,
        }
    }
}

impl PipeClient {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_connected(&mut self) -> bool {
        if self.reader.is_some() && self.writer.is_some() {
            return true;
        }
        let pipe_name = HSTRING::from(PIPE_NAME);
        let open = || unsafe {
            CreateFileW(
                PCWSTR(pipe_name.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        };

        let handle = match open() {
            Err(error) if error.code() == HRESULT::from_win32(ERROR_PIPE_BUSY.0) => {
                if !unsafe { WaitNamedPipeW(PCWSTR(pipe_name.as_ptr()), 20) }.as_bool() {
                    return false;
                }
                open()
            }
            result => result,
        };
        let Ok(handle) = handle else {
            return false;
        };
        if handle == INVALID_HANDLE_VALUE {
            return false;
        }

        let file = unsafe { File::from_raw_handle(handle.0 as *mut _) };
        let Ok(writer) = file.try_clone() else {
            return false;
        };
        self.reader = Some(BufReader::new(file));
        self.writer = Some(writer);
        true
    }

    pub fn disconnect(&mut self) {
        self.reader = None;
        self.writer = None;
    }

    fn send_once(&mut self, payload: &str) -> Option<EngineResponse> {
        if !self.ensure_connected() {
            return None;
        }

        let write_ok = self
            .writer
            .as_mut()
            .and_then(|w| w.write_all(payload.as_bytes()).and_then(|_| w.flush()).ok())
            .is_some();

        if !write_ok {
            self.disconnect();
            return None;
        }

        let mut line = String::new();
        let read_ok = self
            .reader
            .as_mut()
            .and_then(|r| r.read_line(&mut line).ok())
            .filter(|&n| n > 0)
            .is_some();

        if !read_ok {
            self.disconnect();
            return None;
        }

        serde_json::from_str::<EngineResponse>(line.trim()).ok()
    }

    /// Sends a request to `ime-engine.exe` and waits for the NDJSON response.
    /// Automatically retries once on a stale/broken pipe so the first keystroke is never dropped!
    pub fn send(&mut self, req: &EngineRequest) -> Option<EngineResponse> {
        let payload = req.to_json_line().ok()?;
        let had_existing = self.writer.is_some();
        if let Some(resp) = self.send_once(&payload) {
            return Some(resp);
        }
        // If we failed on a previously open (stale) pipe handle, reconnect and retry once immediately.
        if had_existing {
            return self.send_once(&payload);
        }
        None
    }
}
