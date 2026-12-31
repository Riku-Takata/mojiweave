use std::cell::{Cell, RefCell};
use std::rc::Rc;

use protocol::EngineRequest;
use windows::core::{Interface, IUnknown, Result, GUID, VARIANT};
use windows::Win32::UI::TextServices::{
    ITfCompartment, ITfCompartmentEventSink, ITfCompartmentEventSink_Impl, ITfCompartmentMgr,
    ITfContext, ITfDocumentMgr, ITfEditSession, ITfSource, ITfThreadMgr, ITfThreadMgrEventSink,
    ITfThreadMgrEventSink_Impl, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
    GUID_COMPARTMENT_KEYBOARD_INPUTMODE_SENTENCE, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
    TF_CONVERSIONMODE_FULLSHAPE, TF_CONVERSIONMODE_NATIVE, TF_CONVERSIONMODE_ROMAN,
    TF_ES_ASYNCDONTCARE, TF_ES_READWRITE, TF_SENTENCEMODE_PHRASEPREDICT,
};

use crate::edit_session::{CompositionEditSession, EditAction};

use super::TextService_Impl;

pub(super) const DEFAULT_CONVERSION: u32 =
    TF_CONVERSIONMODE_NATIVE | TF_CONVERSIONMODE_FULLSHAPE | TF_CONVERSIONMODE_ROMAN;

pub(super) fn input_enabled(open: i32, conversion: i32) -> bool {
    open == 1 && conversion as u32 & TF_CONVERSIONMODE_NATIVE != 0
}

impl TextService_Impl {
    pub(super) fn subscribe(&self, source: ITfSource, iid: &GUID) -> Result<()> {
        let sink: IUnknown = unsafe { self.cast()? };
        let cookie = unsafe { source.AdviseSink(iid, &sink)? };
        self.state.borrow_mut().subscriptions.push((source, cookie));
        Ok(())
    }

    pub(super) fn initialize_modes(&self, tm: &ITfThreadMgr, tid: u32) -> Result<()> {
        let mgr: ITfCompartmentMgr = tm.cast()?;
        let open = unsafe { mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)? };
        let conversion =
            unsafe { mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION)? };
        let sentence =
            unsafe { mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_INPUTMODE_SENTENCE)? };
        unsafe {
            conversion.SetValue(tid, &VARIANT::from(DEFAULT_CONVERSION as i32))?;
            sentence.SetValue(tid, &VARIANT::from(TF_SENTENCEMODE_PHRASEPREDICT as i32))?;
            open.SetValue(tid, &VARIANT::from(1i32))?;
        }
        for compartment in [open, conversion] {
            self.subscribe(compartment.cast()?, &ITfCompartmentEventSink::IID)?;
        }
        self.subscribe(tm.cast()?, &ITfThreadMgrEventSink::IID)?;
        self.refresh_modes()
    }

    pub(super) fn refresh_modes(&self) -> Result<()> {
        let Some(tm) = self.state.borrow().thread_mgr.clone() else {
            return Ok(());
        };
        let mgr: ITfCompartmentMgr = tm.cast()?;
        let read = |guid: &GUID| -> Result<i32> {
            let compartment: ITfCompartment = unsafe { mgr.GetCompartment(guid)? };
            i32::try_from(&unsafe { compartment.GetValue()? })
        };
        self.set_enabled(input_enabled(
            read(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)?,
            read(&GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION)?,
        ))
    }

    pub(super) fn set_enabled(&self, enabled: bool) -> Result<()> {
        let was_enabled = std::mem::replace(&mut self.state.borrow_mut().enabled, enabled);
        if was_enabled && !enabled {
            self.reset_input()?;
        }
        Ok(())
    }

    pub(super) fn reset_input(&self) -> Result<()> {
        let client_id = {
            let mut st = self.state.borrow_mut();
            st.active_edits.set(false);
            st.active_edits = Rc::new(Cell::new(true));
            st.consumed_keys.clear();
            st.composing = false;
            st.has_undoable_commit = false;
            st.fallback_buffer.clear();
            let session_id = st.session_id;
            let _ = st.pipe.send(&EngineRequest::Reset { session_id });
            st.client_id
        };
        // Keep cancellation separate from any new composition started before the edit runs.
        let old = self.composition.borrow_mut().take();
        if let Some(comp) = old {
            let context = unsafe { comp.GetRange()?.GetContext()? };
            let session: ITfEditSession = CompositionEditSession::new(
                Rc::new(Cell::new(true)),
                context.clone(),
                Rc::new(RefCell::new(Some(comp))),
                unsafe { self.cast()? },
                EditAction::Cancel,
            )
            .into();
            unsafe {
                context
                    .RequestEditSession(client_id, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)?
                    .ok()?;
            }
        }
        Ok(())
    }
}

impl ITfCompartmentEventSink_Impl for TextService_Impl {
    fn OnChange(&self, _: *const GUID) -> Result<()> {
        self.refresh_modes()
    }
}

impl ITfThreadMgrEventSink_Impl for TextService_Impl {
    fn OnInitDocumentMgr(&self, _: Option<&ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnUninitDocumentMgr(&self, _: Option<&ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnSetFocus(
        &self,
        current: Option<&ITfDocumentMgr>,
        previous: Option<&ITfDocumentMgr>,
    ) -> Result<()> {
        if current != previous {
            self.reset_input()?;
        }
        self.refresh_modes()
    }

    fn OnPushContext(&self, context: Option<&ITfContext>) -> Result<()> {
        let tm = self.state.borrow().thread_mgr.clone();
        if let (Some(tm), Some(context)) = (tm, context) {
            if let (Ok(focus), Ok(owner)) =
                (unsafe { tm.GetFocus() }, unsafe { context.GetDocumentMgr() })
            {
                if focus != owner {
                    return Ok(());
                }
                self.reset_input()?;
            }
        }
        Ok(())
    }

    fn OnPopContext(&self, context: Option<&ITfContext>) -> Result<()> {
        // A popped context may already be detached from its document manager.
        if let Some(context) = context {
            if unsafe { context.GetDocumentMgr() }.is_err() {
                return self.reset_input();
            }
        }
        self.OnPushContext(context)
    }
}
