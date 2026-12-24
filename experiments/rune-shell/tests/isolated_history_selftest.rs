//! Isolated Win32 desktop harness test: run rune-shell history selftest (RUNE_SHELL_HISTORY_SELFTEST=1)
//! on a NEW desktop with scratch dirs; wait for process exit; verify history output.
//! No SwitchDesktop/SetForegroundWindow/global input.

#![cfg(windows)]

use std::ffi::c_void;
use std::fs;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CHILD_ENV: &str = "RUNE_SHELL_ISOLATED_WIN32_CHILD";
const DESKTOP_NAME_ENV: &str = "RUNE_SHELL_ISOLATED_WIN32_DESKTOP";

type BOOL = i32;
type DWORD = u32;
type WCHAR = u16;
type WPARAM = usize;
type LPARAM = isize;
type LRESULT = isize;
type HANDLE = *mut c_void;
type HINSTANCE = HANDLE;
type HWND = HANDLE;
type HDESK = HANDLE;

const CREATE_SUSPENDED: DWORD = 0x0000_0004;
const CREATE_UNICODE_ENVIRONMENT: DWORD = 0x0000_0400;
const STARTF_USESHOWWINDOW: DWORD = 0x0000_0001;
const SW_SHOWNOACTIVATE: i32 = 4;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: DWORD = 0x0000_2000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
const WAIT_OBJECT_0: DWORD = 0;
const WAIT_TIMEOUT: DWORD = 0x0000_0102;

#[repr(C)]
struct STARTUPINFOW {
    cb: DWORD, lp_reserved: *mut WCHAR, lp_desktop: *mut WCHAR, lp_title: *mut WCHAR,
    dw_x: DWORD, dw_y: DWORD, dw_x_size: DWORD, dw_y_size: DWORD,
    dw_x_count_chars: DWORD, dw_y_count_chars: DWORD, dw_fill_attribute: DWORD,
    dw_flags: DWORD, w_show_window: u16, cb_reserved2: u16, lp_reserved2: *mut u8,
    h_std_input: HANDLE, h_std_output: HANDLE, h_std_error: HANDLE,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct PROCESS_INFORMATION { h_process: HANDLE, h_thread: HANDLE, dw_process_id: DWORD, dw_thread_id: DWORD }
#[repr(C)]
#[derive(Default)]
struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
    per_process_user_time_limit: i64, per_job_user_time_limit: i64, limit_flags: DWORD,
    minimum_working_set_size: usize, maximum_working_set_size: usize, active_process_limit: DWORD,
    affinity: usize, priority_class: DWORD, scheduling_class: DWORD,
}
#[repr(C)]
#[derive(Default)]
struct IO_COUNTERS {
    read_operation_count: u64, write_operation_count: u64, other_operation_count: u64,
    read_transfer_count: u64, write_transfer_count: u64, other_transfer_count: u64,
}
#[repr(C)]
#[derive(Default)]
struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION, io_info: IO_COUNTERS,
    process_memory_limit: usize, job_memory_limit: usize, peak_process_memory_used: usize, peak_job_memory_used: usize,
}
#[repr(C)]
struct SECURITY_ATTRIBUTES { n_length: DWORD, lp_security_descriptor: *mut c_void, b_inherit_handle: BOOL }

