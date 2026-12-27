//! Event-driven system proxy registry watcher (Windows `RegNotifyChangeKeyValue`).

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_NOTIFY,
        KEY_READ, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, SetEvent, WaitForMultipleObjects,
    };

    const SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    /// Millis of the last system proxy write performed by this process (so our own registry
    /// notifications never re-trigger a write loop).
    pub static LAST_SELF_WRITE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    pub fn note_self_write() {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        LAST_SELF_WRITE_MS.store(ms, std::sync::atomic::Ordering::Relaxed);
    }

    pub struct SysproxyWatchHandle {
        stop: Arc<AtomicBool>,
        stop_event: std::os::windows::io::OwnedHandle,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for SysproxyWatchHandle {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            unsafe {
                SetEvent(self.stop_event.as_raw_handle());
            }
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
        }
    }

    pub fn spawn<F>(on_change: F) -> Option<SysproxyWatchHandle>
    where
        F: Fn() + Send + 'static,
    {
        let (change_evt, stop_event) = unsafe {
            let change_raw = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            if change_raw.is_null() || (change_raw as isize) == -1 {
                return None;
            }
            let change_evt = std::os::windows::io::OwnedHandle::from_raw_handle(change_raw);
            let stop_raw = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
            if stop_raw.is_null() || (stop_raw as isize) == -1 {
                return None;
            }
            (change_evt, std::os::windows::io::OwnedHandle::from_raw_handle(stop_raw))
        };

        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let change_ptr = change_evt.as_raw_handle() as usize;
        let stop_ptr = stop_event.as_raw_handle() as usize;
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();

        let thread = std::thread::Builder::new()
            .name("sysproxy-watch".into())
            .spawn(move || {
                let to_wide = |s: &str| {
                    OsStr::new(s).encode_wide().chain(Some(0)).collect::<Vec<u16>>()
                };
                let wsub = to_wide(SUBKEY);
                let mut hkey: HKEY = std::ptr::null_mut();
                let rc = unsafe {
                    RegOpenKeyExW(
                        HKEY_CURRENT_USER,
                        wsub.as_ptr(),
                        0,
                        KEY_READ | KEY_NOTIFY,
                        &mut hkey,
                    )
                };
                if rc != ERROR_SUCCESS {
                    let _ = ready_tx.send(false);
                    return;
                }
                let change_evt_h = change_ptr as HANDLE;
                let stop_evt_h = stop_ptr as HANDLE;
                let _ = ready_tx.send(true);
                loop {
                    if stop_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    let rc_n = unsafe {
                        RegNotifyChangeKeyValue(
                            hkey,
                            0,
                            REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME,
                            change_evt_h,
                            1,
                        )
                    };
                    if rc_n != ERROR_SUCCESS {
                        if stop_thread.load(Ordering::SeqCst) {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(2000));
                        continue;
                    }
                    let handles = [change_evt_h, stop_evt_h];
                    let wr = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, 2000) };
                    if wr != WAIT_OBJECT_0 {
                        continue;
                    }
                    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
                    loop {
                        if stop_thread.load(Ordering::SeqCst) {
                            break;
                        }
                        let rem = deadline.saturating_duration_since(std::time::Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        let ms = rem.as_millis().clamp(1, 500) as u32;
                        let r2 = unsafe { WaitForMultipleObjects(1, [stop_evt_h].as_ptr(), 0, ms) };
                        if r2 == WAIT_OBJECT_0 {
                            break;
                        }
                    }
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                    let last_self = LAST_SELF_WRITE_MS.load(Ordering::Relaxed);
                    if !stop_thread.load(Ordering::SeqCst)
                        && now_ms.saturating_sub(last_self) > 2500
                    {
                        on_change();
                    }
                }
                unsafe {
                    RegCloseKey(hkey);
                }
            })
            .ok()?;

        let ok = ready_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap_or(false);
        if !ok {
            stop.store(true, Ordering::SeqCst);
            unsafe {
                SetEvent(stop_event.as_raw_handle());
            }
            let _ = thread.join();
            return None;
        }
        Some(SysproxyWatchHandle {
            stop,
            stop_event,
            thread: Some(thread),
        })
    }
}

#[cfg(target_os = "windows")]
pub use imp::{note_self_write, spawn, SysproxyWatchHandle};

#[cfg(not(target_os = "windows"))]
pub struct SysproxyWatchHandle;

#[cfg(not(target_os = "windows"))]
pub fn note_self_write() {}

#[cfg(not(target_os = "windows"))]
pub fn spawn<F>(_on_change: F) -> Option<SysproxyWatchHandle>
where
    F: Fn() + Send + 'static,
{
    None
}
