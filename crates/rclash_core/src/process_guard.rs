//! Lifecycle binding and scheduling policy for managed core child processes.

#[cfg(target_os = "windows")]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SET_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};

#[cfg(target_os = "windows")]
fn open_process_for_policy(pid: u32, extra: u32) -> Option<HANDLE> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_SET_INFORMATION | extra, 0, pid);
        if h.is_null() || (h as isize == -1) {
            None
        } else {
            Some(h)
        }
    }
}

/// Keeps the managed core attached to a Windows Job Object configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. When the owning process (the GUI client or the
/// elevated service) exits or is killed unexpectedly, the OS closes the job handle and
/// terminates the core with it — preventing orphaned `concord.exe` processes from
/// holding proxy ports or leaving TUN adapters stranded.
pub struct CoreProcessGuard {
    #[cfg(target_os = "windows")]
    _job: std::os::windows::io::OwnedHandle,
}

impl CoreProcessGuard {
    pub fn attach_pid(pid: u32) -> Option<Self> {
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::io::FromRawHandle;
            use windows_sys::Win32::System::JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject,
                JobObjectExtendedLimitInformation, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            };

            let Some(proc_h) = open_process_for_policy(pid, 0) else {
                return None;
            };
            unsafe {
                let raw_job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if raw_job.is_null() || (raw_job as isize == -1) {
                    CloseHandle(proc_h);
                    return None;
                }
                let job = std::os::windows::io::OwnedHandle::from_raw_handle(raw_job);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok_cfg = SetInformationJobObject(
                    raw_job,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                ) != 0;
                let ok_assign = ok_cfg && AssignProcessToJobObject(raw_job, proc_h) != 0;
                CloseHandle(proc_h);
                if !ok_assign {
                    // Dropping `job` with KILL_ON_CLOSE not assigned does not touch child.
                    return None;
                }
                Some(Self { _job: job })
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = pid;
            None
        }
    }
}

/// Disables Windows execution-speed power throttling on the forwarding core so Windows 11
/// does not confine packet forwarding to efficiency cores or background QoS.
/// Best effort: failure to query or set the policy never blocks core startup.
pub fn disable_power_throttling_pid(pid: u32) {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::Threading::{
            GetProcessInformation, SetProcessInformation, PROCESS_POWER_THROTTLING_STATE,
            PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            ProcessPowerThrottling,
        };
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        let Some(proc_h) = open_process_for_policy(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
            return;
        };
        unsafe {
            let mut policy = PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: 0,
                StateMask: 0,
            };
            if GetProcessInformation(
                proc_h,
                ProcessPowerThrottling,
                &mut policy as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            ) != 0
                && policy.ControlMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED == 0
            {
                policy.ControlMask |= PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
                policy.StateMask &= !PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
                let _ = SetProcessInformation(
                    proc_h,
                    ProcessPowerThrottling,
                    &policy as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
                );
            }
            CloseHandle(proc_h);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = pid;
    }
}