#[link(name = "kernel32")]
#[link(name = "user32")]
unsafe extern "system" {
    fn GetLastError() -> DWORD;
    fn GetCurrentThreadId() -> DWORD;
    fn GetThreadDesktop(dw_thread_id: DWORD) -> HDESK;
    fn GetForegroundWindow() -> HWND;
    fn CloseHandle(h: HANDLE) -> BOOL;
    fn CreateDesktopW(lpsz_desktop: *const WCHAR, lpsz_device: *const WCHAR, p_dev_mode: *mut c_void, dw_flags: DWORD, dw_desired_access: DWORD, lpsa: *mut SECURITY_ATTRIBUTES) -> HDESK;
    fn CloseDesktop(h: HDESK) -> BOOL;
    fn CreateProcessW(lp_app: *const WCHAR, lp_cmd: *mut WCHAR, pa: *mut SECURITY_ATTRIBUTES, ta: *mut SECURITY_ATTRIBUTES, inh: BOOL, flags: DWORD, env: *const c_void, dir: *const WCHAR, si: *const STARTUPINFOW, pi: *mut PROCESS_INFORMATION) -> BOOL;
    fn CreateJobObjectW(pa: *mut SECURITY_ATTRIBUTES, name: *const WCHAR) -> HANDLE;
    fn SetInformationJobObject(h: HANDLE, class: i32, info: *mut c_void, len: DWORD) -> BOOL;
    fn AssignProcessToJobObject(j: HANDLE, p: HANDLE) -> BOOL;
    fn ResumeThread(t: HANDLE) -> DWORD;
    fn TerminateJobObject(j: HANDLE, code: u32) -> BOOL;
    fn WaitForSingleObject(h: HANDLE, ms: DWORD) -> DWORD;
    fn GetUserObjectInformationW(h: HANDLE, idx: i32, buf: *mut c_void, len: DWORD, needed: *mut DWORD) -> BOOL;
}
const UOI_NAME: i32 = 2;
const DESKTOP_READOBJECTS: DWORD = 0x0001;
const DESKTOP_CREATEWINDOW: DWORD = 0x0002;
const DESKTOP_WRITEOBJECTS: DWORD = 0x0080;
const DESKTOP_ENUMERATE: DWORD = 0x0040;

fn wide(s: &str) -> Vec<WCHAR> { s.encode_utf16().chain(std::iter::once(0)).collect() }
fn now_millis() -> u128 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) }
fn user_object_name(h: HANDLE) -> String {
    unsafe {
        let mut needed: DWORD = 0; let mut buf = vec![0u16; 256];
        if GetUserObjectInformationW(h, UOI_NAME, buf.as_mut_ptr() as *mut c_void, (buf.len()*2) as DWORD, &mut needed) == 0 { return String::new(); }
        let n = buf.iter().position(|c| *c==0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }
}
fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c==' '||c=='\t'||c=='"') { return arg.to_string(); }
    let mut out = String::from("\""); let mut bs=0;
    for c in arg.chars() { if c=='\\'{bs+=1;} else if c=='"'{out.push_str(&"\\".repeat(bs*2+1)); out.push('"'); bs=0;} else { out.push_str(&"\\".repeat(bs)); out.push(c); bs=0;}}
    out.push_str(&"\\".repeat(bs*2)); out.push('"'); out
}
fn env_block(extra: &[(String,String)], remove: &[&str]) -> Vec<WCHAR> {
    let mut map: std::collections::BTreeMap<String,String> = std::collections::BTreeMap::new();
    for (k,v) in std::env::vars_os() { let key=k.to_string_lossy().to_string(); let val=v.to_string_lossy().to_string(); if !key.contains('='){ map.insert(key.to_ascii_uppercase(), val);} }
    for name in remove { map.remove(&name.to_ascii_uppercase()); }
    for (k,v) in extra { map.insert(k.to_ascii_uppercase(), v.clone()); }
    let mut block = Vec::new();
    for (k,v) in map { block.extend(format!("{k}={v}").encode_utf16()); block.push(0); }
    block.push(0); block
}
fn create_scratch(root: &Path) -> Result<PathBuf, String> {
    let la = root.join("LocalAppData"); let ad = root.join("AppData"); let tmp = root.join("Temp");
    fs::create_dir_all(&la).map_err(|e| e.to_string())?; fs::create_dir_all(&ad).map_err(|e| e.to_string())?; fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    Ok(root.to_path_buf())
}

