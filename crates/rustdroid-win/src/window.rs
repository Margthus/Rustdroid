/// Win32 window management to make the Direct Native GPU window look like a clean
/// standalone Windows application (custom title, hidden emulator side toolbar).

#[cfg(windows)]
pub fn customize_emulator_window(title: &str) -> bool {
    use std::ffi::c_void;

    type Hwnd = *mut c_void;

    const SW_HIDE: i32 = 0;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(Hwnd, isize) -> i32,
            l_param: isize,
        ) -> i32;
        fn GetWindowTextW(h_wnd: Hwnd, lp_string: *mut u16, n_max_count: i32) -> i32;
        fn SetWindowTextW(h_wnd: Hwnd, lp_string: *const u16) -> i32;
        fn ShowWindow(h_wnd: Hwnd, n_cmd_show: i32) -> i32;
        fn IsWindowVisible(h_wnd: Hwnd) -> i32;
        fn GetWindowThreadProcessId(h_wnd: Hwnd, lpdw_process_id: *mut u32) -> u32;
    }

    struct State {
        target_title: String,
        new_title_utf16: Vec<u16>,
        main_hwnd: Hwnd,
        main_pid: Option<u32>,
    }

    unsafe extern "system" fn find_main_cb(hwnd: Hwnd, lparam: isize) -> i32 {
        unsafe {
            let state = &mut *(lparam as *mut State);
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len <= 0 {
                return 1;
            }
            let text = String::from_utf16_lossy(&buf[..len as usize]);
            if text.starts_with("Android Emulator - ") || text == state.target_title {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut pid);
                state.main_pid = Some(pid);
                state.main_hwnd = hwnd;
                if text != state.target_title {
                    SetWindowTextW(hwnd, state.new_title_utf16.as_ptr());
                }
            }
            1
        }
    }

    unsafe extern "system" fn hide_aux_windows_cb(hwnd: Hwnd, lparam: isize) -> i32 {
        unsafe {
            let state = &mut *(lparam as *mut State);
            let Some(target_pid) = state.main_pid else {
                return 0;
            };
            if hwnd == state.main_hwnd || IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == target_pid {
                // Hide every auxiliary emulator window (e.g. the floating side toolbar)
                // while leaving the main GPU app window untouched.
                ShowWindow(hwnd, SW_HIDE);
            }
            1
        }
    }

    let mut title_utf16: Vec<u16> = title.encode_utf16().collect();
    title_utf16.push(0);

    let mut state = State {
        target_title: title.to_string(),
        new_title_utf16: title_utf16,
        main_hwnd: std::ptr::null_mut(),
        main_pid: None,
    };

    unsafe {
        EnumWindows(find_main_cb, (&mut state as *mut State) as isize);
        if state.main_pid.is_some() {
            EnumWindows(hide_aux_windows_cb, (&mut state as *mut State) as isize);
            return true;
        }
    }

    false
}

#[cfg(not(windows))]
pub fn customize_emulator_window(_title: &str) -> bool {
    false
}
