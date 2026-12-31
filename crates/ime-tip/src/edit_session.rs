use std::cell::{Cell, RefCell};
use std::rc::Rc;

use protocol::CaretRect;
use windows::core::{implement, Interface, IUnknown, Result, VARIANT};
use windows::Win32::Foundation::{BOOL, RECT};
use windows::Win32::UI::TextServices::{
    GUID_PROP_ATTRIBUTE, ITfComposition, ITfCompositionSink, ITfContext, ITfContextComposition,
    ITfEditSession, ITfEditSession_Impl, ITfInsertAtSelection, TF_AE_NONE, TF_ANCHOR_END,
    TF_ANCHOR_START, TF_DEFAULT_SELECTION, TF_ES_ASYNC, TF_ES_READWRITE, TF_IAS_QUERYONLY, TF_SELECTION, TF_SELECTIONSTYLE,
};

pub enum EditAction {
    UpdateComposition {
        text: String,
        active_clause_utf16: Option<(usize, usize)>,
        input_atom: u32,
        target_atom: u32,
    },
    Commit(String),
    CommitAndStart {
        client_id: u32,
        commit_text: String,
        next_display_text: String,
        input_atom: u32,
    },
    UndoCommit {
        delete_utf16_len: usize,
        restore_display: String,
        input_atom: u32,
    },
    Finish,
    Cancel,
}

fn current_composition(
    slot: &RefCell<Option<ITfComposition>>,
    context: &ITfContext,
) -> Option<ITfComposition> {
    let comp = slot.borrow().clone()?;
    let owner = unsafe { comp.GetRange().and_then(|range| range.GetContext()) };
    if let Ok(owner) = owner {
        if matches!(
            (owner.cast::<IUnknown>(), context.cast::<IUnknown>()),
            (Ok(left), Ok(right)) if left == right
        ) {
            return Some(comp);
        }
    }
    slot.borrow_mut().take();
    None
}

#[implement(ITfEditSession)]
pub struct CompositionEditSession {
    active: Rc<Cell<bool>>,
    context: ITfContext,
    composition_slot: Rc<RefCell<Option<ITfComposition>>>,
    sink: ITfCompositionSink,
    action: EditAction,
}

impl CompositionEditSession {
    pub fn new(
        active: Rc<Cell<bool>>,
        context: ITfContext,
        composition_slot: Rc<RefCell<Option<ITfComposition>>>,
        sink: ITfCompositionSink,
        action: EditAction,
    ) -> Self {
        Self {
            active,
            context,
            composition_slot,
            sink,
            action,
        }
    }

    fn ensure_composition(&self, ec: u32) -> Result<ITfComposition> {
        if let Some(comp) = current_composition(&self.composition_slot, &self.context) {
            return Ok(comp);
        }

        let insert_at_sel: ITfInsertAtSelection = self.context.cast()?;
        let range = unsafe { insert_at_sel.InsertTextAtSelection(ec, TF_IAS_QUERYONLY, &[])? };
        let ctx_comp: ITfContextComposition = self.context.cast()?;
        let comp = unsafe { ctx_comp.StartComposition(ec, &range, &self.sink)? };
        *self.composition_slot.borrow_mut() = Some(comp.clone());
        Ok(comp)
    }

