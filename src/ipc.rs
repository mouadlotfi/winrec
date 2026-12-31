// Single-instance mutex and cross-process command events.

use std::thread;
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, OpenMutexW, ResetEvent, SetEvent,
    WaitForSingleObject, EVENT_MODIFY_STATE, SYNCHRONIZATION_ACCESS_RIGHTS,
};

pub const MUTEX_NAME: PCWSTR = w!("Local\\winrec_mutex_v2");
pub const STOP_NAME: PCWSTR = w!("Local\\winrec_stop_v2");
pub const TOGGLE_NAME: PCWSTR = w!("Local\\winrec_toggle_v2");
pub const ABORT_NAME: PCWSTR = w!("Local\\winrec_abort_v2");
pub const PAUSE_NAME: PCWSTR = w!("Local\\winrec_pause_v2");
const SYNCHRONIZE: SYNCHRONIZATION_ACCESS_RIGHTS = SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000);

#[derive(Clone, Copy)]
pub struct EventHandles {
    pub stop: HANDLE,
    pub toggle: HANDLE,
    pub abort: HANDLE,
    pub pause: HANDLE,
}

pub struct Session {
    _mutex: HANDLE,
    events: EventHandles,
}

impl Session {
    pub fn begin() -> Result<Option<Self>, Box<dyn std::error::Error + Send + Sync>> {
        unsafe {
            let events = match OwnedEvents::create() {
                Ok(e) => e,
                Err(e) => return Err(e.into()),
            };
            SetLastError(WIN32_ERROR(0));
            let mutex = match CreateMutexW(None, false, MUTEX_NAME) {
                Ok(m) => m,
                Err(e) => return Err(e.into()),
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(mutex);
                return Ok(None);
            }
            Ok(Some(Self { _mutex: mutex, events: events.into_handles() }))
        }
    }

    pub fn reset_events(&self) {
        self.events.reset();
    }

    pub fn record_events(&self) -> EventHandles {
        self.events
    }

    pub fn any_signaled(&self) -> bool {
        self.events.any_signaled()
    }
}

impl EventHandles {
    pub fn reset(&self) {
        unsafe {
            let _ = ResetEvent(self.stop);
            let _ = ResetEvent(self.toggle);
            let _ = ResetEvent(self.abort);
            let _ = ResetEvent(self.pause);
        }
    }

    pub fn any_signaled(&self) -> bool {
        unsafe {
            WaitForSingleObject(self.stop, 0) == WAIT_OBJECT_0
                || WaitForSingleObject(self.toggle, 0) == WAIT_OBJECT_0
                || WaitForSingleObject(self.abort, 0) == WAIT_OBJECT_0
                || WaitForSingleObject(self.pause, 0) == WAIT_OBJECT_0
        }
    }

    unsafe fn close(&self) {
        for h in [self.pause, self.abort, self.toggle, self.stop] {
            let _ = CloseHandle(h);
        }
    }
}

struct OwnedEvents(EventHandles);

impl OwnedEvents {
    unsafe fn create() -> Result<Self, windows::core::Error> {
        let stop = CreateEventW(None, true, false, STOP_NAME)?;
        let mut handles = EventHandles { stop, toggle: HANDLE::default(), abort: HANDLE::default(), pause: HANDLE::default() };
        let rest = [(TOGGLE_NAME, 0usize), (ABORT_NAME, 1), (PAUSE_NAME, 2)];
        for (name, idx) in rest {
            match CreateEventW(None, true, false, name) {
                Ok(h) => match idx {
                    0 => handles.toggle = h,
                    1 => handles.abort = h,
                    _ => handles.pause = h,
                },
                Err(e) => {
                    let _ = CloseHandle(handles.stop);
                    if idx > 1 {
                        let _ = CloseHandle(handles.toggle);
                        let _ = CloseHandle(handles.abort);
                    } else if idx > 0 {
                        let _ = CloseHandle(handles.toggle);
                    }
                    return Err(e);
                }
            }
        }
        Ok(Self(handles))
    }

    fn into_handles(self) -> EventHandles {
        let h = self.0;
        std::mem::forget(self);
        h
    }
}

impl Drop for OwnedEvents {
    fn drop(&mut self) {
        unsafe { self.0.close() }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            self.events.close();
            let _ = CloseHandle(self._mutex);
        }
    }
}

pub fn is_active() -> bool {
    unsafe {
        match OpenMutexW(SYNCHRONIZE, false, MUTEX_NAME) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

fn signal_event(name: PCWSTR) -> bool {
    unsafe {
        match OpenEventW(EVENT_MODIFY_STATE, false, name) {
            Ok(h) => {
                let r = SetEvent(h).is_ok();
                let _ = CloseHandle(h);
                r
            }
            Err(_) => false,
        }
    }
}

pub fn signal_retrying(name: PCWSTR) -> bool {
    for _ in 0..50 {
        if signal_event(name) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}
