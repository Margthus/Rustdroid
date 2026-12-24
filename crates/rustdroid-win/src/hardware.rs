use std::path::Path;

/// Detected Windows host hardware capabilities used to safely bound VM & display settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostHardware {
    pub cpu_cores: u32,
    pub total_memory_mb: u32,
    pub free_disk_gb: u32,
    pub screen_width: u32,
    pub screen_height: u32,
    pub screen_refresh_hz: u32,
}

impl HostHardware {
    /// Maximum CPU cores recommended for VM allocation (up to host logical cores).
    pub fn max_vm_cores(&self) -> u32 {
        self.cpu_cores.clamp(1, 32)
    }

    /// Safe upper bound for VM RAM (~75% of host physical RAM, rounded to 512 MB, capped at 16 GB).
    pub fn max_vm_memory_mb(&self) -> u32 {
        let seventy_five_pct = (self.total_memory_mb as u64 * 75 / 100) as u32;
        let rounded = (seventy_five_pct / 512) * 512;
        rounded.clamp(1024, 16384)
    }

    /// Safe upper bound for persistent userdata disk (leaves >= 4 GB free on host, capped at 128 GB).
    pub fn max_vm_disk_gb(&self) -> u32 {
        self.free_disk_gb.saturating_sub(4).clamp(4, 128)
    }

    /// Maximum virtual display width bounded by primary monitor width (minimum 1280).
    pub fn max_display_width(&self) -> u32 {
        self.screen_width.clamp(1280, 3840)
    }

    /// Maximum virtual display height bounded by the monitor's longest side (supports portrait resolutions like 720×1280).
    pub fn max_display_height(&self) -> u32 {
        self.screen_height.max(self.screen_width).clamp(1280, 2560)
    }

    /// Maximum stream FPS bounded by primary monitor refresh rate (minimum 60, capped at 240).
    pub fn max_fps(&self) -> u32 {
        self.screen_refresh_hz.clamp(60, 240)
    }
}

/// Probes host CPU cores, physical RAM, free disk space on `data_dir`, and primary display metrics.
pub fn detect_host_hardware(data_dir: &Path) -> HostHardware {
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(4);

    let total_memory_mb = detect_total_memory_mb().unwrap_or(8192);
    let free_disk_gb = detect_free_disk_gb(data_dir).unwrap_or(64);
    let (screen_width, screen_height, screen_refresh_hz) =
        detect_primary_display().unwrap_or((1920, 1080, 60));

    HostHardware {
        cpu_cores,
        total_memory_mb,
        free_disk_gb,
        screen_width,
        screen_height,
        screen_refresh_hz,
    }
}

#[cfg(windows)]
fn detect_total_memory_mb() -> Option<u32> {
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }

    let mut status = MemoryStatusEx {
        dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
        dw_memory_load: 0,
        ull_total_phys: 0,
        ull_avail_phys: 0,
        ull_total_page_file: 0,
        ull_avail_page_file: 0,
        ull_total_virtual: 0,
        ull_avail_virtual: 0,
        ull_avail_extended_virtual: 0,
    };

    // SAFETY: Standard Win32 call with properly initialized dwLength.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok != 0 && status.ull_total_phys > 0 {
        Some((status.ull_total_phys / (1024 * 1024)) as u32)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn detect_total_memory_mb() -> Option<u32> {
    None
}

#[cfg(windows)]
fn detect_free_disk_gb(path: &Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            lp_directory_name: *const u16,
            lp_free_bytes_available_to_caller: *mut u64,
            lp_total_number_of_bytes: *mut u64,
            lp_total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut avail_bytes: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut free_bytes: u64 = 0;

    // SAFETY: `wide` is null-terminated UTF-16 and output pointers are valid stack locals.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut avail_bytes,
            &mut total_bytes,
            &mut free_bytes,
        )
    };
    if ok != 0 {
        Some((avail_bytes / (1024 * 1024 * 1024)) as u32)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn detect_free_disk_gb(_path: &Path) -> Option<u32> {
    None
}

#[cfg(windows)]
fn detect_primary_display() -> Option<(u32, u32, u32)> {
    const ENUM_CURRENT_SETTINGS: u32 = u32::MAX;

    #[repr(C)]
    struct DevModeW {
        dm_device_name: [u16; 32],
        dm_spec_version: u16,
        dm_driver_version: u16,
        dm_size: u16,
        dm_driver_extra: u16,
        dm_fields: u32,
        dm_union: [u8; 16],
        dm_color: i16,
        dm_duplex: i16,
        dm_y_resolution: i16,
        dm_tt_option: i16,
        dm_collate: i16,
        dm_form_name: [u16; 32],
        dm_log_pixels: u16,
        dm_bits_per_pel: u32,
        dm_pels_width: u32,
        dm_pels_height: u32,
        dm_display_flags: u32,
        dm_display_frequency: u32,
        dm_icm_method: u32,
        dm_icm_intent: u32,
        dm_media_type: u32,
        dm_dither_type: u32,
        dm_reserved1: u32,
        dm_reserved2: u32,
        dm_panning_width: u32,
        dm_panning_height: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumDisplaySettingsW(
            lpsz_device_name: *const u16,
            i_mode_num: u32,
            lp_dev_mode: *mut DevModeW,
        ) -> i32;
    }

    // SAFETY: Zeroed DEVMODEW with `dmSize` set to struct size is standard Win32 usage.
    let mut mode: DevModeW = unsafe { std::mem::zeroed() };
    mode.dm_size = std::mem::size_of::<DevModeW>() as u16;

    let ok = unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) };
    if ok != 0 && mode.dm_pels_width > 0 && mode.dm_pels_height > 0 {
        let hz = if mode.dm_display_frequency >= 30 {
            mode.dm_display_frequency
        } else {
            60
        };
        Some((mode.dm_pels_width, mode.dm_pels_height, hz))
    } else {
        None
    }
}

#[cfg(not(windows))]
fn detect_primary_display() -> Option<(u32, u32, u32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_safe_vm_bounds_from_host_hardware() {
        let hw = HostHardware {
            cpu_cores: 8,
            total_memory_mb: 16384,
            free_disk_gb: 50,
            screen_width: 2560,
            screen_height: 1440,
            screen_refresh_hz: 144,
        };
        assert_eq!(hw.max_vm_cores(), 8);
        assert_eq!(hw.max_vm_memory_mb(), 12288);
        assert_eq!(hw.max_vm_disk_gb(), 46);
        assert_eq!(hw.max_display_width(), 2560);
        assert_eq!(hw.max_display_height(), 2560);
        assert_eq!(hw.max_fps(), 144);
    }

    #[test]
    fn detects_real_host_hardware_sensibly() {
        let hw = detect_host_hardware(Path::new("."));
        assert!(hw.cpu_cores >= 1);
        assert!(hw.total_memory_mb >= 512);
        assert!(hw.screen_width >= 640);
        assert!(hw.screen_height >= 480);
        assert!(hw.screen_refresh_hz >= 30);
    }
}
