//! Only the active input client holds this snapshot. It is never persisted,
//! used as a prompt, or replayed as historical keystrokes.
use super::{EngineCore, EngineRequest, EngineResponse, SessionState};
use protocol::recovery::Resume;
use protocol::ContextSnapshot;

impl EngineCore {
    #[cfg(any(not(windows), test))]
    pub(crate) fn recoverable_response(&self, req: EngineRequest) -> serde_json::Result<String> {
        let id = req.session_id();
        self.response_with_snapshot(id, self.handle(req))
    }

    pub(crate) fn response_with_snapshot(
        &self,
        id: u64,
        response: EngineResponse,
    ) -> serde_json::Result<String> {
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
                // Keep the payload opaque to the client; encode it only on active responses.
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

    pub(crate) fn resume_request(&self, line: &str) -> Option<&'static str> {
        let restored = self.resume(Resume::from_line(line)?);
        Some(if restored {
            "{\"restored\":true}\n"
        } else {
            "{\"restored\":false}\n"
        })
    }

    fn resume(&self, request: Resume) -> bool {
        let id = request.session_id;
        let mut st = if request.snapshot.is_empty() {
            // The user started typing before the replacement engine was ready.
            if request.pending.is_empty() {
                return false;
            }
            SessionState::default()
        } else {
            let Ok((owner, state)) = serde_json::from_str::<(u64, SessionState)>(&request.snapshot)
            else {
                return false;
            };
            if owner != id
                || state.raw_buffer.is_empty()
                || !state.raw_buffer.is_ascii()
                || state.last_displayed.is_empty()
            {
                return false;
            }
            state
        };
        if st.converting == st.clauses.is_empty()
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