    fn set_text_and_move_caret(&self, ec: u32, comp: &ITfComposition, text: &str) -> Result<()> {
        let range = unsafe { comp.GetRange()? };
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            range.SetText(ec, 0, &wide)?;
            let caret_range = range.Clone()?;
            caret_range.Collapse(ec, TF_ANCHOR_END)?;
            let mut selection = TF_SELECTION {
                range: std::mem::ManuallyDrop::new(Some(caret_range)),
                style: TF_SELECTIONSTYLE {
                    ase: TF_AE_NONE,
                    fInterimChar: false.into(),
                },
            };
            let res = self.context.SetSelection(ec, std::slice::from_ref(&selection));
            std::mem::ManuallyDrop::drop(&mut selection.range);
            res?;
        }
        Ok(())
    }

    fn apply_display_attributes(
        &self,
        ec: u32,
        comp: &ITfComposition,
        active_clause_utf16: Option<(usize, usize)>,
        input_atom: u32,
        target_atom: u32,
    ) {
        if input_atom == 0 {
            return;
        }
        let Ok(prop) = (unsafe { self.context.GetProperty(&GUID_PROP_ATTRIBUTE) }) else {
            return;
        };
        let Ok(range) = (unsafe { comp.GetRange() }) else {
            return;
        };
        let var_input = VARIANT::from(input_atom as i32);
        unsafe {
            let _ = prop.SetValue(ec, &range, &var_input);
        }

        if let Some((start, len)) = active_clause_utf16 {
            if len > 0 && target_atom != 0 {
                if let Ok(target_range) = unsafe { range.Clone() } {
                    unsafe {
                        let _ = target_range.Collapse(ec, TF_ANCHOR_START);
                        let mut shifted = 0i32;
                        let _ = target_range.ShiftEnd(ec, (start + len) as i32, &mut shifted, std::ptr::null());
                        let _ = target_range.ShiftStart(ec, start as i32, &mut shifted, std::ptr::null());
                        let var_target = VARIANT::from(target_atom as i32);
                        let _ = prop.SetValue(ec, &target_range, &var_target);
                    }
                }
            }
        }
    }
}

