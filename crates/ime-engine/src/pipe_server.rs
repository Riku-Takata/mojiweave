use std::io::{BufRead, BufReader, Write};
use std::sync::Arc;
use std::thread;

use protocol::EngineRequest;

use crate::session::EngineCore;

pub(crate) fn serve_stream<R: std::io::Read, W: Write>(
    reader_stream: R,
    mut writer: W,
    core: Arc<EngineCore>,
) {
    #[cfg(windows)]
    let mut guard = WindowsComposition::default();
    let mut reader = BufReader::new(reader_stream);
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                #[cfg(windows)]
                if trimmed.contains("\"snapshot\"") && !guard.acquire() {
                    break;
                }
                if let Some(reply) = core.resume_request(trimmed) {
                    if writer
                        .write_all(reply.as_bytes())
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                match serde_json::from_str::<EngineRequest>(trimmed) {
                    Ok(req) => {
                        #[cfg(not(windows))]
                        let line = core.recoverable_response(req);
                        #[cfg(windows)]
                        let line = guard.handle(&core, req);
                        if let Ok(json_line) = line {
                            if writer.write_all(json_line.as_bytes()).is_err() {
                                break;
                            }
                            let _ = writer.flush();
                        }
                    }
                    Err(err) => {
                        eprintln!("[IPC] invalid request JSON: {err}");
                    }
                }
            }
            Err(_) => break,
        }
    }
}

// A TSF pipe belongs to one text service. Closing a crashed client's pipe
// releases its shared handle even if no focus-loss message arrived.
#[cfg(windows)]
#[derive(Default)]
struct WindowsComposition(Option<std::fs::File>);

#[cfg(windows)]
impl WindowsComposition {
    fn acquire(&mut self) -> bool {
        if self.0.is_none() {
            let dir = crate::paths::app_root_dir().join("logs");
            let _ = std::fs::create_dir_all(&dir);
            match std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("composition.lock"))
            {
                Ok(file) => self.0 = Some(file),
                // The installer owns the exclusive handle during replacement.
                Err(e) if e.raw_os_error() == Some(32) => return false,
                Err(_) => {}
            }
        }
        true
    }

    fn handle(&mut self, core: &EngineCore, request: EngineRequest) -> serde_json::Result<String> {
        use protocol::EngineResponse;
        let id = request.session_id();
        let ending = matches!(
            request,
            EngineRequest::FocusChanged { focused: false, .. } | EngineRequest::Reset { .. }
        );
        let was_active = self.0.is_some();
        if matches!(
            request,
            EngineRequest::KeyDown { .. } | EngineRequest::UndoLastCommit { .. }
        ) && !self.acquire()
        {
            return EngineResponse::PassThrough.to_json_line();
        }
        let response = core.handle(request);
        if ending
            || matches!(
                response,
                EngineResponse::Commit { .. } | EngineResponse::Cancel
            )
            || (!was_active && matches!(response, EngineResponse::PassThrough))
        {
            self.0 = None;
        }
        core.response_with_snapshot(id, response)
    }
}

#[cfg(windows)]
pub fn run_ipc_server(core: Arc<EngineCore>) -> Result<(), String> {
    use std::ffi::c_void;
    use std::os::windows::io::FromRawHandle;

    use protocol::PIPE_NAME;
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{
        GetLastError, LocalFree, ERROR_PIPE_CONNECTED, HLOCAL, INVALID_HANDLE_VALUE,
    };
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    /// SDDL allowing both standard desktop apps (WD = Everyone) and UWP/AppContainer apps
    /// (AC = All Application Packages) at Low Integrity Level (LW) to connect to the pipe.
    const PIPE_SDDL: &str = "S:(ML;;NW;;;LW)D:(A;;GA;;;WD)(A;;GA;;;AC)";

    let pipe_name = HSTRING::from(PIPE_NAME);
    let sddl = HSTRING::from(PIPE_SDDL);

    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .map_err(|e| e.to_string())?;
    }

    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };

    loop {
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(pipe_name.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                16 * 1024,
                16 * 1024,
                0,
                Some(&sa),
            )
        };

        if handle == INVALID_HANDLE_VALUE {
            unsafe {
                let _ = LocalFree(HLOCAL(sd.0));
            }
            return Err(windows::core::Error::from_win32().to_string());
        }

        let connected = unsafe { ConnectNamedPipe(handle, None) };
        let ok = match connected {
            Ok(()) => true,
            Err(_) => unsafe { GetLastError() == ERROR_PIPE_CONNECTED },
        };

        if !ok {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
            continue;
        }

        let core_clone = core.clone();
        let raw_handle = handle.0 as usize;
        thread::spawn(move || {
            let file = unsafe { std::fs::File::from_raw_handle(raw_handle as *mut c_void) };
            let Ok(writer) = file.try_clone() else {
                return;
            };
            serve_stream(file, writer, core_clone);
        });
    }
}

#[cfg(unix)]
pub fn run_ipc_server(core: Arc<EngineCore>) -> Result<(), String> {
    use std::os::unix::net::UnixListener;

    use protocol::UNIX_SOCKET_PATH;

    let _ = std::fs::remove_file(UNIX_SOCKET_PATH);
    let listener = UnixListener::bind(UNIX_SOCKET_PATH).map_err(|e| e.to_string())?;

    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(UNIX_SOCKET_PATH, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }

    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        let Ok(writer) = stream.try_clone() else {
            continue;
        };
        let core_clone = core.clone();
        thread::spawn(move || {
            serve_stream(stream, writer, core_clone);
        });
    }
    Ok(())
}
