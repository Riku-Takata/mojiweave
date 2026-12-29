use windows::core::{w, Error, Result, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HMODULE, MAX_PATH};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CLASSES_ROOT,
    KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::HKL;
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, CLSID_TF_InputProcessorProfiles, GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
    GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT, GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
    GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT, GUID_TFCAT_TIPCAP_UIELEMENTENABLED, GUID_TFCAT_TIP_KEYBOARD,
    ITfCategoryMgr, ITfInputProcessorProfileMgr,
};

use crate::dll_instance;
use crate::guid::{CLSID_AI_IME, GUID_PROFILE_AI_IME, IME_DESC, LANGID_JAPANESE};

const SUPPORTED_CATEGORIES: [GUID; 6] = [
    GUID_TFCAT_TIP_KEYBOARD,
    GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
    GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    GUID_TFCAT_TIPCAP_UIELEMENTENABLED,
    GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
];

fn guid_to_braced_string(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn get_module_path() -> Result<String> {
    let mut buf = [0u16; MAX_PATH as usize];
    let hmod = HMODULE(dll_instance().0);
    let len = unsafe { GetModuleFileNameW(hmod, &mut buf) } as usize;
    if len == 0 {
        return Err(Error::from_win32());
    }
    Ok(String::from_utf16_lossy(&buf[..len]))
}

fn set_reg_sz(hkey: HKEY, name: PCWSTR, value: &str) -> Result<()> {
    let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * std::mem::size_of::<u16>())
    };
    let status = unsafe { RegSetValueExW(hkey, name, 0, REG_SZ, Some(bytes)) };
    status.ok()
}

fn register_com_server(dll_path: &str) -> Result<()> {
    let clsid_key_path = HSTRING::from(format!("CLSID\\{}", guid_to_braced_string(&CLSID_AI_IME)));
    let mut hkey = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_CLASSES_ROOT,
            &clsid_key_path,
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .ok()?;
    }
    let res = set_reg_sz(hkey, PCWSTR::null(), IME_DESC);
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    res?;

    let inproc_key_path = HSTRING::from(format!(
        "CLSID\\{}\\InprocServer32",
        guid_to_braced_string(&CLSID_AI_IME)
    ));
    let mut inproc_hkey = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_CLASSES_ROOT,
            &inproc_key_path,
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut inproc_hkey,
            None,
        )
        .ok()?;
    }
    let r1 = set_reg_sz(inproc_hkey, PCWSTR::null(), dll_path);
    let r2 = set_reg_sz(inproc_hkey, w!("ThreadingModel"), "Apartment");
    unsafe {
        let _ = RegCloseKey(inproc_hkey);
    }
    r1?;
    r2?;
    Ok(())
}

fn unregister_com_server() -> Result<()> {
    let clsid_key_path = HSTRING::from(format!("CLSID\\{}", guid_to_braced_string(&CLSID_AI_IME)));
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CLASSES_ROOT, &clsid_key_path);
    }
    Ok(())
}

pub fn register_server() -> Result<()> {
    let dll_path = get_module_path()?;
    register_com_server(&dll_path)?;

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let result = (|| -> Result<()> {
        let profile_mgr: ITfInputProcessorProfileMgr =
            unsafe { CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)? };

        let desc_wide: Vec<u16> = IME_DESC.encode_utf16().collect();
        let icon_wide: Vec<u16> = dll_path.encode_utf16().collect();

        unsafe {
            profile_mgr.RegisterProfile(
                &CLSID_AI_IME,
                LANGID_JAPANESE,
                &GUID_PROFILE_AI_IME,
                &desc_wide,
                &icon_wide,
                0,
                HKL::default(),
                0,
                true,
                0,
            )?;
        }

        let category_mgr: ITfCategoryMgr =
            unsafe { CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)? };

        for cat in &SUPPORTED_CATEGORIES {
            unsafe {
                category_mgr.RegisterCategory(&CLSID_AI_IME, cat, &CLSID_AI_IME)?;
            }
        }

        Ok(())
    })();

    unsafe {
        CoUninitialize();
    }

    result
}

pub fn unregister_server() -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let _ = (|| -> Result<()> {
        let category_mgr: ITfCategoryMgr =
            unsafe { CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)? };
        for cat in &SUPPORTED_CATEGORIES {
            unsafe {
                let _ = category_mgr.UnregisterCategory(&CLSID_AI_IME, cat, &CLSID_AI_IME);
            }
        }

        let profile_mgr: ITfInputProcessorProfileMgr =
            unsafe { CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)? };
        unsafe {
            let _ = profile_mgr.UnregisterProfile(
                &CLSID_AI_IME,
                LANGID_JAPANESE,
                &GUID_PROFILE_AI_IME,
                0,
            );
        }
        Ok(())
    })();

    unsafe {
        CoUninitialize();
    }

    unregister_com_server()
}