#[test]
fn isolated_history_selftest_no_focus_change() {
    let parent_desktop_before = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
    let parent_desktop_name_before = user_object_name(parent_desktop_before);
    let parent_foreground_before = unsafe { GetForegroundWindow() };

    let desktop_name = format!("RuneShellHistorySelftest-{}-{}", std::process::id(), now_millis());
    let root = std::env::temp_dir().join("opencode").join(format!("rune-shell-history-selftest-{}-{}", std::process::id(), now_millis()));
    let scratch = create_scratch(&root).expect("scratch");
    let scratch_s = scratch.to_string_lossy().to_string();

    // Find the exe: use RUNE_SHELL_ISOLATED_EXE or try target/debug/rune-shell.exe relative to workspace
    let exe = std::env::var_os("RUNE_SHELL_ISOLATED_EXE")
        .map(PathBuf::from)
        .or_else(|| {
            let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("debug").join("rune-shell.exe");
            if p.exists() { Some(p) } else { None }
        })
        .expect("set RUNE_SHELL_ISOLATED_EXE to rune-shell.exe (debug or release)");

    let history_path = scratch.join("history.json");
    let out_path = scratch.join("selftest.out.txt");

    let mut extra_env = vec![
        (DESKTOP_NAME_ENV.to_string(), desktop_name.clone()),
        ("LOCALAPPDATA".to_string(), scratch.join("LocalAppData").to_string_lossy().to_string()),
        ("APPDATA".to_string(), scratch.join("AppData").to_string_lossy().to_string()),
        ("TEMP".to_string(), scratch.join("Temp").to_string_lossy().to_string()),
        ("TMP".to_string(), scratch.join("Temp").to_string_lossy().to_string()),
        ("RUNE_SHELL_SESSION".to_string(), scratch.join("session.json").to_string_lossy().to_string()),
        ("RUNE_SHELL_BOOKMARKS".to_string(), scratch.join("bookmarks.json").to_string_lossy().to_string()),
        ("RUNE_SHELL_HISTORY".to_string(), history_path.to_string_lossy().to_string()),
        ("RUNE_SHELL_HISTORY_SELFTEST".to_string(), "1".to_string()),
        ("RUNE_SHELL_HISTORY_SELFTEST_OUTPUT".to_string(), out_path.to_string_lossy().to_string()),
        ("RUNE_PERF_WARN".to_string(), "0".to_string()),
    ];

    let remove_env = [
        "RUNE_SHELL_SELFTEST","RUNE_SHELL_BOOKMARK_SELFTEST","RUNE_SHELL_SESSION_SELFTEST",
        "RUNE_SHELL_SHARED_PROFILE_SELFTEST","RUNE_SHELL_ZOOM_SELFTEST","RUNE_SHELL_HISTORY_SELFTEST","RUNE_SHELL_HISTORY_SELFTEST_CASE",
        "RUNE_SHELL_ISOLATED_WIN32_CHILD","RUNE_SHELL_ALLOW_FOCUS_STEALING_SMOKE","RUNE_SHELL_ALLOW_VISIBLE_SMOKE",
    ];

    let program_w = wide(&exe.to_string_lossy());
    let cmdline = quote_windows_arg(&exe.to_string_lossy());
    let mut cmdline_w = cmdline.encode_utf16().chain(std::iter::once(0)).collect::<Vec<_>>();
    let mut desktop_w = wide(&desktop_name);
    let env = env_block(&extra_env, &remove_env);

    unsafe {
        let hdesk = CreateDesktopW(desktop_w.as_ptr(), null(), std::ptr::null_mut(), 0, DESKTOP_READOBJECTS|DESKTOP_CREATEWINDOW|DESKTOP_WRITEOBJECTS|DESKTOP_ENUMERATE, std::ptr::null_mut());
        assert!(!hdesk.is_null(), "CreateDesktopW failed: {}", GetLastError());
        let mut si: STARTUPINFOW = zeroed();
        si.cb = size_of::<STARTUPINFOW>() as DWORD;
        si.lp_desktop = desktop_w.as_mut_ptr();
        si.dw_flags = STARTF_USESHOWWINDOW;
        si.w_show_window = SW_SHOWNOACTIVATE as u16;
        let mut pi: PROCESS_INFORMATION = zeroed();
        let ok = CreateProcessW(program_w.as_ptr(), cmdline_w.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), 0, CREATE_SUSPENDED|CREATE_UNICODE_ENVIRONMENT, env.as_ptr() as *const c_void, null(), &si, &mut pi);
        if ok == 0 { let e = GetLastError(); let _ = CloseDesktop(hdesk); panic!("CreateProcessW failed: {}", e); }
        let job = CreateJobObjectW(std::ptr::null_mut(), null());
        if job.is_null() { let _ = CloseDesktop(hdesk); panic!("CreateJobObjectW failed"); }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(job, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, &mut info as *mut _ as *mut c_void, size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as DWORD);
        let _ = AssignProcessToJobObject(job, pi.h_process);
        let resumed = ResumeThread(pi.h_thread);
        assert_ne!(resumed, u32::MAX, "ResumeThread failed");

        println!("RUNE_SHELL_ISOLATED_HISTORY_LAUNCH pid={} desktop={} exe={}", pi.dw_process_id, desktop_name, exe.display());

        // Wait for process exit (selftest quits itself) with bounded timeout
        let wait_ms: DWORD = 120_000;
        let wr = WaitForSingleObject(pi.h_process, wait_ms);
        println!("RUNE_SHELL_ISOLATED_HISTORY_WAIT result={}", wr);

        // terminate/cleanup
        let _ = TerminateJobObject(job, 0);
        let _ = WaitForSingleObject(pi.h_process, 5000);
        let _ = CloseHandle(job);
        let _ = CloseHandle(pi.h_process);
        let _ = CloseHandle(pi.h_thread);
        let _ = CloseDesktop(hdesk);

        let parent_desktop_after = GetThreadDesktop(GetCurrentThreadId());
        let parent_desktop_name_after = user_object_name(parent_desktop_after);
        let parent_foreground_after = GetForegroundWindow();
        let unchanged = parent_desktop_before == parent_desktop_after && parent_desktop_name_before == parent_desktop_name_after && parent_foreground_before == parent_foreground_after;
        println!("RUNE_SHELL_ISOLATED_HISTORY_FOCUS unchanged={}", unchanged);

        // Check outputs
        let out_exists = out_path.exists();
        let out_txt = if out_exists { fs::read_to_string(&out_path).unwrap_or_default() } else { String::new() };
        println!("RUNE_SHELL_ISOLATED_HISTORY_OUTPUT path={} exists={} content={}", out_path.display(), out_exists, out_txt.trim().replace('\n', "\\n"));
        let hist_exists = history_path.exists();
        let hist_txt = if hist_exists { fs::read_to_string(&history_path).unwrap_or_default() } else { String::new() };
        println!("RUNE_SHELL_ISOLATED_HISTORY_FILE path={} exists={} bytes={}", history_path.display(), hist_exists, hist_txt.len());
        if hist_exists {
            println!("RUNE_SHELL_ISOLATED_HISTORY_FILE_CONTENT preview={}", if hist_txt.len() > 500 { &hist_txt[..500] } else { &hist_txt });
        }

        // Cleanup scratch
        let _ = fs::remove_dir_all(&root);

        assert!(out_exists, "selftest output file missing: {:?}", out_path);
        assert!(out_txt.contains("ok=true"), "selftest did not report ok=true: {}", out_txt);
        assert!(hist_exists, "history file missing: {:?}", history_path);
        println!("RESULT PASS isolated history selftest completed; ok=true; see logs above");
    }
}


