use serde::{Deserialize, Serialize};

/// Named Pipe path used on Windows between `ime-tip` (TSF DLL) and `ime-engine` (local daemon).
pub const PIPE_NAME: &str = r"\\.\pipe\ai-ime-engine";

/// Unix Domain Socket path used on macOS between `AiIme.app` (InputMethodKit) and `ime-engine`.
pub const UNIX_SOCKET_PATH: &str = "/tmp/ai-ime-engine.sock";

/// Screen coordinates of the active composition/caret for positioning the candidate popup.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct CaretRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Surrounding text and caret geometry captured from the active TSF context.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextSnapshot {
    /// Text immediately before the caret (e.g. up to 100 chars).
    pub left_context: String,
    /// Optional active application hint (e.g. "Code.exe", "chrome.exe") for domain-aware conversion.
    pub app_name: Option<String>,
    /// Optional foreground window title (e.g. "sar_analysis.py - Visual Studio Code").
    #[serde(default)]
    pub window_title: Option<String>,
    /// Screen rectangle of the composition/caret (when available via `ITfContextView::GetTextExt`).
    #[serde(default)]
    pub caret_rect: Option<CaretRect>,
}

/// Request sent from the TSF DLL to the local engine daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EngineRequest {
    KeyDown {
        session_id: u64,
        vkey: u16,
        ch: Option<char>,
        shift: bool,
        ctrl: bool,
        alt: bool,
        context: ContextSnapshot,
    },
    FocusChanged {
        session_id: u64,
        focused: bool,
    },
    Reset {
        session_id: u64,
    },
    UndoLastCommit {
        session_id: u64,
    },
}

/// Single conversion candidate returned by the engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub text: String,
    pub label: CandidateKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CandidateKind {
    AiBest,
    RawAscii,
    Hiragana,
    Katakana,
    Kanji,
}

/// Response sent from the local engine daemon back to the TSF DLL.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EngineResponse {
    /// Key was not consumed by the IME; let the target app handle it.
    PassThrough,
    /// Update the active composition string (underlined text).
    UpdateComposition {
        display_text: String,
        candidates: Vec<Candidate>,
        selected_index: usize,
        #[serde(default)]
        clause_header: Option<String>,
        /// Optional UTF-16 `(start, len)` span of the currently focused clause for bold underline.
        #[serde(default)]
        active_clause_utf16: Option<(usize, usize)>,
    },
    /// Commit the text into the document and end the composition.
    Commit {
        text: String,
    },
    /// Commit the current converted text and immediately start a new composition with `next_display_text`.
    CommitAndStart {
        commit_text: String,
        next_display_text: String,
    },
    /// Undo the most recent commit by deleting `delete_utf16_len` units before caret and restoring composition.
    UndoCommit {
        delete_utf16_len: usize,
        restore_display: String,
    },
    /// Cancel and clear the current composition.
    Cancel,
}

impl EngineRequest {
    pub fn to_json_line(&self) -> Result<String, serde_json::Error> {
        let mut s = serde_json::to_string(self)?;
        s.push('\n');
        Ok(s)
    }
}

impl EngineResponse {
    pub fn to_json_line(&self) -> Result<String, serde_json::Error> {
        let mut s = serde_json::to_string(self)?;
        s.push('\n');
        Ok(s)
    }
}
