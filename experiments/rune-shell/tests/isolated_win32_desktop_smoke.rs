//! Bounded, non-disruptive Windows GUI smoke test for an isolated Win32 desktop.
//!
//! Default mode re-execs this test binary as a minimal Win32 child on a NEW
//! desktop, captures a PNG-free 32-bit BMP with PrintWindow, and terminates
//! only the created child job. No user keyboard focus is validated.
//!
//! Capture honesty: PrintWindow(PW_RENDERFULLCONTENT) captures the top-level/parent
//! HWND. For the minimal GDI child, that includes the child's own paint. For an
//! external WebView2/rune-shell launch, child WebView2 composition/page pixels may be
//! omitted; this harness reports "WebView2 page pixels unverified" and makes no page
//! visual claim.
//!
//! Run on Windows:
//!   cargo test -p rune-shell --test isolated_win32_desktop_smoke -- --nocapture --test-threads=1
//!
//! Launch an already-built Rune preview on the isolated desktop instead:
//!   $env:RUNE_SHELL_ISOLATED_EXE = "$PWD\target\debug\rune-shell.exe"
//!   cargo test -p rune-shell --test isolated_win32_desktop_smoke -- --nocapture --test-threads=1
//!   Remove-Item Env:RUNE_SHELL_ISOLATED_EXE
//!
//! Safety policy (not a security sandbox):
//!   * CreateDesktopW creates a NEW desktop; NO SwitchDesktop / OpenDesktop;
//!   * CreateProcessW uses STARTUPINFOW.lpDesktop, CREATE_SUSPENDED and a
//!     kill-on-close Job Object; NO CREATE_BREAKAWAY_FROM_JOB;
//!   * child uses SW_SHOWNOACTIVATE + WS_EX_NOACTIVATE; NO topmost window;
//!   * NO SetForegroundWindow, SetActiveWindow, SetFocus, SetThreadDesktop,
//!     ShowWindow(SW_SHOW), global/local input injection, SendKeys, keybd_event,
//!     mouse_event, SendInput, SendMessage, PostMessage, hooks or attachments;
//!   * NO unrelated process is opened, terminated, or modified. Only the child
//!     HWND is read; only created handles/job/desktop are closed. Fallback
//!     TerminateProcess is called only on the child created by this harness;
//!   * bounded waits; screenshot output goes to temp, never repo files;
//!   * isolated scratch LOCALAPPDATA/TEMP/profile dirs are removed afterward;
//!   * keyboard focus is NOT claimed as validated.

#![cfg(windows)]

use std::collections::{BTreeMap, HashSet};
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TEST_NAME: &str = "isolated_win32_desktop_screenshot_without_focus_change";
const CHILD_ENV: &str = "RUNE_SHELL_ISOLATED_WIN32_CHILD";
const DESKTOP_NAME_ENV: &str = "RUNE_SHELL_ISOLATED_WIN32_DESKTOP";
const WINDOW_TITLE: &str = "RuneShellIsolatedWin32Smoke";
const CLASS_NAME: &str = "RuneShellIsolatedWin32SmokeClass";

type BOOL = i32;
type DWORD = u32;
type UINT = u32;
type WORD = u16;
type BYTE = u8;
type LONG = i32;
type WCHAR = u16;
type WPARAM = usize;
type LPARAM = isize;
type LRESULT = isize;
type ATOM = u16;
type HANDLE = *mut c_void;
type HWND = HANDLE;
type HDESK = HANDLE;
type HDC = HANDLE;
type HBITMAP = HANDLE;
type HBRUSH = HANDLE;
type HMENU = HANDLE;
type HINSTANCE = HANDLE;
type HWINSTA = HANDLE;
type HGDIOBJ = HANDLE;
type WNDPROC = Option<unsafe extern "system" fn(HWND, UINT, WPARAM, LPARAM) -> LRESULT>;
type EnumWindowsProc = unsafe extern "system" fn(HWND, LPARAM) -> BOOL;

