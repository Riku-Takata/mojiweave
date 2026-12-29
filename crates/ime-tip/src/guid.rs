use windows::core::GUID;

/// CLSID for AI-IME TSF Text Input Processor.
/// {8A4E2F10-7C3B-4D9A-9E12-5B6A8C1D4F01}
pub const CLSID_AI_IME: GUID = GUID::from_u128(0x8a4e2f10_7c3b_4d9a_9e12_5b6a8c1d4f01);

/// Profile GUID for AI-IME Japanese (Modeless) language profile.
/// {8A4E2F10-7C3B-4D9A-9E12-5B6A8C1D4F02}
pub const GUID_PROFILE_AI_IME: GUID = GUID::from_u128(0x8a4e2f10_7c3b_4d9a_9e12_5b6a8c1d4f02);

/// Display attribute GUID for unconverted / non-focused input (thin dotted underline).
/// {8A4E2F10-7C3B-4D9A-9E12-5B6A8C1D4F03}
pub const GUID_ATTR_INPUT: GUID = GUID::from_u128(0x8a4e2f10_7c3b_4d9a_9e12_5b6a8c1d4f03);

/// Display attribute GUID for the actively focused conversion clause (bold solid underline).
/// {8A4E2F10-7C3B-4D9A-9E12-5B6A8C1D4F04}
pub const GUID_ATTR_TARGET_CONVERTED: GUID = GUID::from_u128(0x8a4e2f10_7c3b_4d9a_9e12_5b6a8c1d4f04);

/// Japanese (Japan) LANGID = 0x0411
pub const LANGID_JAPANESE: u16 = 0x0411;

pub const IME_DESC: &str = "AI-IME (Modeless)";
