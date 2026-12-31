use std::cell::Cell;

use windows::core::{implement, Result, BSTR, GUID};
use windows::Win32::Foundation::{BOOL, E_INVALIDARG, S_FALSE, S_OK};
use windows::Win32::UI::TextServices::{
    IEnumTfDisplayAttributeInfo, IEnumTfDisplayAttributeInfo_Impl, ITfDisplayAttributeInfo,
    ITfDisplayAttributeInfo_Impl, TF_ATTR_INPUT, TF_ATTR_TARGET_CONVERTED, TF_CT_NONE,
    TF_DA_COLOR, TF_DISPLAYATTRIBUTE, TF_LS_DOT, TF_LS_SOLID,
};

use crate::guid::{GUID_ATTR_INPUT, GUID_ATTR_TARGET_CONVERTED};

#[implement(ITfDisplayAttributeInfo)]
pub struct DisplayAttributeInfo {
    guid: GUID,
    desc: &'static str,
    attr: TF_DISPLAYATTRIBUTE,
}

impl DisplayAttributeInfo {
    pub fn input() -> Self {
        Self {
            guid: GUID_ATTR_INPUT,
            desc: "AI-IME Input",
            attr: TF_DISPLAYATTRIBUTE {
                crText: TF_DA_COLOR {
                    r#type: TF_CT_NONE,
                    ..Default::default()
                },
                crBk: TF_DA_COLOR {
                    r#type: TF_CT_NONE,
                    ..Default::default()
                },
                lsStyle: TF_LS_DOT,
                fBoldLine: BOOL(0),
                crLine: TF_DA_COLOR {
                    r#type: TF_CT_NONE,
                    ..Default::default()
                },
                bAttr: TF_ATTR_INPUT,
            },
        }
    }

    pub fn target_converted() -> Self {
        Self {
            guid: GUID_ATTR_TARGET_CONVERTED,
            desc: "AI-IME Active Clause",
            attr: TF_DISPLAYATTRIBUTE {
                crText: TF_DA_COLOR {
                    r#type: TF_CT_NONE,
                    ..Default::default()
                },
                crBk: TF_DA_COLOR {
                    r#type: TF_CT_NONE,
                    ..Default::default()
                },
                lsStyle: TF_LS_SOLID,
                fBoldLine: BOOL(1),
                crLine: TF_DA_COLOR {
                    r#type: TF_CT_NONE,
                    ..Default::default()
                },
                bAttr: TF_ATTR_TARGET_CONVERTED,
            },
        }
    }
}

#[test]
fn composition_underlines_distinguish_input_and_active_clause() {
    let input = DisplayAttributeInfo::input();
    let target = DisplayAttributeInfo::target_converted();
    assert_eq!(input.guid, GUID_ATTR_INPUT);
    assert_eq!(target.guid, GUID_ATTR_TARGET_CONVERTED);
    assert_eq!(input.attr.bAttr, TF_ATTR_INPUT);
    assert_eq!(target.attr.bAttr, TF_ATTR_TARGET_CONVERTED);
    assert_eq!(input.attr.lsStyle, TF_LS_DOT);
    assert_eq!(target.attr.lsStyle, TF_LS_SOLID);
    assert!(!input.attr.fBoldLine.as_bool());
    assert!(target.attr.fBoldLine.as_bool());
}

impl ITfDisplayAttributeInfo_Impl for DisplayAttributeInfo_Impl {
    fn GetGUID(&self) -> Result<GUID> {
        Ok(self.guid)
    }

    fn GetDescription(&self) -> Result<BSTR> {
        Ok(BSTR::from(self.desc))
    }

    fn GetAttributeInfo(&self, pda: *mut TF_DISPLAYATTRIBUTE) -> Result<()> {
        if pda.is_null() {
            return Err(E_INVALIDARG.into());
        }
        unsafe {
            *pda = self.attr;
        }
        Ok(())
    }

    fn SetAttributeInfo(&self, _pda: *const TF_DISPLAYATTRIBUTE) -> Result<()> {
        Ok(())
    }

    fn Reset(&self) -> Result<()> {
        Ok(())
    }
}

#[implement(IEnumTfDisplayAttributeInfo)]
pub struct EnumDisplayAttributeInfo {
    index: Cell<usize>,
}

impl EnumDisplayAttributeInfo {
    pub fn new() -> Self {
        Self {
            index: Cell::new(0),
        }
    }
}

impl IEnumTfDisplayAttributeInfo_Impl for EnumDisplayAttributeInfo_Impl {
    fn Clone(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        let cloned = EnumDisplayAttributeInfo {
            index: Cell::new(self.index.get()),
        };
        Ok(cloned.into())
    }

    fn Next(
        &self,
        ulcount: u32,
        rginfo: *mut Option<ITfDisplayAttributeInfo>,
        pcfetched: *mut u32,
    ) -> Result<()> {
        let mut fetched = 0u32;
        let mut idx = self.index.get();
        while fetched < ulcount && idx < 2 {
            let item: ITfDisplayAttributeInfo = if idx == 0 {
                DisplayAttributeInfo::input().into()
            } else {
                DisplayAttributeInfo::target_converted().into()
            };
            unsafe {
                *rginfo.add(fetched as usize) = Some(item);
            }
            fetched += 1;
            idx += 1;
        }
        self.index.set(idx);
        if !pcfetched.is_null() {
            unsafe {
                *pcfetched = fetched;
            }
        }
        if fetched == ulcount {
            S_OK.ok()
        } else {
            S_FALSE.ok()
        }
    }

    fn Reset(&self) -> Result<()> {
        self.index.set(0);
        Ok(())
    }

    fn Skip(&self, ulcount: u32) -> Result<()> {
        let next = self.index.get().saturating_add(ulcount as usize).min(2);
        self.index.set(next);
        if next < 2 {
            S_OK.ok()
        } else {
            S_FALSE.ok()
        }
    }
}