impl ITfEditSession_Impl for CompositionEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        if !self.active.get() {
            return Ok(());
        }
        match &self.action {
            EditAction::UpdateComposition {
                text,
                active_clause_utf16,
                input_atom,
                target_atom,
            } => {
                let comp = self.ensure_composition(ec)?;
                self.set_text_and_move_caret(ec, &comp, text)?;
                self.apply_display_attributes(
                    ec,
                    &comp,
                    *active_clause_utf16,
                    *input_atom,
                    *target_atom,
                );
            }
            EditAction::Commit(text) => {
                let comp = self.ensure_composition(ec)?;
                self.set_text_and_move_caret(ec, &comp, text)?;
                self.composition_slot.borrow_mut().take();
                unsafe { comp.EndComposition(ec)? };
            }
            EditAction::CommitAndStart {
                client_id,
                commit_text,
                next_display_text,
                input_atom,
            } => {
                let comp = self.ensure_composition(ec)?;
                self.set_text_and_move_caret(ec, &comp, commit_text)?;
                self.composition_slot.borrow_mut().take();
                unsafe { comp.EndComposition(ec)? };

                // Let the host flush the commit before starting the next composition.
                let next: ITfEditSession = CompositionEditSession::new(
                    self.active.clone(),
                    self.context.clone(),
                    self.composition_slot.clone(),
                    self.sink.clone(),
                    EditAction::UpdateComposition {
                        text: next_display_text.clone(),
                        active_clause_utf16: None,
                        input_atom: *input_atom,
                        target_atom: 0,
                    },
                )
                .into();
                unsafe {
                    self.context
                        .RequestEditSession(*client_id, &next, TF_ES_ASYNC | TF_ES_READWRITE)?
                        .ok()?;
                }
            }
            EditAction::UndoCommit {
                delete_utf16_len,
                restore_display,
                input_atom,
            } => {
                if *delete_utf16_len > 0 {
                    let mut sel = [TF_SELECTION::default()];
                    let mut fetched = 0u32;
                    if unsafe {
                        self.context
                            .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel, &mut fetched)
                    }
                    .is_ok()
                        && fetched > 0
                    {
                        let r_opt = sel[0].range.as_ref().cloned();
                        unsafe {
                            std::mem::ManuallyDrop::drop(&mut sel[0].range);
                        }
                        if let Some(del_range) = r_opt {
                            unsafe {
                                let _ = del_range.Collapse(ec, TF_ANCHOR_START);
                                let mut shifted = 0i32;
                                let _ = del_range.ShiftStart(
                                    ec,
                                    -(*delete_utf16_len as i32),
                                    &mut shifted,
                                    std::ptr::null(),
                                );
                                let _ = del_range.SetText(ec, 0, &[]);
                            }
                        }
                    }
                }
                let comp = self.ensure_composition(ec)?;
                self.set_text_and_move_caret(ec, &comp, restore_display)?;
                self.apply_display_attributes(ec, &comp, None, *input_atom, 0);
            }
            EditAction::Finish => {
                let comp = self.composition_slot.borrow_mut().take();
                if let Some(comp) = comp {
                    unsafe { comp.EndComposition(ec)? };
                }
            }
            EditAction::Cancel => {
                let comp = self.composition_slot.borrow_mut().take();
                if let Some(comp) = comp {
                    let _ = self.set_text_and_move_caret(ec, &comp, "");
                    unsafe {
                        let _ = comp.EndComposition(ec);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Read-only edit session that extracts up to `max_chars` immediately before the current
/// composition (or caret) AND the screen rectangle of the composition/caret via `GetTextExt`.
#[implement(ITfEditSession)]
pub struct ReadContextEditSession {
    context: ITfContext,
    composition_slot: Rc<RefCell<Option<ITfComposition>>>,
    out_left_context: Rc<RefCell<String>>,
    out_caret_rect: Rc<RefCell<Option<CaretRect>>>,
    max_chars: i32,
}

impl ReadContextEditSession {
    pub fn new(
        context: ITfContext,
        composition_slot: Rc<RefCell<Option<ITfComposition>>>,
        out_left_context: Rc<RefCell<String>>,
        out_caret_rect: Rc<RefCell<Option<CaretRect>>>,
        max_chars: i32,
    ) -> Self {
        Self {
            context,
            composition_slot,
            out_left_context,
            out_caret_rect,
            max_chars,
        }
    }
}

impl ITfEditSession_Impl for ReadContextEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let base_range = if let Some(comp) = current_composition(&self.composition_slot, &self.context) {
            unsafe { comp.GetRange()?.Clone()? }
        } else {
            let mut sel = [TF_SELECTION::default()];
            let mut fetched = 0u32;
            unsafe {
                self.context
                    .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel, &mut fetched)?;
            }
            if fetched == 0 {
                return Ok(());
            }
            let r = sel[0].range.as_ref().cloned();
            unsafe {
                std::mem::ManuallyDrop::drop(&mut sel[0].range);
            }
            let Some(r) = r else {
                return Ok(());
            };
            r
        };

        // 1. Capture caret/composition screen rectangle for candidate popup positioning
        if let Ok(view) = unsafe { self.context.GetActiveView() } {
            let mut rc = RECT::default();
            let mut clipped = BOOL(0);
            if unsafe { view.GetTextExt(ec, &base_range, &mut rc, &mut clipped) }.is_ok()
                && (rc.left != 0 || rc.top != 0 || rc.right != 0 || rc.bottom != 0)
            {
                *self.out_caret_rect.borrow_mut() = Some(CaretRect {
                    left: rc.left,
                    top: rc.top,
                    right: rc.right,
                    bottom: rc.bottom,
                });
            }
        }

        // 2. Capture left_context before the composition start
        unsafe {
            base_range.Collapse(ec, TF_ANCHOR_START)?;
            let mut shifted = 0i32;
            let _ = base_range.ShiftStart(ec, -self.max_chars, &mut shifted, std::ptr::null());
            let mut buf = vec![0u16; (self.max_chars.max(1) as usize) + 16];
            let mut cch = 0u32;
            if base_range.GetText(ec, 0, &mut buf, &mut cch).is_ok() && cch > 0 {
                let text = String::from_utf16_lossy(&buf[..(cch as usize).min(buf.len())]);
                *self.out_left_context.borrow_mut() = text;
            }
        }
        Ok(())
    }
}