const CS_HREDRAW: UINT = 0x0002;
const CS_VREDRAW: UINT = 0x0001;
const COLOR_WINDOW: i32 = 5;
const WS_VISIBLE: DWORD = 0x1000_0000;
const WS_POPUP: DWORD = 0x8000_0000;
const WS_EX_NOACTIVATE: DWORD = 0x0800_0000;
const SW_SHOWNOACTIVATE: i32 = 4;
const STARTF_USESHOWWINDOW: DWORD = 0x0000_0001;
const CREATE_SUSPENDED: DWORD = 0x0000_0004;
const CREATE_UNICODE_ENVIRONMENT: DWORD = 0x0000_0400;
const DESKTOP_READOBJECTS: DWORD = 0x0001;
const DESKTOP_CREATEWINDOW: DWORD = 0x0002;
const DESKTOP_WRITEOBJECTS: DWORD = 0x0080;
const DESKTOP_ENUMERATE: DWORD = 0x0040;
const UOI_NAME: i32 = 2;
const WM_DESTROY: UINT = 0x0002;
const WM_PAINT: UINT = 0x000F;
const WM_ERASEBKGND: UINT = 0x0014;
const WM_QUIT: UINT = 0x0012;
const PM_REMOVE: UINT = 0x0001;
const TRANSPARENT: i32 = 1;
const DT_CENTER: UINT = 0x0001;
const DT_VCENTER: UINT = 0x0004;
const DT_SINGLELINE: UINT = 0x0020;
const BI_RGB: DWORD = 0;
const DIB_RGB_COLORS: UINT = 0;
const PW_RENDERFULLCONTENT: UINT = 0x0000_0002;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: DWORD = 0x0000_2000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
const WAIT_OBJECT_0: DWORD = 0;
const BOUNDED_WAIT_MS: DWORD = 5_000;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct POINT {
    x: LONG,
    y: LONG,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RECT {
    left: LONG,
    top: LONG,
    right: LONG,
    bottom: LONG,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MSG {
    hwnd: HWND,
    message: UINT,
    w_param: WPARAM,
    l_param: LPARAM,
    time: DWORD,
    pt: POINT,
}

#[repr(C)]
struct PAINTSTRUCT {
    hdc: HDC,
    f_erase: BOOL,
    rc_paint: RECT,
    f_restore: BOOL,
    f_inc_update: BOOL,
    rgb_reserved: [BYTE; 32],
}

#[repr(C)]
struct WNDCLASSW {
    style: UINT,
    lpfn_wnd_proc: WNDPROC,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: HINSTANCE,
    h_icon: HANDLE,
    h_cursor: HANDLE,
    hbr_background: HBRUSH,
    lpsz_menu_name: *const WCHAR,
    lpsz_class_name: *const WCHAR,
}

#[repr(C)]
struct SECURITY_ATTRIBUTES {
    n_length: DWORD,
    lp_security_descriptor: *mut c_void,
    b_inherit_handle: BOOL,
}

#[repr(C)]
struct STARTUPINFOW {
    cb: DWORD,
    lp_reserved: *mut WCHAR,
    lp_desktop: *mut WCHAR,
    lp_title: *mut WCHAR,
    dw_x: DWORD,
    dw_y: DWORD,
    dw_x_size: DWORD,
    dw_y_size: DWORD,
    dw_x_count_chars: DWORD,
    dw_y_count_chars: DWORD,
    dw_fill_attribute: DWORD,
    dw_flags: DWORD,
    w_show_window: WORD,
    cb_reserved2: WORD,
    lp_reserved2: *mut BYTE,
    h_std_input: HANDLE,
    h_std_output: HANDLE,
    h_std_error: HANDLE,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct PROCESS_INFORMATION {
    h_process: HANDLE,
    h_thread: HANDLE,
    dw_process_id: DWORD,
    dw_thread_id: DWORD,
}

#[repr(C)]
#[derive(Default)]
struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: DWORD,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: DWORD,
    affinity: usize,
    priority_class: DWORD,
    scheduling_class: DWORD,
}

#[repr(C)]
#[derive(Default)]
struct IO_COUNTERS {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default)]
struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION,
    io_info: IO_COUNTERS,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RGBQUAD {
    blue: BYTE,
    green: BYTE,
    red: BYTE,
    reserved: BYTE,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BITMAPINFOHEADER {
    bi_size: DWORD,
    bi_width: LONG,
    bi_height: LONG,
    bi_planes: WORD,
    bi_bit_count: WORD,
    bi_compression: DWORD,
    bi_size_image: DWORD,
    bi_x_pels_per_meter: LONG,
    bi_y_pels_per_meter: LONG,
    bi_clr_used: DWORD,
    bi_clr_important: DWORD,
}

#[repr(C)]
struct BITMAPINFO {
    bmi_header: BITMAPINFOHEADER,
    bmi_colors: [RGBQUAD; 1],
}

#[link(name = "kernel32")]
#[link(name = "user32")]
#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetLastError() -> DWORD;
    fn GetCurrentProcessId() -> DWORD;
    fn GetCurrentThreadId() -> DWORD;
    fn GetModuleHandleW(lp_module_name: *const WCHAR) -> HINSTANCE;
    fn CloseHandle(h_object: HANDLE) -> BOOL;

    fn CreateDesktopW(
        lpsz_desktop: *const WCHAR,
        lpsz_device: *const WCHAR,
        p_dev_mode: *mut c_void,
        dw_flags: DWORD,
        dw_desired_access: DWORD,
        lpsa: *mut SECURITY_ATTRIBUTES,
    ) -> HDESK;
    fn CloseDesktop(h_desktop: HDESK) -> BOOL;
    fn GetThreadDesktop(dw_thread_id: DWORD) -> HDESK;
    fn GetProcessWindowStation() -> HWINSTA;
    fn GetUserObjectInformationW(
        h_obj: HANDLE,
        n_index: i32,
        pv_info: *mut c_void,
        n_length: DWORD,
        lpn_length_needed: *mut DWORD,
    ) -> BOOL;
    fn GetForegroundWindow() -> HWND;

    fn RegisterClassW(lp_wnd_class: *const WNDCLASSW) -> ATOM;
    fn CreateWindowExW(
        dw_ex_style: DWORD,
        lp_class_name: *const WCHAR,
        lp_window_name: *const WCHAR,
        dw_style: DWORD,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        h_wnd_parent: HWND,
        h_menu: HMENU,
        h_instance: HINSTANCE,
        lp_param: *mut c_void,
    ) -> HWND;
    fn DefWindowProcW(hwnd: HWND, msg: UINT, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
    fn SetWindowTextW(hwnd: HWND, lp_string: *const WCHAR) -> BOOL;
    fn ShowWindow(hwnd: HWND, n_cmd_show: i32) -> BOOL;
    fn UpdateWindow(hwnd: HWND) -> BOOL;
    fn PostQuitMessage(n_exit_code: i32);
    fn PeekMessageW(
        lp_msg: *mut MSG,
        hwnd: HWND,
        w_msg_filter_min: UINT,
        w_msg_filter_max: UINT,
        w_remove_msg: UINT,
    ) -> BOOL;
    fn TranslateMessage(lp_msg: *const MSG) -> BOOL;
    fn DispatchMessageW(lp_msg: *const MSG) -> LRESULT;
    fn IsWindowVisible(hwnd: HWND) -> BOOL;
    fn GetWindowTextW(hwnd: HWND, lp_string: *mut WCHAR, n_max_count: i32) -> i32;
    fn GetWindowThreadProcessId(hwnd: HWND, lpdw_process_id: *mut DWORD) -> DWORD;
    fn EnumDesktopWindows(h_desktop: HDESK, lpfn: EnumWindowsProc, l_param: LPARAM) -> BOOL;
    fn GetWindowRect(hwnd: HWND, lp_rect: *mut RECT) -> BOOL;

    fn GetDC(hwnd: HWND) -> HDC;
    fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn CreateCompatibleBitmap(hdc: HDC, cx: i32, cy: i32) -> HBITMAP;
    fn SelectObject(hdc: HDC, h: HGDIOBJ) -> HGDIOBJ;
    fn DeleteObject(ho: HGDIOBJ) -> BOOL;
    fn DeleteDC(hdc: HDC) -> BOOL;
    fn PrintWindow(hwnd: HWND, hdc_blt: HDC, n_flags: UINT) -> BOOL;
    fn GetDIBits(
        hdc: HDC,
        hbm: HBITMAP,
        start: UINT,
        c_lines: UINT,
        lpv_bits: *mut c_void,
        lpbmi: *mut BITMAPINFO,
        usage: UINT,
    ) -> i32;
    fn GetSysColorBrush(n_index: i32) -> HBRUSH;
    fn BeginPaint(hwnd: HWND, lp_paint: *mut PAINTSTRUCT) -> HDC;
    fn EndPaint(hwnd: HWND, lp_paint: *const PAINTSTRUCT) -> BOOL;
    fn FillRect(hdc: HDC, lprc: *const RECT, hbr: HBRUSH) -> i32;
    fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    fn SetTextColor(hdc: HDC, color: u32) -> u32;
    fn DrawTextW(
        hdc: HDC,
        lpch_text: *const WCHAR,
        cch_text: i32,
        lprc: *mut RECT,
        format: UINT,
    ) -> i32;
    fn GetClientRect(hwnd: HWND, lp_rect: *mut RECT) -> BOOL;

    fn CreateProcessW(
        lp_application_name: *const WCHAR,
        lp_command_line: *mut WCHAR,
        lp_process_attributes: *mut SECURITY_ATTRIBUTES,
        lp_thread_attributes: *mut SECURITY_ATTRIBUTES,
        b_inherit_handles: BOOL,
        dw_creation_flags: DWORD,
        lp_environment: *const c_void,
        lp_current_directory: *const WCHAR,
        lp_startup_info: *const STARTUPINFOW,
        lp_process_information: *mut PROCESS_INFORMATION,
    ) -> BOOL;
    fn CreateJobObjectW(
        lp_job_attributes: *mut SECURITY_ATTRIBUTES,
        lp_name: *const WCHAR,
    ) -> HANDLE;
    fn SetInformationJobObject(
        h_job: HANDLE,
        job_object_info_class: i32,
        lp_job_object_info: *mut c_void,
        cb_job_object_info_length: DWORD,
    ) -> BOOL;
    fn AssignProcessToJobObject(h_job: HANDLE, h_process: HANDLE) -> BOOL;
    fn ResumeThread(h_thread: HANDLE) -> DWORD;
    fn TerminateJobObject(h_job: HANDLE, u_exit_code: u32) -> BOOL;
    fn TerminateProcess(h_process: HANDLE, u_exit_code: u32) -> BOOL;
    fn WaitForSingleObject(h_handle: HANDLE, dw_milliseconds: DWORD) -> DWORD;
}

#[derive(Debug)]
struct FoundWindow {
    hwnd: HWND,
    pid: DWORD,
    title: String,
}

#[derive(Debug)]
struct CaptureResult {
    print_window_ok: bool,
    width: i32,
    height: i32,
    nonzero_bytes: usize,
    distinct_colors: usize,
    /// True when pixels from this capture can be treated as meaningful visual content.
    /// For the minimal GDI child this is the child's own paint. For external WebView2
    /// launches, PrintWindow captures the top-level/parent HWND only and child WebView2
    /// composition/page pixels are unverified, so this must not be treated as page visual.
    parent_frame_pixels_present: bool,
    /// External WebView2/page capture is not pixel-verified by PrintWindow parent capture.
    webview_page_pixels_unverified: bool,
    screenshot_path: PathBuf,
    screenshot_size: usize,
}

#[derive(Debug)]
struct Child {
    process_information: PROCESS_INFORMATION,
    job: HANDLE,
    pid: DWORD,
    scratch: Option<PathBuf>,
}

fn wide(s: &str) -> Vec<WCHAR> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
fn wide_mut(s: &str) -> Vec<WCHAR> {
    wide(s)
}
fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}
fn null_handle() -> HANDLE {
    null_mut()
}

fn current_desktop_name() -> String {
    unsafe {
        let hdesk = GetThreadDesktop(GetCurrentThreadId());
        user_object_name(hdesk)
    }
}

fn user_object_name(handle: HANDLE) -> String {
    unsafe {
        let mut needed: DWORD = 0;
        let mut buf = vec![0u16; 1024];
        let ok = GetUserObjectInformationW(
            handle,
            UOI_NAME,
            buf.as_mut_ptr() as *mut c_void,
            (buf.len() * 2) as DWORD,
            &mut needed,
        );
        if ok == 0 {
            return String::new();
        }
        let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }
}

fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
        } else if c == '"' {
            out.push_str(&"\\".repeat(backslashes * 2 + 1));
            out.push('"');
            backslashes = 0;
        } else {
            out.push_str(&"\\".repeat(backslashes));
            out.push(c);
            backslashes = 0;
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

fn environment_block(extra: &[(String, String)], remove: &[&str]) -> Vec<WCHAR> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in std::env::vars_os() {
        let key = k.to_string_lossy().to_string();
        let value = v.to_string_lossy().to_string();
        if !key.contains('=') {
            map.insert(key.to_ascii_uppercase(), value);
        }
    }
    for name in remove {
        map.remove(&name.to_ascii_uppercase());
    }
    for (k, v) in extra {
        map.insert(k.to_ascii_uppercase(), v.clone());
    }
    let mut block = Vec::new();
    for (k, v) in map {
        block.extend(format!("{}={}", k, v).encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

fn create_scratch(root: &Path) -> Result<PathBuf, String> {
    let localappdata = root.join("LocalAppData");
    let appdata = root.join("AppData");
    let temp = root.join("Temp");
    fs::create_dir_all(&localappdata).map_err(|e| format!("create LOCALAPPDATA scratch: {}", e))?;
    fs::create_dir_all(&appdata).map_err(|e| format!("create APPDATA scratch: {}", e))?;
    fs::create_dir_all(&temp).map_err(|e| format!("create TEMP scratch: {}", e))?;
    Ok(root.to_path_buf())
}

fn create_isolated_process(
    desktop_name: &str,
    program: &Path,
    args: &[String],
    extra_env: Vec<(String, String)>,
    remove_env: &[&str],
    scratch: Option<PathBuf>,
) -> Result<(HDESK, Child), String> {
    let hdesk = unsafe {
        let name = wide(desktop_name);
        CreateDesktopW(
            name.as_ptr(),
            null(),
            null_mut(),
            0,
            DESKTOP_READOBJECTS | DESKTOP_CREATEWINDOW | DESKTOP_WRITEOBJECTS | DESKTOP_ENUMERATE,
            null_mut(),
        )
    };
    if hdesk.is_null() {
        return Err(format!("CreateDesktopW failed: {}", unsafe {
            GetLastError()
        }));
    }

    let program_string = program.to_string_lossy().to_string();
    let program_wide = wide(&program_string);
    let mut quoted_args = Vec::new();
    for arg in args {
        quoted_args.push(quote_windows_arg(arg));
    }
    let command_line_string = if quoted_args.is_empty() {
        quote_windows_arg(&program_string)
    } else {
        format!(
            "{} {}",
            quote_windows_arg(&program_string),
            quoted_args.join(" ")
        )
    };
    let mut command_line = wide_mut(&command_line_string);
    let mut desktop_wide = wide(desktop_name);

    let env = environment_block(&extra_env, remove_env);
    let mut si: STARTUPINFOW = unsafe { zeroed() };
    si.cb = size_of::<STARTUPINFOW>() as DWORD;
    si.lp_desktop = desktop_wide.as_mut_ptr();
    si.dw_flags = STARTF_USESHOWWINDOW;
    si.w_show_window = SW_SHOWNOACTIVATE as WORD;

    let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };
    let ok = unsafe {
        CreateProcessW(
            program_wide.as_ptr(),
            command_line.as_mut_ptr(),
            null_mut(),
            null_mut(),
            0,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
            env.as_ptr() as *const c_void,
            null(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        unsafe {
            let _ = CloseDesktop(hdesk);
        }
        return Err(format!("CreateProcessW failed: {}", err));
    }

    let job = unsafe { CreateJobObjectW(null_mut(), null()) };
    if job.is_null() {
        unsafe {
            let _ = TerminateProcess(pi.h_process, 1);
            let _ = CloseHandle(pi.h_process);
            let _ = CloseHandle(pi.h_thread);
            let _ = CloseDesktop(hdesk);
        }
        return Err(format!("CreateJobObjectW failed: {}", unsafe {
            GetLastError()
        }));
    }

    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let set_info_ok = unsafe {
        SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
            &mut info as *mut _ as *mut c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as DWORD,
        )
    };
    let assign_ok = unsafe { AssignProcessToJobObject(job, pi.h_process) };
    if set_info_ok == 0 || assign_ok == 0 {
        let err = unsafe { GetLastError() };
        unsafe {
            let _ = TerminateProcess(pi.h_process, 1);
            let _ = CloseHandle(job);
            let _ = CloseHandle(pi.h_process);
            let _ = CloseHandle(pi.h_thread);
            let _ = CloseDesktop(hdesk);
        }
        return Err(format!(
            "Job Object setup failed: set_info={} assign={} error={}",
            set_info_ok != 0,
            assign_ok != 0,
            err
        ));
    }

    let resumed = unsafe { ResumeThread(pi.h_thread) };
    if resumed == u32::MAX {
        let err = unsafe { GetLastError() };
        unsafe {
            let _ = TerminateJobObject(job, 1);
            let _ = CloseHandle(job);
            let _ = CloseHandle(pi.h_process);
            let _ = CloseHandle(pi.h_thread);
            let _ = CloseDesktop(hdesk);
        }
        return Err(format!("ResumeThread failed: {}", err));
    }

    let pid = pi.dw_process_id;
    Ok((
        hdesk,
        Child {
            process_information: pi,
            job,
            pid,
            scratch,
        },
    ))
}

unsafe extern "system" fn enum_window(hwnd: HWND, l_param: LPARAM) -> BOOL {
    let out = unsafe { &mut *(l_param as *mut Vec<FoundWindow>) };
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return 1;
    }
    let mut pid: DWORD = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    let title = if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        String::new()
    };
    out.push(FoundWindow { hwnd, pid, title });
    1
}

fn find_window_for_pid(hdesk: HDESK, pid: DWORD, title_hint: Option<&str>) -> Option<FoundWindow> {
    let mut found: Vec<FoundWindow> = Vec::new();
    unsafe {
        let _ = EnumDesktopWindows(hdesk, enum_window, &mut found as *mut _ as LPARAM);
    }
    found
        .into_iter()
        .filter(|w| w.pid == pid)
        .find(|w| match title_hint {
            Some(hint) if !hint.is_empty() => w
                .title
                .to_ascii_lowercase()
                .contains(&hint.to_ascii_lowercase()),
            _ => true,
        })
}

fn wait_for_window(
    hdesk: HDESK,
    pid: DWORD,
    title_hint: Option<&str>,
    timeout: Duration,
) -> Result<FoundWindow, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(w) = find_window_for_pid(hdesk, pid, title_hint) {
            return Ok(w);
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "no visible top-level window for created pid {} within {:?}",
        pid, timeout
    ))
}