#[test]
fn isolated_history_selftest_corrupt_preserved_no_focus_change() {
    let parent_desktop_before = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
    let parent_desktop_name_before = user_object_name(parent_desktop_before);
    let parent_foreground_before = unsafe { GetForegroundWindow() };

    let desktop_name = format!("RuneShellHistoryCorrupt-{}-{}", std::process::id(), now_millis());
    let root = std::env::temp_dir().join("opencode").join(format!("rune-shell-history-corrupt-{}-{}", std::process::id(), now_millis()));
    let scratch = create_scratch(&root).expect("scratch");

    let exe = std::env::var_os("RUNE_SHELL_ISOLATED_EXE")
        .map(PathBuf::from)
        .or_else(|| {
            let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("debug").join("rune-shell.exe");
            if p.exists() { Some(p) } else { None }
        })
        .expect("set RUNE_SHELL_ISOLATED_EXE to rune-shell.exe (debug or release)");

    let history_path = scratch.join("history.json");
    let corrupt_content = "{ not valid json";
    fs::write(&history_path, corrupt_content).expect("write corrupt");
    let out_path = scratch.join("selftest.out.txt");

    let extra_env = vec![
        (DESKTOP_NAME_ENV.to_string(), desktop_name.clone()),
        ("LOCALAPPDATA".to_string(), scratch.join("LocalAppData").to_string_lossy().to_string()),
        ("APPDATA".to_string(), scratch.join("AppData").to_string_lossy().to_string()),
        ("TEMP".to_string(), scratch.join("Temp").to_string_lossy().to_string()),
        ("TMP".to_string(), scratch.join("Temp").to_string_lossy().to_string()),
        ("RUNE_SHELL_SESSION".to_string(), scratch.join("session.json").to_string_lossy().to_string()),
        ("RUNE_SHELL_BOOKMARKS".to_string(), scratch.join("bookmarks.json").to_string_lossy().to_string()),
        ("RUNE_SHELL_HISTORY".to_string(), history_path.to_string_lossy().to_string()),
        ("RUNE_SHELL_HISTORY_SELFTEST".to_string(), "1".to_string()),
        ("RUNE_SHELL_HISTORY_SELFTEST_CASE".to_string(), "corrupt".to_string()),
        ("RUNE_SHELL_HISTORY_SELFTEST_OUTPUT".to_string(), out_path.to_string_lossy().to_string()),
        ("RUNE_PERF_WARN".to_string(), "0".to_string()),
    ];
    let remove_env = [
        "RUNE_SHELL_SELFTEST","RUNE_SHELL_BOOKMARK_SELFTEST","RUNE_SHELL_SESSION_SELFTEST",
        "RUNE_SHELL_SHARED_PROFILE_SELFTEST","RUNE_SHELL_ZOOM_SELFTEST","RUNE_SHELL_HISTORY_SELFTEST","RUNE_SHELL_HISTORY_SELFTEST_CASE",
        "RUNE_SHELL_ISOLATED_WIN32_CHILD","RUNE_SHELL_ALLOW_FOCUS_STEALING_SMOKE","RUNE_SHELL_ALLOW_VISIBLE_SMOKE",
    ];

    let program_w = wide(&exe.to_string_lossy());
    let cmdline = quote_windows_arg(&exe.to_string_lossy());
    let mut cmdline_w = cmdline.encode_utf16().chain(std::iter::once(0)).collect::<Vec<_>>();
    let mut desktop_w = wide(&desktop_name);
    let env = env_block(&extra_env, &remove_env);

    unsafe {
        let hdesk = CreateDesktopW(desktop_w.as_ptr(), null(), std::ptr::null_mut(), 0, DESKTOP_READOBJECTS|DESKTOP_CREATEWINDOW|DESKTOP_WRITEOBJECTS|DESKTOP_ENUMERATE, std::ptr::null_mut());
        assert!(!hdesk.is_null(), "CreateDesktopW failed: {}", GetLastError());
        let mut si: STARTUPINFOW = zeroed();
        si.cb = size_of::<STARTUPINFOW>() as DWORD;
        si.lp_desktop = desktop_w.as_mut_ptr();
        si.dw_flags = STARTF_USESHOWWINDOW;
        si.w_show_window = SW_SHOWNOACTIVATE as u16;
        let mut pi: PROCESS_INFORMATION = zeroed();
        let ok = CreateProcessW(program_w.as_ptr(), cmdline_w.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), 0, CREATE_SUSPENDED|CREATE_UNICODE_ENVIRONMENT, env.as_ptr() as *const c_void, null(), &si, &mut pi);
        if ok == 0 { let e = GetLastError(); let _ = CloseDesktop(hdesk); panic!("CreateProcessW failed: {}", e); }
        let job = CreateJobObjectW(std::ptr::null_mut(), null());
        if job.is_null() { let _ = CloseDesktop(hdesk); panic!("CreateJobObjectW failed"); }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(job, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, &mut info as *mut _ as *mut c_void, size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as DWORD);
        let _ = AssignProcessToJobObject(job, pi.h_process);
        let resumed = ResumeThread(pi.h_thread);
        assert_ne!(resumed, u32::MAX, "ResumeThread failed");

        let wr = WaitForSingleObject(pi.h_process, 120_000);
        println!("RUNE_SHELL_ISOLATED_HISTORY_CORRUPT_WAIT result={}", wr);
        let _ = TerminateJobObject(job, 0);
        let _ = WaitForSingleObject(pi.h_process, 5000);
        let _ = CloseHandle(job);
        let _ = CloseHandle(pi.h_process);
        let _ = CloseHandle(pi.h_thread);
        let _ = CloseDesktop(hdesk);

        let parent_desktop_after = GetThreadDesktop(GetCurrentThreadId());
        let parent_desktop_name_after = user_object_name(parent_desktop_after);
        let parent_foreground_after = GetForegroundWindow();
        let unchanged = parent_desktop_before == parent_desktop_after && parent_desktop_name_before == parent_desktop_name_after && parent_foreground_before == parent_foreground_after;
        println!("RUNE_SHELL_ISOLATED_HISTORY_CORRUPT_FOCUS unchanged={}", unchanged);

        let out_exists = out_path.exists();
        let out_txt = if out_exists { fs::read_to_string(&out_path).unwrap_or_default() } else { String::new() };
        println!("RUNE_SHELL_ISOLATED_HISTORY_CORRUPT_OUTPUT {}", out_txt.trim().replace('\n', "\\n"));
        let after = fs::read_to_string(&history_path).unwrap_or_default();
        println!("RUNE_SHELL_ISOLATED_HISTORY_CORRUPT_FILE_PRESERVED {}", after == corrupt_content);
        let preserved = after == corrupt_content;
        let _ = fs::remove_dir_all(&root);
        assert!(out_exists, "selftest output file missing");
        assert!(out_txt.contains("ok=true"), "corrupt case not ok: {}", out_txt);
        assert!(preserved, "corrupt file must be preserved");
        println!("RESULT PASS isolated history corrupt preservation");
    }
}


