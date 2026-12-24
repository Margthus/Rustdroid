/// Host hypervisor acceleration status detected on Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HypervisorReport {
    pub whpx_dll_present: bool,
    pub whpx_hypervisor_present: bool,
    pub aehd_driver_present: bool,
}

impl HypervisorReport {
    pub fn best_accelerator(&self) -> &'static str {
        if self.whpx_hypervisor_present {
            "whpx"
        } else if self.aehd_driver_present {
            "aehd"
        } else {
            "tcg"
        }
    }
}

/// Probes the Windows host for WHPX (`WinHvPlatform.dll`) and AEHD (`\\.\AEHD`).
#[cfg(windows)]
pub fn detect_hypervisor() -> HypervisorReport {
    let (whpx_dll_present, whpx_hypervisor_present) = check_whpx();
    let aehd_driver_present = std::fs::OpenOptions::new()
        .read(true)
        .open(r"\\.\AEHD")
        .is_ok();

    HypervisorReport {
        whpx_dll_present,
        whpx_hypervisor_present,
        aehd_driver_present,
    }
}

#[cfg(not(windows))]
pub fn detect_hypervisor() -> HypervisorReport {
    HypervisorReport {
        whpx_dll_present: false,
        whpx_hypervisor_present: false,
        aehd_driver_present: false,
    }
}

#[cfg(windows)]
fn check_whpx() -> (bool, bool) {
    use std::ffi::{CStr, c_void};

    type HModule = *mut c_void;
    type FarProc = *const c_void;
    type WhvGetCapabilityFn = unsafe extern "system" fn(
        capability_code: u32,
        capability_buffer: *mut c_void,
        capability_buffer_size_in_bytes: u32,
        written_size_in_bytes: *mut u32,
    ) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryA(lp_lib_file_name: *const i8) -> HModule;
        fn GetProcAddress(h_module: HModule, lp_proc_name: *const i8) -> FarProc;
        fn FreeLibrary(h_lib_module: HModule) -> i32;
    }

    const WHV_CAPABILITY_CODE_HYPERVISOR_PRESENT: u32 = 0x0000_0000;

    let dll = CStr::from_bytes_with_nul(b"WinHvPlatform.dll\0").unwrap();
    let func_name = CStr::from_bytes_with_nul(b"WHvGetCapability\0").unwrap();

    // SAFETY: Standard Win32 dynamic load of WinHvPlatform.dll and querying a 4-byte BOOL capability.
    unsafe {
        let module = LoadLibraryA(dll.as_ptr());
        if module.is_null() {
            return (false, false);
        }

        let proc = GetProcAddress(module, func_name.as_ptr());
        let mut present: i32 = 0;
        let mut written: u32 = 0;
        let ok = if !proc.is_null() {
            let get_cap: WhvGetCapabilityFn = std::mem::transmute(proc);
            let hr = get_cap(
                WHV_CAPABILITY_CODE_HYPERVISOR_PRESENT,
                (&mut present as *mut i32).cast::<c_void>(),
                std::mem::size_of::<i32>() as u32,
                &mut written,
            );
            hr == 0 && present != 0
        } else {
            false
        };

        FreeLibrary(module);
        (true, ok)
    }
}