fn save_bmp(path: &Path, width: i32, height: i32, data: &[u8]) -> Result<usize, String> {
    let mut out =
        File::create(path).map_err(|e| format!("create screenshot {}: {}", path.display(), e))?;
    let off_bits: u32 = 14 + 40;
    let image_size = data.len() as u32;
    let file_size = off_bits + image_size;
    let mut header = Vec::with_capacity(54);
    header.extend_from_slice(b"BM");
    header.extend_from_slice(&file_size.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&off_bits.to_le_bytes());
    header.extend_from_slice(&40u32.to_le_bytes());
    header.extend_from_slice(&width.to_le_bytes());
    header.extend_from_slice(&(-height).to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&32u16.to_le_bytes());
    header.extend_from_slice(&BI_RGB.to_le_bytes());
    header.extend_from_slice(&image_size.to_le_bytes());
    header.extend_from_slice(&0i32.to_le_bytes());
    header.extend_from_slice(&0i32.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    out.write_all(&header)
        .map_err(|e| format!("write BMP header: {}", e))?;
    out.write_all(data)
        .map_err(|e| format!("write BMP pixels: {}", e))?;
    Ok(file_size as usize)
}

fn capture_screenshot(
    hwnd: HWND,
    output_path: &Path,
    webview_page_pixels_unverified: bool,
) -> Result<CaptureResult, String> {
    let mut rect = RECT::default();
    let got_rect = unsafe { GetWindowRect(hwnd, &mut rect) };
    if got_rect == 0 {
        return Err(format!("GetWindowRect failed: {}", unsafe {
            GetLastError()
        }));
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return Err(format!("empty window rect {}x{}", width, height));
    }
    let data_len = (width as usize) * (height as usize) * 4;

    let hdc_window = unsafe { GetDC(hwnd) };
    if hdc_window.is_null() {
        return Err("GetDC(child) failed".to_string());
    }
    let hdc_mem = unsafe { CreateCompatibleDC(hdc_window) };
    if hdc_mem.is_null() {
        unsafe {
            let _ = ReleaseDC(hwnd, hdc_window);
        }
        return Err("CreateCompatibleDC failed".to_string());
    }
    let hbitmap = unsafe { CreateCompatibleBitmap(hdc_window, width, height) };
    if hbitmap.is_null() {
        unsafe {
            let _ = DeleteDC(hdc_mem);
            let _ = ReleaseDC(hwnd, hdc_window);
        }
        return Err("CreateCompatibleBitmap failed".to_string());
    }
    let old_bitmap = unsafe { SelectObject(hdc_mem, hbitmap as HGDIOBJ) };
    let print_window_ok = unsafe { PrintWindow(hwnd, hdc_mem, PW_RENDERFULLCONTENT) } != 0;
    let print_error = unsafe { GetLastError() };

    let mut bitmap_info: BITMAPINFO = unsafe { zeroed() };
    bitmap_info.bmi_header.bi_size = size_of::<BITMAPINFOHEADER>() as DWORD;
    bitmap_info.bmi_header.bi_width = width;
    bitmap_info.bmi_header.bi_height = -height;
    bitmap_info.bmi_header.bi_planes = 1;
    bitmap_info.bmi_header.bi_bit_count = 32;
    bitmap_info.bmi_header.bi_compression = BI_RGB;
    bitmap_info.bmi_header.bi_size_image = data_len as DWORD;
    let mut data = vec![0u8; data_len];
    let got_dibits = if print_window_ok {
        unsafe {
            GetDIBits(
                hdc_mem,
                hbitmap,
                0,
                height as UINT,
                data.as_mut_ptr() as *mut c_void,
                &mut bitmap_info,
                DIB_RGB_COLORS,
            )
        }
    } else {
        0
    };

    unsafe {
        let _ = SelectObject(hdc_mem, old_bitmap);
        let _ = DeleteObject(hbitmap as HGDIOBJ);
        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(hwnd, hdc_window);
    }

    if !print_window_ok {
        return Err(format!(
            "PrintWindow(PW_RENDERFULLCONTENT) failed: {}",
            print_error
        ));
    }
    if got_dibits <= 0 {
        return Err("GetDIBits returned no scanlines".to_string());
    }

    let nonzero_bytes = data.iter().filter(|b| **b != 0).count();
    let mut colors = HashSet::new();
    for px in data.chunks_exact(4) {
        colors.insert([px[0], px[1], px[2]]);
    }
    let distinct_colors = colors.len();
    let screenshot_size = save_bmp(output_path, width, height, &data)?;
    let parent_frame_pixels_present =
        print_window_ok && nonzero_bytes > 0 && distinct_colors > 1 && screenshot_size > 54;
    Ok(CaptureResult {
        print_window_ok,
        width,
        height,
        nonzero_bytes,
        distinct_colors,
        parent_frame_pixels_present,
        webview_page_pixels_unverified,
        screenshot_path: output_path.to_path_buf(),
        screenshot_size,
    })
}

fn cleanup_created_child(hdesk: HDESK, child: Child) -> bool {
    let terminate_ok = unsafe { TerminateJobObject(child.job, 0) } != 0;
    let wait_result =
        unsafe { WaitForSingleObject(child.process_information.h_process, BOUNDED_WAIT_MS) };
    let wait_ok = wait_result == WAIT_OBJECT_0;
    let close_job = unsafe { CloseHandle(child.job) } != 0;
    let close_process = unsafe { CloseHandle(child.process_information.h_process) } != 0;
    let close_thread = unsafe { CloseHandle(child.process_information.h_thread) } != 0;
    let close_desktop = unsafe { CloseDesktop(hdesk) } != 0;
    let scratch_removed = match child.scratch.as_ref() {
        Some(path) => fs::remove_dir_all(path).is_ok() || !path.exists(),
        None => true,
    };
    terminate_ok
        && wait_ok
        && close_job
        && close_process
        && close_thread
        && close_desktop
        && scratch_removed
}

fn run_minimal_child() -> Result<(), String> {
    let expected_desktop = std::env::var(DESKTOP_NAME_ENV).unwrap_or_default();
    let actual_desktop = current_desktop_name();
    if !expected_desktop.is_empty() && actual_desktop != expected_desktop {
        return Err(format!(
            "child desktop mismatch: expected={} actual={}",
            expected_desktop, actual_desktop
        ));
    }

    unsafe {
        let h_instance = GetModuleHandleW(null());
        let class_name = wide(CLASS_NAME);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfn_wnd_proc: Some(child_wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance,
            h_icon: null_handle(),
            h_cursor: null_handle(),
            hbr_background: GetSysColorBrush(COLOR_WINDOW),
            lpsz_menu_name: null(),
            lpsz_class_name: class_name.as_ptr(),
        };
        if RegisterClassW(&wc) == 0 {
            return Err(format!("RegisterClassW failed: {}", GetLastError()));
        }
        let title = wide(WINDOW_TITLE);
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_VISIBLE | WS_POPUP,
            0,
            0,
            640,
            480,
            null_handle(),
            null_mut(),
            h_instance,
            null_mut(),
        );
        if hwnd.is_null() {
            return Err(format!("CreateWindowExW failed: {}", GetLastError()));
        }
        let _ = SetWindowTextW(hwnd, title.as_ptr());
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = UpdateWindow(hwnd);
        println!(
            "RUNE_SHELL_ISOLATED_CHILD ready desktop={} pid={} keyboard_focus_validated=false",
            actual_desktop,
            GetCurrentProcessId()
        );

        let mut msg: MSG = zeroed();
        loop {
            while PeekMessageW(&mut msg, null_handle(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
            thread::sleep(Duration::from_millis(16));
        }
    }
}

unsafe extern "system" fn child_wnd_proc(
    hwnd: HWND,
    msg: UINT,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    match msg {
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = unsafe { zeroed() };
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut rect = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rect);
            }
            unsafe {
                let _ = FillRect(hdc, &rect, GetSysColorBrush(COLOR_WINDOW));
            }
            unsafe {
                let _ = SetBkMode(hdc, TRANSPARENT);
            }
            unsafe {
                let _ = SetTextColor(hdc, 0);
            }
            let text = wide(
                "RuneShell isolated Win32 desktop smoke; no input; keyboard focus not validated",
            );
            let mut text_rect = rect;
            unsafe {
                let _ = DrawTextW(
                    hdc,
                    text.as_ptr(),
                    -1,
                    &mut text_rect,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) },
    }
}

