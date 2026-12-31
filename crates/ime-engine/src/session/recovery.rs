//! Only the macOS input controller holds this snapshot. It is never persisted,
//! used as a prompt, or replayed as historical keystrokes.
use super::{EngineCore, EngineRequest, EngineResponse, SessionState};
use protocol::ContextSnapshot;
use serde::Deserialize;

#[derive(Deserialize)]
struct Resume {
    session_id: u64,
    snapshot: String,
    #[serde(default)]
    pending: String,
}

impl EngineCore {
    pub(crate) fn recoverable_response(&self, req: EngineRequest) -> serde_json::Result<String> {
        let id = match &req {
            EngineRequest::KeyDown { session_id, .. }
            | EngineRequest::UndoLastCommit { session_id }
            | EngineRequest::DeleteLearnedCandidate { session_id, .. } => *session_id,
            _ => return self.handle(req).to_json_line(),
        };
        let response = self.handle(req);
        if !matches!(
            response,
            EngineResponse::UpdateComposition { .. }
                | EngineResponse::CommitAndStart { .. }
                | EngineResponse::UndoCommit { .. }
        ) {
            return response.to_json_line();
        }
        let mut value = serde_json::to_value(response)?;
        if let Some(st) = self.sessions.lock().unwrap().get(&id) {
            if !st.raw_buffer.is_empty() {
                // Keep the payload opaque to Swift; encode it only on active responses.
                let snapshot = serde_json::to_string(&(id, st))?;
                if let Some(body) = value.as_object_mut().and_then(|m| m.values_mut().next()) {
                    body["recovery"] = snapshot.into();
                }
            }
        }
        let mut line = serde_json::to_string(&value)?;
        line.push('\n');
        Ok(line)
    }

    // Only attempt this optional macOS extension on a resume message.
    pub(crate) fn resume_request(&self, line: &str) -> Option<&'static str> {
        let payload = line.strip_prefix("{\"Resume\":")?.strip_suffix('}')?;
        let restored = serde_json::from_str::<Resume>(payload)
            .ok()
            .is_some_and(|r| self.resume(r));
        Some(if restored {
            "{\"restored\":true}\n"
        } else {
            "{\"restored\":false}\n"
        })
    }

    fn resume(&self, request: Resume) -> bool {
        let Ok((id, mut st)) = serde_json::from_str::<(u64, SessionState)>(&request.snapshot)
        else {
            return false;
        };
        if id != request.session_id
            || st.raw_buffer.is_empty()
            || !st.raw_buffer.is_ascii()
            || st.last_displayed.is_empty()
            || st.converting != !st.clauses.is_empty()
            || st.active_clause >= st.clauses.len().max(1)
            || st
                .clauses
                .iter()
                .any(|c| c.selected_index >= c.candidates.len() || c.current_text().is_empty())
            || st
                .prefixes
                .iter()
                .any(|p| p.end == 0 || p.end >= st.raw_buffer.len())
            || st.prefixes.windows(2).any(|p| p[0].end >= p[1].end)
            || (st.converting && !request.pending.is_empty())
            || !request.pending.bytes().all(|c| c.is_ascii_graphic())
        {
            return false;
        }
        let mut sessions = self.sessions.lock().unwrap();
        st.live_gen = sessions.get(&id).map_or(1, |s| s.live_gen.wrapping_add(1));
        self.clear_live_cache(id);
        // Only letters buffered while no socket existed are new. No history,
        // model requests, learning or commits during recovery.
        for ch in request.pending.chars() {
            st.extend_composition(ch);
            st.last_displayed =
                self.render_composition(&mut st, id, &ContextSnapshot::default(), false);
        }
        sessions.insert(id, st);
        true
    }
}
