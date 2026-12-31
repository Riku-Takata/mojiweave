//! Per-input-context recovery for Rust clients. No disk, clipboard or network storage.
use crate::{EngineRequest, EngineResponse};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub struct Resume {
    pub session_id: u64,
    pub snapshot: String,
    #[serde(default)]
    pub pending: String,
}

impl Resume {
    pub fn from_line(line: &str) -> Option<Self> {
        // Swift uses Resume. Rust embeds the same fields in a focus notification
        // so older engines reply PassThrough instead of waiting on an unknown verb.
        #[derive(Deserialize)]
        enum Request {
            Resume(Resume),
            FocusChanged {
                focused: bool,
                #[serde(flatten)]
                state: Resume,
            },
        }
        if !line.contains("\"snapshot\"") {
            return None;
        }
        match serde_json::from_str(line).ok()? {
            Request::Resume(state)
            | Request::FocusChanged {
                focused: true,
                state,
            } => Some(state),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct CompositionClient {
    session: Option<u64>,
    snapshot: Option<String>,
    displayed: String,
    pending: String,
    converting: bool,
    disconnected: bool,
    reset_needed: bool,
}

impl CompositionClient {
    pub fn disconnected(&mut self) {
        self.disconnected = true;
    }

    fn clear(&mut self) {
        self.snapshot = None;
        self.displayed.clear();
        self.pending.clear();
        self.converting = false;
    }

    fn recover(
        &mut self,
        id: u64,
        exchange: &mut impl FnMut(&str) -> Option<String>,
    ) -> Option<()> {
        if self.reset_needed {
            let reset = EngineRequest::Reset { session_id: id }
                .to_json_line()
                .ok()?;
            if exchange(&reset)?.trim() != "\"Cancel\"" {
                return None;
            }
            self.reset_needed = false;
        }
        if self.disconnected && (!self.displayed.is_empty() || !self.pending.is_empty()) {
            // Never replace text from an older server with only the new suffix.
            if self.snapshot.is_none() && !self.displayed.is_empty() {
                return None;
            }
            let message = serde_json::json!({"FocusChanged": {
                "session_id": id, "focused": true,
                "snapshot": self.snapshot.as_deref().unwrap_or(""),
                "pending": self.pending,
            }});
            let reply = exchange(&format!("{message}\n"))?;
            if serde_json::from_str::<serde_json::Value>(&reply).ok()?["restored"] != true {
                return None;
            }
        }
        self.disconnected = false;
        Some(())
    }

    fn remember(&mut self, line: &str) -> Option<EngineResponse> {
        let mut json: serde_json::Value = serde_json::from_str(line).ok()?;
        let snapshot = json
            .as_object_mut()
            .and_then(|m| m.values_mut().next())
            .and_then(|v| v.as_object_mut()?.remove("recovery"))
            .and_then(|v| match v {
                serde_json::Value::String(s) => Some(s),
                _ => None,
            });
        let response: EngineResponse = serde_json::from_value(json).ok()?;
        let next = match &response {
            EngineResponse::UpdateComposition {
                display_text,
                candidates,
                ..
            } => Some((display_text, !candidates.is_empty())),
            EngineResponse::CommitAndStart {
                next_display_text, ..
            } => Some((next_display_text, false)),
            EngineResponse::UndoCommit {
                restore_display, ..
            } => Some((restore_display, false)),
            EngineResponse::Commit { .. } | EngineResponse::Cancel => {
                self.clear();
                None
            }
            EngineResponse::PassThrough => None,
        };
        if let Some((text, converting)) = next {
            self.displayed.clone_from(text);
            self.pending.clear();
            self.snapshot = snapshot;
            self.converting = converting;
        }
        Some(response)
    }

    /// Exchange one NDJSON line at a time. The transport closes broken
    /// connections before returning None. Never retry a key without its prefix.
    pub fn send(
        &mut self,
        request: &EngineRequest,
        mut exchange: impl FnMut(&str) -> Option<String>,
    ) -> Option<EngineResponse> {
        let id = request.session_id();
        if self.session != Some(id) {
            *self = Self {
                session: Some(id),
                ..Self::default()
            };
        }
        let ending = matches!(
            request,
            EngineRequest::Reset { .. } | EngineRequest::FocusChanged { focused: false, .. }
        );
        if ending {
            self.clear();
            self.reset_needed = false;
        }
        let line = request.to_json_line().ok()?;
        for _ in 0..2 {
            if self.recover(id, &mut exchange).is_none() {
                break;
            }
            if let Some(reply) = exchange(&line).and_then(|s| self.remember(&s)) {
                return Some(reply);
            }
            self.disconnected = true;
        }
        self.disconnected = true;
        if ending {
            self.reset_needed = true;
        }
        self.offline(request)
    }

    fn offline(&mut self, request: &EngineRequest) -> Option<EngineResponse> {
        let EngineRequest::KeyDown {
            vkey,
            ch,
            ctrl: false,
            alt: false,
            ..
        } = request
        else {
            return None;
        };
        let active = !self.displayed.is_empty() || !self.pending.is_empty();
        match *vkey {
            13 | 27 if active => {
                let text = format!("{}{}", self.displayed, self.pending);
                self.clear();
                self.reset_needed = true;
                return Some(if *vkey == 13 {
                    EngineResponse::Commit { text }
                } else {
                    EngineResponse::Cancel
                });
            }
            8 if active => {
                self.pending.pop();
                if self.pending.is_empty() && self.displayed.is_empty() {
                    self.reset_needed = true;
                    return Some(EngineResponse::Cancel);
                }
            }
            _ => {
                if let Some(c) = ch.filter(char::is_ascii_graphic) {
                    if self.converting {
                        let commit_text = std::mem::take(&mut self.displayed);
                        self.clear();
                        self.reset_needed = true;
                        self.pending.push(c);
                        return Some(EngineResponse::CommitAndStart {
                            commit_text,
                            next_display_text: self.pending.clone(),
                        });
                    }
                    self.pending.push(c);
                } else if !active {
                    return None;
                }
            }
        }
        Some(EngineResponse::UpdateComposition {
            display_text: format!("{}{}", self.displayed, self.pending),
            candidates: vec![],
            selected_index: 0,
            clause_header: None,
            active_clause_utf16: None,
        })
    }
}