#[test]
fn isolated_win32_desktop_screenshot_without_focus_change() {
    if std::env::var(CHILD_ENV).is_ok() {
        run_minimal_child().expect("isolated child failed");
        return;
    }

    let parent_desktop_before = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
    let parent_desktop_name_before = user_object_name(parent_desktop_before);
    let parent_foreground_before = unsafe { GetForegroundWindow() };
    let _window_station = unsafe { GetProcessWindowStation() }; // read-only; no window-station switch

    let desktop_name = format!("RuneShellIsolated-{}-{}", std::process::id(), now_millis());
    let screenshot_dir = std::env::temp_dir().join("opencode");
    fs::create_dir_all(&screenshot_dir).expect("create temp screenshot dir");
    let screenshot_path = screenshot_dir.join(format!(
        "rune-shell-isolated-win32-{}-{}.bmp",
        std::process::id(),
        now_millis()
    ));

    let external_exe = std::env::var_os("RUNE_SHELL_ISOLATED_EXE").map(PathBuf::from);
    let scratch = if external_exe.is_some() {
        let root = std::env::temp_dir().join("opencode").join(format!(
            "rune-shell-isolated-win32-{}-{}",
            std::process::id(),
            now_millis()
        ));
        Some(create_scratch(&root).expect("create isolated scratch"))
    } else {
        None
    };

    let mut remove_env = vec![
        "RUNE_SHELL_SELFTEST",
        "RUNE_SHELL_BOOKMARK_SELFTEST",
        "RUNE_SHELL_SESSION_SELFTEST",
        "RUNE_SHELL_SHARED_PROFILE_SELFTEST",
        "RUNE_SHELL_ZOOM_SELFTEST",
        "RUNE_SHELL_HISTORY_SELFTEST",
        "RUNE_SHELL_HISTORY_SELFTEST_CASE",
        "RUNE_SHELL_ISOLATED_WIN32_CHILD",
        "RUNE_SHELL_ALLOW_FOCUS_STEALING_SMOKE",
        "RUNE_SHELL_ALLOW_VISIBLE_SMOKE",
        "RUNE_SHELL_EXPERIMENTAL_NATIVE_DOWNLOAD_CANCEL",
        "RUNE_SHELL_DOWNLOAD_GATE_TEST_LOG",
        "RUNE_SHELL_DOWNLOAD_GATE_TEST_LOG_FILE",
        "RUNE_SHELL_SELFTEST_DOWNLOAD_URL",
    ];

    let mut extra_env = vec![(DESKTOP_NAME_ENV.to_string(), desktop_name.clone())];
    let (program, args, title_hint) = if let Some(exe) = external_exe.clone() {
        let scratch_path = scratch
            .as_ref()
            .expect("scratch for external")
            .to_string_lossy()
            .to_string();
        let temp_path = Path::new(&scratch_path)
            .join("Temp")
            .to_string_lossy()
            .to_string();
        extra_env.push((
            "LOCALAPPDATA".to_string(),
            Path::new(&scratch_path)
                .join("LocalAppData")
                .to_string_lossy()
                .to_string(),
        ));
        extra_env.push((
            "APPDATA".to_string(),
            Path::new(&scratch_path)
                .join("AppData")
                .to_string_lossy()
                .to_string(),
        ));
        extra_env.push(("TEMP".to_string(), temp_path.clone()));
        extra_env.push(("TMP".to_string(), temp_path));
        extra_env.push((
            "RUNE_SHELL_SESSION".to_string(),
            Path::new(&scratch_path)
                .join("session.json")
                .to_string_lossy()
                .to_string(),
        ));
        extra_env.push((
            "RUNE_SHELL_BOOKMARKS".to_string(),
            Path::new(&scratch_path)
                .join("bookmarks.json")
                .to_string_lossy()
                .to_string(),
        ));
        extra_env.push(("RUNE_PERF_WARN".to_string(), "0".to_string()));
        // Opt-in only: forward selected test-only env vars when explicitly set by caller.
        // Default behavior unchanged (no forwarding unless caller set them).
        for key in [
            "RUNE_SHELL_SELFTEST",
            "RUNE_SHELL_EXPERIMENTAL_NATIVE_DOWNLOAD_CANCEL",
            "RUNE_SHELL_DOWNLOAD_GATE_TEST_LOG",
            "RUNE_SHELL_DOWNLOAD_GATE_TEST_LOG_FILE",
            "RUNE_SHELL_SELFTEST_DOWNLOAD_URL",
        ] {
            if let Ok(v) = std::env::var(key) {
                extra_env.push((key.to_string(), v));
            }
        }
        let hint = std::env::var("RUNE_SHELL_ISOLATED_WINDOW_TITLE")
            .unwrap_or_else(|_| "Pulse Browser".to_string());
        (exe, Vec::new(), hint)
    } else {
        extra_env.push((CHILD_ENV.to_string(), "1".to_string()));
        let exe = std::env::current_exe().expect("current test exe");
        let args = vec![
            "--exact".to_string(),
            TEST_NAME.to_string(),
            "--nocapture".to_string(),
        ];
        (exe, args, WINDOW_TITLE.to_string())
    };

    let (hdesk, child) = create_isolated_process(
        &desktop_name,
        &program,
        &args,
        extra_env,
        &remove_env,
        scratch.clone(),
    )
    .expect("create isolated child process");

    let result = (|| -> Result<CaptureResult, String> {
        let hint = if title_hint.is_empty() {
            None
        } else {
            Some(title_hint.as_str())
        };
        let window = wait_for_window(hdesk, child.pid, hint, Duration::from_secs(10))?;
        thread::sleep(Duration::from_millis(250)); // bounded paint settle; no input
        println!(
            "RUNE_SHELL_ISOLATED_WINDOW desktop={} pid={} title={} hwnd={:?} parent_desktop={}",
            desktop_name, window.pid, window.title, window.hwnd, parent_desktop_name_before
        );
        capture_screenshot(
            window.hwnd,
            &screenshot_path,
            external_exe.is_some(),
        )
    })();

    let cleanup_ok = cleanup_created_child(hdesk, child);
    let parent_desktop_after = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
    let parent_desktop_name_after = user_object_name(parent_desktop_after);
    let parent_foreground_after = unsafe { GetForegroundWindow() };
    let parent_desktop_unchanged = parent_desktop_before == parent_desktop_after
        && parent_desktop_name_before == parent_desktop_name_after;
    let parent_foreground_unchanged = parent_foreground_before == parent_foreground_after;

    println!(
        "RUNE_SHELL_ISOLATED_CLEANUP ok={} scope=created-child-and-job-descendants-only",
        cleanup_ok
    );
    println!(
        "RUNE_SHELL_ISOLATED_FOCUS parent_desktop_unchanged={} parent_foreground_unchanged={}",
        parent_desktop_unchanged, parent_foreground_unchanged
    );
    println!("RUNE_SHELL_ISOLATED_FOCUS keyboard_focus_validated=false SwitchDesktop=not-used SetForegroundWindow=not-used input_injection=not-used");
    println!(
        "RUNE_SHELL_ISOLATED_NO_UNRELATED_PROCESSES no OpenProcess/no taskkill/no global kill"
    );

    let capture = match result {
        Ok(c) => c,
        Err(e) => {
            println!("RESULT FAIL screenshot capture: {}", e);
            panic!("screenshot capture failed after bounded cleanup: {}", e);
        }
    };

    println!(
        "RUNE_SHELL_SCREENSHOT path={} print_window_ok={} capture_mode=printwindow_parent_hwnd_only size={}x{} nonzero_bytes={} distinct_colors={} screenshot_size={} parent_frame_pixels_present={} webview_page_pixels_unverified={}",
        capture.screenshot_path.display(),
        capture.print_window_ok,
        capture.width,
        capture.height,
        capture.nonzero_bytes,
        capture.distinct_colors,
        capture.screenshot_size,
        capture.parent_frame_pixels_present,
        capture.webview_page_pixels_unverified,
    );
    if capture.webview_page_pixels_unverified {
        println!(
            "RUNE_SHELL_SCREENSHOT_NOTE WebView2 page pixels unverified: PrintWindow captured the top-level/parent HWND only; child WebView2 composition/page pixels may be omitted. No page visual claim is made."
        );
    } else {
        println!(
            "RUNE_SHELL_SCREENSHOT_NOTE minimal GDI child paint captured by PrintWindow; not a WebView2 page capture."
        );
    }
    println!("screenshot={}", capture.screenshot_path.display());
    println!("keyboard_focus_validated=false");

    assert!(
        parent_desktop_unchanged,
        "parent desktop changed unexpectedly"
    );
    assert!(
        cleanup_ok,
        "cleanup of created child/desktop/scratch failed"
    );
    assert!(capture.print_window_ok, "PrintWindow failed");
    assert!(
        capture.width > 0 && capture.height > 0,
        "empty screenshot dimensions"
    );
    assert!(capture.screenshot_size > 54, "empty screenshot file");
    if capture.webview_page_pixels_unverified {
        // PrintWindow(PW_RENDERFULLCONTENT) targets the top-level HWND. WebView2 page content
        // is rendered in a child composition surface and may be absent from this capture.
        // We verify the capture mechanics and report honestly; we do NOT claim page visual.
        assert!(
            capture.nonzero_bytes > 0,
            "PrintWindow parent capture had no pixel data"
        );
        println!(
            "RESULT PASS isolated Win32 desktop screenshot captured (PrintWindow parent HWND only); WebView2 page pixels unverified; no page visual claim; keyboard focus NOT validated"
        );
    } else {
        assert!(
            capture.parent_frame_pixels_present,
            "minimal child GDI screenshot had no visual content; no keyboard focus is claimed"
        );
        println!(
            "RESULT PASS isolated Win32 desktop screenshot without focus change; minimal GDI child visual content captured; WebView2 page pixels not applicable; keyboard focus NOT validated"
        );
    }
}
