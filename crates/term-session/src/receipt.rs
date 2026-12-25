//! Lets a shell know that its message has been read.
//!
//! PowerShell sends messages as titles of the window. Most consoles of Windows tell what is on their
//! screen only every 16 ms or so, and then the title last. A shell that went on right away would get the
//! output of its next command in front of the message, or lose the message to the next one.

use std::ptr;

use uuid::Uuid;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

/// An event of Windows that the shell can wait for.
pub struct Receipt {
    event: HANDLE,
    name: String,
}

// SAFETY: every thread can use the handle of an event.
unsafe impl Send for Receipt {}
unsafe impl Sync for Receipt {}

impl Receipt {
    pub fn new() -> Option<Self> {
        let name = format!(r"Local\Tact-{}", Uuid::new_v4());
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name ends with a zero, and is there until the call returns.
        let event = unsafe { CreateEventW(ptr::null(), 0, 0, wide.as_ptr()) };
        (!event.is_null()).then_some(Self { event, name })
    }

    /// What the shell opens it by.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn give(&self) {
        // SAFETY: the handle is open until `self` is dropped.
        unsafe { SetEvent(self.event) };
    }
}

impl Drop for Receipt {
    fn drop(&mut self) {
        // SAFETY: nobody has closed it before.
        unsafe { CloseHandle(self.event) };
    }
}