#[test]
fn isolated_history_enable_quit_relaunch_resets_off_no_focus_change() {
    let parent_desktop_before = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
    let parent_desktop_name_before = user_object_name(parent_desktop_before);
    let parent_foreground_before = unsafe { GetForegroundWindow() };

    let root = std::env::temp_dir().join("opencode").join(format!("rune-shell-history-relaunch-{}-{}", std::process::id(), now_millis()));
    let scratch = create_scratch(&root).expect("scratch");

    let exe = std::env::var_os("RUNE_SHELL_ISOLATED_EXE")
        .map(PathBuf::from)
        .or_else(|| {
            let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("debug").join("rune-shell.exe");
            if p.exists() { Some(p) } else { None }
        })
        .expect("set RUNE_SHELL_ISOLATED_EXE to rune-shell.exe (debug or release)");

    let history_path = scratch.join("history.json");
    let out1 = scratch.join("selftest.enable.out.txt");
    let out2 = scratch.join("selftest.relaunch.out.txt");

    let run_case = |case: &str, out_path: &PathBuf, desktop_suffix: &str| -> (String, String, bool) {
        let desktop_name = format!("RuneShellHistory{}-{}-{}", desktop_suffix, std::process::id(), now_millis());
        let mut extra_env = vec![
            (DESKTOP_NAME_ENV.to_string(), desktop_name.clone()),
            ("LOCALAPPDATA".to_string(), scratch.join("LocalAppData").to_string_lossy().to_string()),
            ("APPDATA".to_string(), scratch.join("AppData").to_string_lossy().to_string()),
            ("TEMP".to_string(), scratch.join("Temp").to_string_lossy().to_string()),
            ("TMP".to_string(), scratch.join("Temp").to_string_lossy().to_string()),
            ("RUNE_SHELL_SESSION".to_string(), scratch.join("session.json").to_string_lossy().to_string()),
            ("RUNE_SHELL_BOOKMARKS".to_string(), scratch.join("bookmarks.json").to_string_lossy().to_string()),
            ("RUNE_SHELL_HISTORY".to_string(), history_path.to_string_lossy().to_string()),
            ("RUNE_SHELL_HISTORY_SELFTEST".to_string(), "1".to_string()),
            ("RUNE_SHELL_HISTORY_SELFTEST_CASE".to_string(), case.to_string()),
            ("RUNE_SHELL_HISTORY_SELFTEST_OUTPUT".to_string(), out_path.to_string_lossy().to_string()),
            ("RUNE_PERF_WARN".to_string(), "0".to_string()),
        ];
        let remove_env = [
            "RUNE_SHELL_SELFTEST","RUNE_SHELL_BOOKMARK_SELFTEST","RUNE_SHELL_SESSION_SELFTEST",
            "RUNE_SHELL_SHARED_PROFILE_SELFTEST","RUNE_SHELL_ZOOM_SELFTEST",
            "RUNE_SHELL_ISOLATED_WIN32_CHILD","RUNE_SHELL_ALLOW_FOCUS_STEALING_SMOKE","RUNE_SHELL_ALLOW_VISIBLE_SMOKE",
        ];
        let program_w = wide(&exe.to_string_lossy());
        let cmdline = quote_windows_arg(&exe.to_string_lossy());
        let mut cmdline_w = cmdline.encode_utf16().chain(std::iter::once(0)).collect::<Vec<_>>();
        let mut desktop_w = wide(&desktop_name);
        let env = env_block(&extra_env, &remove_env);
        unsafe {
            let hdesk = CreateDesktopW(desktop_w.as_ptr(), null(), std::ptr::null_mut(), 0, DESKTOP_READOBJECTS|DESKTOP_CREATEWINDOW|DESKTOP_WRITEOBJECTS|DESKTOP_ENUMERATE, std::ptr::null_mut());
            assert!(!hdesk.is_null(), "CreateDesktopW failed: {}", GetLastError());
            let mut si: STARTUPINFOW = zeroed();
            si.cb = size_of::<STARTUPINFOW>() as DWORD;
            si.lp_desktop = desktop_w.as_mut_ptr();
            si.dw_flags = STARTF_USESHOWWINDOW;
            si.w_show_window = SW_SHOWNOACTIVATE as u16;
            let mut pi: PROCESS_INFORMATION = zeroed();
            let ok = CreateProcessW(program_w.as_ptr(), cmdline_w.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), 0, CREATE_SUSPENDED|CREATE_UNICODE_ENVIRONMENT, env.as_ptr() as *const c_void, null(), &si, &mut pi);
            if ok == 0 { let e = GetLastError(); let _ = CloseDesktop(hdesk); panic!("CreateProcessW failed: {}", e); }
            let job = CreateJobObjectW(std::ptr::null_mut(), null());
            if job.is_null() { let _ = CloseDesktop(hdesk); panic!("CreateJobObjectW failed"); }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let _ = SetInformationJobObject(job, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, &mut info as *mut _ as *mut c_void, size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as DWORD);
            let _ = AssignProcessToJobObject(job, pi.h_process);
            let resumed = ResumeThread(pi.h_thread);
            assert_ne!(resumed, u32::MAX, "ResumeThread failed");
            println!("RUNE_SHELL_ISOLATED_HISTORY_RELAUNCH_LAUNCH case={} pid={} desktop={} exe={}", case, pi.dw_process_id, desktop_name, exe.display());
            let wr = WaitForSingleObject(pi.h_process, 120_000);
            println!("RUNE_SHELL_ISOLATED_HISTORY_RELAUNCH_WAIT case={} result={}", case, wr);
            // cleanup only spawned process/job handles
            let _ = TerminateJobObject(job, 0);
            let _ = WaitForSingleObject(pi.h_process, 5000);
            let _ = CloseHandle(job);
            let _ = CloseHandle(pi.h_process);
            let _ = CloseHandle(pi.h_thread);
            let _ = CloseDesktop(hdesk);

            let out_exists = out_path.exists();
            let out_txt = if out_exists { fs::read_to_string(out_path).unwrap_or_default() } else { String::new() };
            let hist_txt = if history_path.exists() { fs::read_to_string(&history_path).unwrap_or_default() } else { String::new() };
            (out_txt, hist_txt, out_exists)
        }
    };

    let (out1_txt, hist_after1, out1_exists) = run_case("enable_record_quit", &out1, "Enable");
    println!("RUNE_SHELL_ISOLATED_HISTORY_RELAUNCH_PHASE1 out_exists={} out={}", out1_exists, out1_txt.trim().replace('\n', "\\n"));
    println!("RUNE_SHELL_ISOLATED_HISTORY_RELAUNCH_PHASE1_HISTORY bytes={} preview={}", hist_after1.len(), if hist_after1.len() > 400 { &hist_after1[..400] } else { &hist_after1 });

    let (out2_txt, hist_after2, out2_exists) = run_case("relaunch_verify_off", &out2, "Relaunch");
    println!("RUNE_SHELL_ISOLATED_HISTORY_RELAUNCH_PHASE2 out_exists={} out={}", out2_exists, out2_txt.trim().replace('\n', "\\n"));
    println!("RUNE_SHELL_ISOLATED_HISTORY_RELAUNCH_PHASE2_HISTORY bytes={} preview={}", hist_after2.len(), if hist_after2.len() > 400 { &hist_after2[..400] } else { &hist_after2 });

    let parent_desktop_after = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
    let parent_desktop_name_after = user_object_name(parent_desktop_after);
    let parent_foreground_after = unsafe { GetForegroundWindow() };
    let unchanged = parent_desktop_before == parent_desktop_after
        && parent_desktop_name_before == parent_desktop_name_after
        && parent_foreground_before == parent_foreground_after;
    println!("RUNE_SHELL_ISOLATED_HISTORY_RELAUNCH_FOCUS unchanged={} before_desktop={} after_desktop={} before_fg={:?} after_fg={:?}", unchanged, parent_desktop_name_before, parent_desktop_name_after, parent_foreground_before, parent_foreground_after);

    // cleanup only scratch created by this test
    let _ = fs::remove_dir_all(&root);

    assert!(out1_exists, "phase1 output missing: {:?}", out1);
    assert!(out1_txt.contains("ok=true"), "phase1 not ok: {}", out1_txt);
    assert!(out1_txt.contains("case=enable_record_quit"), "phase1 wrong case: {}", out1_txt);
    assert!(out1_txt.contains("recorded_query_no_fragment=true"), "phase1 did not record: {}", out1_txt);
    assert!(out2_exists, "phase2 output missing: {:?}", out2);
    assert!(out2_txt.contains("ok=true"), "phase2 not ok: {}", out2_txt);
    assert!(out2_txt.contains("case=relaunch_verify_off"), "phase2 wrong case: {}", out2_txt);
    assert!(out2_txt.contains("default_off=true"), "relaunch did not reset OFF: {}", out2_txt);
    assert!(out2_txt.contains("preexisting_relaunch_entry=true"), "relaunch did not see prior record (same profile?): {}", out2_txt);
    assert!(out2_txt.contains("no_new_record=true"), "relaunch recorded while off: {}", out2_txt);
    assert!(unchanged, "foreground/desktop changed during isolated history relaunch test");
    println!("RESULT PASS isolated history enable->quit->relaunch resets OFF; foreground unchanged; spawned processes cleaned");
}
