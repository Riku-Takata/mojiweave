use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use protocol::{CaretRect, ContextSnapshot, EngineRequest, EngineResponse};
use windows::core::{implement, Interface, IUnknown, Result, GUID, VARIANT};
use windows::Win32::Foundation::{BOOL, E_INVALIDARG, FALSE, HMODULE, LPARAM, MAX_PATH, TRUE, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardState, ToUnicode, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE,
    VK_LEFT, VK_LWIN, VK_MENU, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::TextServices::{
    ITfCompartment, ITfCompartmentMgr, ITfCompartmentEventSink, ITfCompartmentEventSink_Impl,
    ITfDocumentMgr, ITfSource, ITfThreadMgrEventSink, ITfThreadMgrEventSink_Impl,
    GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
    GUID_COMPARTMENT_KEYBOARD_INPUTMODE_SENTENCE, TF_CONVERSIONMODE_NATIVE,
    TF_CONVERSIONMODE_FULLSHAPE, TF_CONVERSIONMODE_ROMAN, TF_SENTENCEMODE_PHRASEPREDICT,
    CLSID_TF_CategoryMgr, IEnumTfDisplayAttributeInfo, ITfCategoryMgr, ITfComposition,
    ITfCompositionSink, ITfCompositionSink_Impl, ITfContext, ITfDisplayAttributeInfo,
    ITfDisplayAttributeProvider, ITfDisplayAttributeProvider_Impl, ITfEditSession, ITfKeyEventSink,
    ITfKeyEventSink_Impl, ITfKeystrokeMgr, ITfTextInputProcessorEx, ITfTextInputProcessorEx_Impl,
    ITfTextInputProcessor_Impl, ITfThreadMgr, TF_ES_ASYNCDONTCARE, TF_ES_READ, TF_ES_READWRITE,
    TF_ES_SYNC,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};

use crate::display_attr::{DisplayAttributeInfo, EnumDisplayAttributeInfo};
use crate::edit_session::{CompositionEditSession, EditAction, ReadContextEditSession};
use crate::guid::{GUID_ATTR_INPUT, GUID_ATTR_TARGET_CONVERTED};
use crate::ipc::PipeClient;
use crate::{dll_add_ref, dll_release};

static NEXT_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
static CURRENT_EXE_NAME: OnceLock<String> = OnceLock::new();
static IS_PASSTHROUGH_HOST: OnceLock<bool> = OnceLock::new();

fn current_exe_name() -> &'static str {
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

fn is_passthrough_host() -> bool {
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

fn foreground_window_title() -> Option<String> {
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

fn is_passthrough_window_title() -> bool {
    let Some(title) = foreground_window_title() else {
        return false;
    };
    let lower = title.to_ascii_lowercase();
    title.contains("リモート デスクトップ")
        || title.contains("リモートデスクトップ")
        || lower.contains("remote desktop")
        || lower.contains("novnc")
}

fn alloc_session_id() -> u64 {
    let pid = std::process::id() as u64;
    let seq = NEXT_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    (pid << 32) | (seq & 0xFFFF_FFFF)
}

const DEFAULT_CONVERSION: u32 =
    TF_CONVERSIONMODE_NATIVE | TF_CONVERSIONMODE_FULLSHAPE | TF_CONVERSIONMODE_ROMAN;

fn input_enabled(open: i32, conversion: i32) -> bool {
    open == 1 && conversion as u32 & TF_CONVERSIONMODE_NATIVE != 0
}

struct State {
    enabled: bool,
    subscriptions: Vec<(ITfSource, u32)>,
    active_edits: Rc<Cell<bool>>,
    session_id: u64,
    thread_mgr: Option<ITfThreadMgr>,
    client_id: u32,
    composing: bool,
    has_undoable_commit: bool,
    input_attr_atom: u32,
    target_attr_atom: u32,
    consumed_keys: HashSet<u16>,
    fallback_buffer: String,
    pipe: PipeClient,
}

impl Default for State {
    fn default() -> Self {
        Self {
            session_id: alloc_session_id(),
            enabled: true,
            subscriptions: Vec::new(),
            active_edits: Rc::new(Cell::new(true)),
            thread_mgr: None,
            client_id: 0,
            composing: false,
            has_undoable_commit: false,
            input_attr_atom: 0,
            target_attr_atom: 0,
            consumed_keys: HashSet::new(),
            fallback_buffer: String::new(),
            pipe: PipeClient::new(),
        }
    }
}

#[implement(
    ITfTextInputProcessorEx,
    ITfKeyEventSink,
    ITfThreadMgrEventSink,
    ITfCompartmentEventSink,
    ITfCompositionSink,
    ITfDisplayAttributeProvider
)]
pub struct TextService {
    state: RefCell<State>,
    composition: Rc<RefCell<Option<ITfComposition>>>,
}

impl TextService {
    pub fn new() -> Self {
        dll_add_ref();
        Self {
            state: RefCell::new(State::default()),
            composition: Rc::new(RefCell::new(None)),
        }
    }

    fn is_key_down(vk: i32) -> bool {
        unsafe { (GetKeyState(vk) as u16 & 0x8000) != 0 }
    }

    /// Translates virtual key + scancode using the active Windows keyboard layout (full JIS 106/109
    /// & US 101 support for all letters, digits, brackets `「」()`, `!`, `?`, `@`, `+`, `=`, etc.).
    fn vkey_to_char(vkey: u16, lparam: LPARAM) -> Option<char> {
        let mut key_state = [0u8; 256];
        unsafe {
            if GetKeyboardState(&mut key_state).is_err() {
                return None;
            }
        }
        // Clear Ctrl/Alt bits in our snapshot just in case; callers already filter shortcuts
        key_state[VK_CONTROL.0 as usize] = 0;
        key_state[VK_MENU.0 as usize] = 0;

        let scancode = ((lparam.0 >> 16) & 0xFF) as u32;
        let mut buf = [0u16; 4];
        let count = unsafe { ToUnicode(vkey as u32, scancode, Some(&key_state), &mut buf, 0x4) };
        if count == 1 {
            let ch = char::from_u32(buf[0] as u32)?;
            // Printable ASCII characters excluding space (Space is handled separately)
            if ch.is_ascii_graphic() {
                return Some(ch);
            }
        }
        None
    }

    fn is_undo_shortcut(&self, vkey: u16) -> bool {
        !self.state.borrow().composing
            && self.state.borrow().has_undoable_commit
            && vkey == VK_BACK.0
            && Self::is_key_down(VK_CONTROL.0 as i32)
            && !Self::is_key_down(VK_MENU.0 as i32)
            && !Self::is_key_down(VK_SHIFT.0 as i32)
            && !Self::is_key_down(VK_LWIN.0 as i32)
            && !Self::is_key_down(VK_RWIN.0 as i32)
    }

    fn should_consume_key(&self, vkey: u16, lparam: LPARAM) -> bool {
        if !self.state.borrow().enabled {
            return false;
        }
        if is_passthrough_host() || is_passthrough_window_title() {
            return false;
        }

        // Ctrl+Backspace right after a commit restores the previous composition for re-conversion!
        if self.is_undo_shortcut(vkey) {
            return true;
        }

        if Self::is_key_down(VK_CONTROL.0 as i32)
            || Self::is_key_down(VK_MENU.0 as i32)
            || Self::is_key_down(VK_LWIN.0 as i32)
            || Self::is_key_down(VK_RWIN.0 as i32)
        {
            return false;
        }

        let shift = Self::is_key_down(VK_SHIFT.0 as i32);
        let composing = self.state.borrow().composing;

        if Self::vkey_to_char(vkey, lparam).is_some() {
            return true;
        }

        // Shift+Space when not composing inserts a full-width space (　)
        if !composing && shift && vkey == VK_SPACE.0 {
            return true;
        }

        if composing {
            matches!(
                vkey,
                x if x == VK_BACK.0
                    || (shift && x == VK_DELETE.0)
                    || x == VK_RETURN.0
                    || x == VK_ESCAPE.0
                    || x == VK_SPACE.0
                    || x == VK_TAB.0
                    || x == VK_LEFT.0
                    || x == VK_RIGHT.0
                    || x == VK_UP.0
                    || x == VK_DOWN.0
            )
        } else {
            false
        }
    }

    fn handle_key_down(&self, context: &ITfContext, vkey: u16, lparam: LPARAM) -> Result<BOOL> {
        let sink: ITfCompositionSink = unsafe { self.cast()? };
        let (input_atom, target_atom, client_id) = {
            let st = self.state.borrow();
            (st.input_attr_atom, st.target_attr_atom, st.client_id)
        };

        // Handle Ctrl+Backspace undo of the last commit
        if self.is_undo_shortcut(vkey) {
            let resp = {
                let mut st = self.state.borrow_mut();
                let sid = st.session_id;
                st.pipe.send(&EngineRequest::UndoLastCommit { session_id: sid })
            };
            if let Some(EngineResponse::UndoCommit {
                delete_utf16_len,
                restore_display,
            }) = resp
            {
                {
                    let mut st = self.state.borrow_mut();
                    st.composing = true;
                    st.has_undoable_commit = false;
                }
                self.request_edit(
                    context,
                    sink,
                    EditAction::UndoCommit {
                        delete_utf16_len,
                        restore_display,
                        input_atom,
                    },
                )?;
                return Ok(TRUE);
            }
            return Ok(FALSE);
        }

        let shift = TextService::is_key_down(VK_SHIFT.0 as i32);
        let ctrl = TextService::is_key_down(VK_CONTROL.0 as i32);
        let alt = TextService::is_key_down(VK_MENU.0 as i32);
        let ch = TextService::vkey_to_char(vkey, lparam);

        let (left_context, caret_rect, window_title) = if vkey == VK_SPACE.0 || vkey == VK_TAB.0 {
            let (lc, cr) = self.read_context_snapshot(context);
            (lc, cr, foreground_window_title())
        } else if vkey == VK_RETURN.0 {
            (String::new(), None, foreground_window_title())
        } else {
            (String::new(), None, None)
        };

        let app_name = {
            let name = current_exe_name();
            if name.is_empty() {
                None
            } else {
                Some(name.to_string())
            }
        };

        let response = {
            let mut st = self.state.borrow_mut();
            let req = EngineRequest::KeyDown {
                session_id: st.session_id,
                vkey,
                ch,
                shift,
                ctrl,
                alt,
                context: ContextSnapshot {
                    left_context,
                    app_name,
                    window_title,
                    caret_rect,
                },
            };
            let response = st.pipe.send(&req);
            if response.is_some() {
                st.fallback_buffer.clear();
            }
            response
        };

        match response {
            Some(EngineResponse::PassThrough) => Ok(FALSE),
            Some(EngineResponse::UpdateComposition {
                display_text,
                active_clause_utf16,
                ..
            }) => {
                self.state.borrow_mut().composing = true;
                self.request_edit(
                    context,
                    sink,
                    EditAction::UpdateComposition {
                        text: display_text,
                        active_clause_utf16,
                        input_atom,
                        target_atom,
                    },
                )?;
                Ok(TRUE)
            }
            Some(EngineResponse::Commit { text }) => {
                {
                    let mut st = self.state.borrow_mut();
                    st.composing = false;
                    st.has_undoable_commit = !text.is_empty();
                }
                self.request_edit(context, sink, EditAction::Commit(text))?;
                Ok(TRUE)
            }
            Some(EngineResponse::CommitAndStart {
                commit_text,
                next_display_text,
            }) => {
                {
                    let mut st = self.state.borrow_mut();
                    st.composing = true;
                    st.has_undoable_commit = false;
                }
                self.request_edit(
                    context,
                    sink,
                    EditAction::CommitAndStart {
                        client_id,
                        commit_text,
                        next_display_text,
                        input_atom,
                    },
                )?;
                Ok(TRUE)
            }
            Some(EngineResponse::UndoCommit {
                delete_utf16_len,
                restore_display,
            }) => {
                {
                    let mut st = self.state.borrow_mut();
                    st.composing = true;
                    st.has_undoable_commit = false;
                }
                self.request_edit(
                    context,
                    sink,
                    EditAction::UndoCommit {
                        delete_utf16_len,
                        restore_display,
                        input_atom,
                    },
                )?;
                Ok(TRUE)
            }
            Some(EngineResponse::Cancel) => {
                self.state.borrow_mut().composing = false;
                self.request_edit(context, sink, EditAction::Cancel)?;
                Ok(TRUE)
            }
            None => self.handle_fallback_key(context, sink, vkey, ch),
        }
    }

    fn read_context_snapshot(&self, context: &ITfContext) -> (String, Option<CaretRect>) {
        let client_id = self.state.borrow().client_id;
        let out_text = Rc::new(RefCell::new(String::new()));
        let out_rect = Rc::new(RefCell::new(None));
        let session: ITfEditSession = ReadContextEditSession::new(
            context.clone(),
            self.composition.clone(),
            out_text.clone(),
            out_rect.clone(),
            60,
        )
        .into();
        let _ = unsafe { context.RequestEditSession(client_id, &session, TF_ES_SYNC | TF_ES_READ) };
        let text = out_text.borrow().clone();
        let rect = *out_rect.borrow();
        (text, rect)
    }

    fn request_edit(
        &self,
        context: &ITfContext,
        sink: ITfCompositionSink,
        action: EditAction,
    ) -> Result<()> {
        let (client_id, active) = {
            let st = self.state.borrow();
            (st.client_id, st.active_edits.clone())
        };
        let session: ITfEditSession = CompositionEditSession::new(
            active, context.clone(), self.composition.clone(), sink, action,
        ).into();
        let _hr = unsafe {
            context.RequestEditSession(client_id, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)?
        };
        Ok(())
    }

    fn handle_fallback_key(
        &self,
        context: &ITfContext,
        sink: ITfCompositionSink,
        vkey: u16,
        ch: Option<char>,
    ) -> Result<BOOL> {
        let input_atom = self.state.borrow().input_attr_atom;
        if vkey == VK_RETURN.0 {
            let text = {
                let mut st = self.state.borrow_mut();
                st.composing = false;
                std::mem::take(&mut st.fallback_buffer)
            };
            self.request_edit(context, sink, EditAction::Commit(text))?;
            return Ok(TRUE);
        }
        if vkey == VK_ESCAPE.0 {
            {
                let mut st = self.state.borrow_mut();
                st.composing = false;
                st.fallback_buffer.clear();
            }
            self.request_edit(context, sink, EditAction::Cancel)?;
            return Ok(TRUE);
        }
        if vkey == VK_BACK.0 {
            let next_text = {
                let mut st = self.state.borrow_mut();
                st.fallback_buffer.pop();
                st.composing = !st.fallback_buffer.is_empty();
                st.fallback_buffer.clone()
            };
            if next_text.is_empty() {
                self.request_edit(context, sink, EditAction::Cancel)?;
            } else {
                self.request_edit(
                    context,
                    sink,
                    EditAction::UpdateComposition {
                        text: next_text,
                        active_clause_utf16: None,
                        input_atom,
                        target_atom: 0,
                    },
                )?;
            }
            return Ok(TRUE);
        }
        if vkey == VK_SPACE.0 {
            let next_text = {
                let mut st = self.state.borrow_mut();
                st.fallback_buffer.push(' ');
                st.composing = true;
                st.fallback_buffer.clone()
            };
            self.request_edit(
                context,
                sink,
                EditAction::UpdateComposition {
                    text: next_text,
                    active_clause_utf16: None,
                    input_atom,
                    target_atom: 0,
                },
            )?;
            return Ok(TRUE);
        }
        if let Some(c) = ch {
            let next_text = {
                let mut st = self.state.borrow_mut();
                st.fallback_buffer.push(c);
                st.composing = true;
                st.fallback_buffer.clone()
            };
            self.request_edit(
                context,
                sink,
                EditAction::UpdateComposition {
                    text: next_text,
                    active_clause_utf16: None,
                    input_atom,
                    target_atom: 0,
                },
            )?;
            return Ok(TRUE);
        }
        Ok(FALSE)
    }
}

impl Drop for TextService {
    fn drop(&mut self) {
        dll_release();
    }
}

impl TextService_Impl {
    fn subscribe(&self, source: ITfSource, iid: &GUID) -> Result<()> {
        let sink: IUnknown = unsafe { self.cast()? };
        let cookie = unsafe { source.AdviseSink(iid, &sink)? };
        self.state.borrow_mut().subscriptions.push((source, cookie));
        Ok(())
    }

    fn initialize_modes(&self, tm: &ITfThreadMgr, tid: u32) -> Result<()> {
        let mgr: ITfCompartmentMgr = tm.cast()?;
        let open = unsafe { mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)? };
        let conversion = unsafe { mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION)? };
        let sentence = unsafe { mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_INPUTMODE_SENTENCE)? };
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

    fn refresh_modes(&self) -> Result<()> {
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

    fn set_enabled(&self, enabled: bool) -> Result<()> {
        let was_enabled = std::mem::replace(&mut self.state.borrow_mut().enabled, enabled);
        if was_enabled && !enabled {
            self.reset_input()?;
        }
        Ok(())
    }

    fn reset_input(&self) -> Result<()> {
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
                Rc::new(Cell::new(true)), context.clone(), Rc::new(RefCell::new(Some(comp))),
                unsafe { self.cast()? }, EditAction::Cancel,
            ).into();
            unsafe {
                context.RequestEditSession(client_id, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)?.ok()?;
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

    fn OnSetFocus(&self, current: Option<&ITfDocumentMgr>, previous: Option<&ITfDocumentMgr>) -> Result<()> {
        if current != previous {
            self.reset_input()?;
        }
        self.refresh_modes()
    }

    fn OnPushContext(&self, context: Option<&ITfContext>) -> Result<()> {
        let tm = self.state.borrow().thread_mgr.clone();
        if let (Some(tm), Some(context)) = (tm, context) {
            if let (Ok(focus), Ok(owner)) = (unsafe { tm.GetFocus() }, unsafe { context.GetDocumentMgr() }) {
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

impl ITfTextInputProcessor_Impl for TextService_Impl {
    fn Activate(&self, ptim: Option<&ITfThreadMgr>, tid: u32) -> Result<()> {
        let Some(thread_mgr) = ptim else {
            return Ok(());
        };

        // Register display attribute GUID atoms (best-effort)
        let (input_atom, target_atom) =
            if let Ok(cat_mgr) =
                unsafe { CoCreateInstance::<_, ITfCategoryMgr>(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER) }
            {
                let a1 = unsafe { cat_mgr.RegisterGUID(&GUID_ATTR_INPUT) }.unwrap_or(0);
                let a2 = unsafe { cat_mgr.RegisterGUID(&GUID_ATTR_TARGET_CONVERTED) }.unwrap_or(0);
                (a1, a2)
            } else {
                (0, 0)
            };

        {
            let mut st = self.state.borrow_mut();
            st.thread_mgr = Some(thread_mgr.clone());
            st.client_id = tid;
            st.composing = false;
            st.has_undoable_commit = false;
            st.input_attr_atom = input_atom;
            st.target_attr_atom = target_atom;
            st.fallback_buffer.clear();
        }

        let keystroke_mgr: ITfKeystrokeMgr = thread_mgr.cast()?;
        let sink: ITfKeyEventSink = unsafe { self.cast()? };
        if let Err(err) = self.initialize_modes(thread_mgr, tid)
            .and_then(|_| unsafe { keystroke_mgr.AdviseKeyEventSink(tid, &sink, true) })
        {
            let _ = self.Deactivate();
            return Err(err);
        }
        Ok(())
    }

    fn Deactivate(&self) -> Result<()> {
        let reset = self.reset_input();
        let (thread_mgr, client_id, subscriptions) = {
            let mut st = self.state.borrow_mut();
            st.pipe.disconnect();
            st.enabled = false;
            (st.thread_mgr.take(), st.client_id, std::mem::take(&mut st.subscriptions))
        };
        for (source, cookie) in subscriptions {
            let _ = unsafe { source.UnadviseSink(cookie) };
        }

        if let Some(tm) = thread_mgr {
            if let Ok(keystroke_mgr) = tm.cast::<ITfKeystrokeMgr>() {
                unsafe {
                    let _ = keystroke_mgr.UnadviseKeyEventSink(client_id);
                }
            }
        }
        reset
    }
}

impl ITfTextInputProcessorEx_Impl for TextService_Impl {
    fn ActivateEx(&self, ptim: Option<&ITfThreadMgr>, tid: u32, _dwflags: u32) -> Result<()> {
        self.Activate(ptim, tid)
    }
}

impl ITfDisplayAttributeProvider_Impl for TextService_Impl {
    fn EnumDisplayAttributeInfo(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        Ok(EnumDisplayAttributeInfo::new().into())
    }

    fn GetDisplayAttributeInfo(&self, guid: *const GUID) -> Result<ITfDisplayAttributeInfo> {
        if guid.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let g = unsafe { *guid };
        if g == GUID_ATTR_INPUT {
            Ok(DisplayAttributeInfo::input().into())
        } else if g == GUID_ATTR_TARGET_CONVERTED {
            Ok(DisplayAttributeInfo::target_converted().into())
        } else {
            Err(E_INVALIDARG.into())
        }
    }
}

impl ITfKeyEventSink_Impl for TextService_Impl {
    fn OnSetFocus(&self, fforeground: BOOL) -> Result<()> {
        let mut st = self.state.borrow_mut();
        let sid = st.session_id;
        let _ = st.pipe.send(&EngineRequest::FocusChanged {
            session_id: sid,
            focused: fforeground.as_bool(),
        });
        drop(st);
        if fforeground.as_bool() {
            self.refresh_modes()
        } else {
            self.reset_input()
        }
    }

    fn OnTestKeyDown(
        &self,
        _pic: Option<&ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Result<BOOL> {
        let vkey = wparam.0 as u16;
        Ok(if self.should_consume_key(vkey, lparam) {
            TRUE
        } else {
            FALSE
        })
    }

    fn OnTestKeyUp(
        &self,
        _pic: Option<&ITfContext>,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Result<BOOL> {
        let st = self.state.borrow();
        Ok(BOOL::from(st.consumed_keys.contains(&(wparam.0 as u16))))
    }

    fn OnKeyDown(
        &self,
        pic: Option<&ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Result<BOOL> {
        let Some(context) = pic else {
            return Ok(FALSE);
        };
        let vkey = wparam.0 as u16;
        if !self.should_consume_key(vkey, lparam) {
            return Ok(FALSE);
        }

        let consumed = self.handle_key_down(context, vkey, lparam)?;
        if consumed.as_bool() {
            self.state.borrow_mut().consumed_keys.insert(vkey);
        }
        Ok(consumed)
    }

    fn OnKeyUp(
        &self,
        _pic: Option<&ITfContext>,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Result<BOOL> {
        let mut st = self.state.borrow_mut();
        Ok(BOOL::from(st.consumed_keys.remove(&(wparam.0 as u16))))
    }

    fn OnPreservedKey(&self, _pic: Option<&ITfContext>, _rguid: *const GUID) -> Result<BOOL> {
        Ok(FALSE)
    }
}

impl ITfCompositionSink_Impl for TextService_Impl {
    fn OnCompositionTerminated(
        &self,
        _ecwrite: u32,
        pcomposition: Option<&ITfComposition>,
    ) -> Result<()> {
        let is_current = {
            let current = self.composition.borrow();
            match (current.as_ref(), pcomposition) {
                (Some(cur), Some(term)) => cur.cast::<IUnknown>()? == term.cast::<IUnknown>()?,
                (Some(_), None) => true,
                (None, _) => false,
            }
        };

        if !is_current {
            return Ok(());
        }

        let mut st = self.state.borrow_mut();
        let sid = st.session_id;
        let _ = st.pipe.send(&EngineRequest::Reset { session_id: sid });
        st.composing = false;
        st.fallback_buffer.clear();
        self.composition.borrow_mut().take();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_core::AsImpl;

    #[test]
    fn input_requires_open_and_native_modes() {
        assert!(input_enabled(1, DEFAULT_CONVERSION as i32));
        assert!(!input_enabled(0, DEFAULT_CONVERSION as i32));
        assert!(!input_enabled(1, TF_CONVERSIONMODE_ROMAN as i32));
        assert!(input_enabled(1, TF_CONVERSIONMODE_NATIVE as i32));
    }

    #[test]
    fn disabling_input_invalidates_pending_edits_and_releases_keys() {
        let implementation = windows_core::ComObject::new(TextService::new());
        let service: ITfKeyEventSink = implementation.to_interface();
        let pending = {
            let mut state = implementation.state.borrow_mut();
            state.composing = true;
            state.consumed_keys.insert(VK_SPACE.0);
            state.active_edits.clone()
        };
        implementation.set_enabled(false).unwrap();
        assert!(!pending.get());
        let space = WPARAM(VK_SPACE.0 as usize);
        unsafe {
            assert!(!service.OnTestKeyDown(None, space, LPARAM(0)).unwrap().as_bool());
            assert!(!service.OnTestKeyUp(None, space, LPARAM(0)).unwrap().as_bool());
            assert!(!service.OnKeyUp(None, space, LPARAM(0)).unwrap().as_bool());
        }
        implementation.set_enabled(true).unwrap();
        let state = implementation.state.borrow();
        assert!(state.enabled && state.active_edits.get());
        assert!(!state.composing);
    }

    #[test]
    fn consumed_space_is_tested_without_removing_it_and_released_once() {
        let service: ITfKeyEventSink = TextService::new().into();
        let implementation: &TextService = unsafe { service.as_impl() };
        implementation.state.borrow_mut().consumed_keys.insert(VK_SPACE.0);
        let space = WPARAM(VK_SPACE.0 as usize);
        unsafe {
            let tab = WPARAM(VK_TAB.0 as usize);
            assert!(!service.OnTestKeyUp(None, tab, LPARAM(0)).unwrap().as_bool());
            assert!(service.OnTestKeyUp(None, space, LPARAM(0)).unwrap().as_bool());
            assert!(service.OnKeyUp(None, space, LPARAM(0)).unwrap().as_bool());
            assert!(!service.OnKeyUp(None, space, LPARAM(0)).unwrap().as_bool());
        }
    }
}
