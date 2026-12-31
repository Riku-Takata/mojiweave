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

#[derive(Default)]
pub struct PipeClient {
    recovery: protocol::recovery::CompositionClient,
    #[cfg(test)]
    test_name: Option<String>,
    reader: Option<BufReader<File>>,
    writer: Option<File>,
}

impl PipeClient {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_connected(&mut self) -> bool {
        if self.reader.is_some() && self.writer.is_some() {
            return true;
        }
        #[cfg(test)]
        let name = self.test_name.as_deref().unwrap_or(PIPE_NAME);
        #[cfg(not(test))]
        let name = PIPE_NAME;
        let pipe_name = HSTRING::from(name);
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
        self.recovery.disconnected();
        self.reader = None;
        self.writer = None;
    }

    fn send_once(&mut self, payload: &str) -> Option<String> {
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

        Some(line)
    }

    pub fn send(&mut self, req: &EngineRequest) -> Option<EngineResponse> {
        let mut client = std::mem::take(&mut self.recovery);
        let response = client.send(req, |line| self.send_once(line));
        self.recovery = client;
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ContextSnapshot;
    use std::sync::mpsc;
    use std::time::Duration;
    use windows::Win32::Foundation::ERROR_PIPE_CONNECTED;
    use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    fn test_pipe(label: &str) -> (PipeClient, String) {
        let name = format!(r"\\.\pipe\mojiweave-test-{}-{label}", std::process::id());
        let client = PipeClient {
            test_name: Some(name.clone()),
            ..Default::default()
        };
        (client, name)
    }

    fn accept(name: &str, ready: &mpsc::Sender<()>) -> File {
        let name = HSTRING::from(name);
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                2,
                4096,
                4096,
                0,
                None,
            )
        };
        assert_ne!(handle, INVALID_HANDLE_VALUE);
        let file = unsafe { File::from_raw_handle(handle.0 as *mut _) };
        ready.send(()).unwrap();
        if let Err(e) = unsafe { ConnectNamedPipe(handle, None) } {
            assert_eq!(e.code(), HRESULT::from_win32(ERROR_PIPE_CONNECTED.0));
        }
        file
    }

    #[test]
    fn composition_updates_reach_windows_edit_action() {
        use crate::edit_session::EditAction;
        use crate::text_service::composition_update;
        let (mut client, name) = test_pipe("preview");
        let (ready, receive) = mpsc::channel();
        let steps = include_str!("../../ime-engine/testdata/composition.tsv");
        let server = std::thread::spawn(move || {
            let mut file = accept(&name, &ready);
            let mut lines = BufReader::new(file.try_clone().unwrap()).lines();
            for step in steps.lines() {
                let (key, text) = step.split_once('\t').unwrap();
                let line = lines.next().unwrap().unwrap();
                let request: EngineRequest = serde_json::from_str(&line).unwrap();
                let EngineRequest::KeyDown { session_id, ch, .. } = request else {
                    panic!("expected a key event");
                };
                assert_eq!(session_id, 1);
                assert_eq!(ch, Some(key.parse::<char>().unwrap()));
                let reply = EngineResponse::UpdateComposition {
                    display_text: text.into(),
                    candidates: vec![],
                    selected_index: 0,
                    clause_header: None,
                    active_clause_utf16: None,
                };
                file.write_all(reply.to_json_line().unwrap().as_bytes()).unwrap();
            }
        });
        receive.recv_timeout(Duration::from_secs(10)).unwrap();
        for step in steps.lines() {
            let (key, expected) = step.split_once('\t').unwrap();
            let ch = key.parse::<char>().unwrap();
            let response = client.send(&EngineRequest::KeyDown {
                session_id: 1,
                vkey: ch.to_ascii_uppercase() as u16,
                ch: Some(ch),
                shift: false,
                alt: false,
                ctrl: false,
                context: ContextSnapshot::default(),
            });
            let Some(EngineResponse::UpdateComposition {
                display_text,
                active_clause_utf16,
                ..
            }) = response else {
                panic!("missing composition for {key}");
            };
            let action = composition_update(display_text, active_clause_utf16, 1, 2);
            assert!(matches!(action, EditAction::UpdateComposition {
                text, active_clause_utf16: None, input_atom: 1, target_atom: 2
            } if text == expected));
        }
        server.join().unwrap();
    }

    #[test]
    fn stale_named_pipe_restores_before_sending_new_key() {
        let (mut client, name) = test_pipe("restore");
        let (ready, receive) = mpsc::channel();
        let (received, close) = mpsc::channel();
        let wait = Duration::from_secs(10);
        let server = std::thread::spawn(move || {
            for n in 0..2 {
                let mut file = accept(&name, &ready);
                let mut lines = BufReader::new(file.try_clone().unwrap()).lines();
                if n == 1 {
                    let line = lines.next().unwrap().unwrap();
                    let restore = protocol::recovery::Resume::from_line(&line).unwrap();
                    assert_eq!(restore.snapshot, "checkpoint");
                    assert_eq!(restore.session_id, 91);
                    file.write_all(b"{\"restored\":true}\n").unwrap();
                }
                let line = lines.next().unwrap().unwrap();
                let req = serde_json::from_str::<EngineRequest>(&line).unwrap();
                assert!(
                    matches!(req, EngineRequest::KeyDown { ch: Some(c), .. } if c == ['k','a'][n])
                );
                let reply = serde_json::json!({"UpdateComposition": {
                    "display_text": (["k", "か"][n]), "selected_index": 0,
                    "candidates": [], "recovery": "checkpoint"
                }});
                writeln!(file, "{reply}").unwrap();
                close.recv_timeout(wait).unwrap();
            }
        });
        for (c, expected) in [('k', "k"), ('a', "か")] {
            receive.recv_timeout(wait).unwrap();
            let response = client.send(&EngineRequest::KeyDown {
                session_id: 91,
                vkey: c as u16,
                ch: Some(c),
                shift: false,
                alt: false,
                ctrl: false,
                context: ContextSnapshot::default(),
            });
            assert!(
                matches!(response, Some(EngineResponse::UpdateComposition { display_text, .. }) if display_text == expected)
            );
            received.send(()).unwrap();
        }
        server.join().unwrap();
    }
}
