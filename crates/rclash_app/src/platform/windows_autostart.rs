use std::path::Path;
use std::sync::Mutex;
use windows::core::{w, Result as WinResult, BSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_FILE_NOT_FOUND, HANDLE, HLOCAL, RPC_E_CHANGED_MODE,
};
use windows::Win32::Security::{
    Authorization::ConvertSidToStringSidW, GetTokenInformation, TokenUser, SECURITY_MAX_SID_SIZE,
    TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Variant::VARIANT;

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE: PCWSTR = w!("Rclash-CPUI");

// Serialize startup migration with Settings. An explicit toggle always wins, even
// when the startup worker has not yet been scheduled.
static USER_CHANGED_SETTING: Mutex<bool> = Mutex::new(false);

pub(super) fn sync_on_startup() {
    std::thread::spawn(|| {
        let changed = USER_CHANGED_SETTING
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *changed || (std::env::args_os().any(|a| a == "--autostart") && !has_run_entry()) {
            return;
        }
        if let Err(err) = enable() {
            eprintln!("[rclash] Failed to refresh Windows autostart: {err}");
        }
    });
}

pub(super) fn is_enabled() -> bool {
    has_run_entry()
        || with_task(|folder, name, _| unsafe { Ok(folder.GetTask(name)?.Enabled()?.as_bool()) })
            .unwrap_or(false)
}

pub(super) fn set_enabled(enabled: bool) -> Result<(), String> {
    let mut changed = USER_CHANGED_SETTING
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *changed = true;
    if enabled {
        return enable();
    }

    let task = with_task(|folder, name, _| unsafe {
        match folder.DeleteTask(name, 0) {
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(()),
            result => result,
        }
    });
    let run = remove_run_entry();
    task.and(run)
        .map_err(|e| format!("Failed to remove Windows autostart: {e}"))
}

fn enable() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot find executable: {e}"))?;
    let task = with_task(|folder, name, sid| unsafe {
        let xml = BSTR::from(super::windows_logon_task(sid, &exe));
        folder.RegisterTask(
            name,
            &xml,
            TASK_CREATE_OR_UPDATE.0,
            &VARIANT::from(sid),
            &VARIANT::default(),
            TASK_LOGON_INTERACTIVE_TOKEN,
            &VARIANT::default(),
        )?;
        Ok(())
    });
    match task {
        Ok(()) => remove_run_entry().map_err(|e| format!("Failed to remove legacy Run entry: {e}")),
        Err(err) => {
            eprintln!("[rclash] Logon task unavailable ({err}), using HKCU Run");
            set_run_entry(&exe)
                .map_err(|e| format!("Logon task failed: {err}. HKCU Run failed: {e}"))
        }
    }
}

fn with_task<T>(action: impl FnOnce(&ITaskFolder, &BSTR, &str) -> WinResult<T>) -> WinResult<T> {
    let sid = current_sid()?;
    let name = BSTR::from(format!("Rclash-CPUI-{sid}"));
    unsafe {
        // The UI event loop may already own the calling thread's apartment.
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if init != RPC_E_CHANGED_MODE {
            init.ok()?;
        }
        let result = (|| {
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let empty = VARIANT::default();
            service.Connect(&empty, &empty, &empty, &empty)?;
            let folder = service.GetFolder(&BSTR::from("\\"))?;
            action(&folder, &name, &sid)
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result
    }
}

fn current_sid() -> WinResult<String> {
    // TokenUser returns the header followed by the variable-length SID.
    #[repr(C)]
    struct UserBuffer {
        user: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut buffer = UserBuffer {
            user: TOKEN_USER::default(),
            sid: [0; SECURITY_MAX_SID_SIZE as usize],
        };
        let mut size = 0;
        let read = GetTokenInformation(
            token,
            TokenUser,
            Some(std::ptr::addr_of_mut!(buffer).cast()),
            std::mem::size_of::<UserBuffer>() as u32,
            &mut size,
        );
        let _ = CloseHandle(token);
        read?;
        let mut ptr = PWSTR::null();
        ConvertSidToStringSidW(buffer.user.User.Sid, &mut ptr)?;
        let sid = String::from_utf16_lossy(ptr.as_wide());
        let _ = LocalFree(Some(HLOCAL(ptr.0.cast())));
        Ok(sid)
    }
}

fn has_run_entry() -> bool {
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            VALUE,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
        .is_ok()
    }
}

fn remove_run_entry() -> WinResult<()> {
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, VALUE) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    status.ok()
}

fn set_run_entry(exe: &Path) -> WinResult<()> {
    let cmd: Vec<u16> = format!("\"{}\" --autostart\0", exe.display())
        .encode_utf16()
        .collect();
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN,
            VALUE,
            REG_SZ.0,
            Some(cmd.as_ptr().cast()),
            (cmd.len() * 2) as u32,
        )
        .ok()
    }
}
