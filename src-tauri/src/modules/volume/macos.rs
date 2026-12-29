//! Core Audio: the default output's main volume.

use std::ffi::c_void;
use std::sync::mpsc::Sender;

use super::{Command, Level};

type ObjectId = u32;

#[repr(C)]
#[derive(Clone, Copy)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

type Listener = extern "C" fn(ObjectId, u32, *const Address, *mut c_void) -> i32;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyData(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn AudioObjectSetPropertyData(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> i32;
    fn AudioObjectAddPropertyListener(
        object: ObjectId,
        address: *const Address,
        listener: Listener,
        client: *mut c_void,
    ) -> i32;
    fn AudioObjectRemovePropertyListener(
        object: ObjectId,
        address: *const Address,
        listener: Listener,
        client: *mut c_void,
    ) -> i32;
}

// The main volume of any output, stereo ones included, is AudioToolbox's.
#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {}

const fn code(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}

const SYSTEM: ObjectId = 1;
const DEFAULT_OUTPUT: Address = Address {
    selector: code(b"dOut"),
    scope: code(b"glob"),
    element: 0,
};
const VOLUME: Address = Address {
    selector: code(b"vmvc"),
    scope: code(b"outp"),
    element: 0,
};
const MUTE: Address = Address {
    selector: code(b"mute"),
    scope: code(b"outp"),
    element: 0,
};

/// # Safety
/// `T` must be the property's own type.
unsafe fn get<T: Default>(object: ObjectId, address: &Address) -> Option<T> {
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            address,
            0,
            std::ptr::null(),
            &mut size,
            (&raw mut value).cast(),
        )
    };
    (status == 0).then_some(value)
}

/// # Safety
/// `T` must be the property's own type.
unsafe fn set<T>(object: ObjectId, address: &Address, value: T) {
    let status = unsafe {
        AudioObjectSetPropertyData(
            object,
            address,
            0,
            std::ptr::null(),
            size_of::<T>() as u32,
            (&raw const value).cast(),
        )
    };
    if status != 0 {
        log::warn!("volume: Core Audio error {status}");
    }
}

/// Called by Core Audio on a thread of its own.
extern "C" fn changed(_: ObjectId, _: u32, _: *const Address, client: *mut c_void) -> i32 {
    // Never freed, see `Output::watch`.
    let changes = unsafe { &*client.cast::<Sender<Command>>() };
    let _ = changes.send(Command::DeviceChanged);
    0
}

pub(super) struct Output {
    device: Option<ObjectId>,
    changes: *mut c_void,
}

impl Output {
    pub fn watch(changes: Sender<Command>) -> Result<Self, String> {
        // Left in memory (a few bytes each time the module starts): Core
        // Audio may still be calling back while the listeners are removed.
        let changes = std::ptr::from_ref(Box::leak(Box::new(changes)))
            .cast_mut()
            .cast();
        let status =
            unsafe { AudioObjectAddPropertyListener(SYSTEM, &DEFAULT_OUTPUT, changed, changes) };
        if status != 0 {
            return Err(format!("Core Audio error {status}"));
        }
        Ok(Self {
            device: None,
            changes,
        })
    }

    fn forget(&mut self) {
        if let Some(device) = self.device.take() {
            for address in [&VOLUME, &MUTE] {
                unsafe {
                    AudioObjectRemovePropertyListener(device, address, changed, self.changes)
                };
            }
        }
    }

    /// Follows the default output, which may be another one than last time.
    /// `None` too for one without a volume (a screen's speakers, often).
    pub fn level(&mut self) -> Option<Level> {
        let device = unsafe { get::<ObjectId>(SYSTEM, &DEFAULT_OUTPUT) }.filter(|d| *d != 0);
        if device != self.device {
            self.forget();
            if let Some(device) = device {
                for address in [&VOLUME, &MUTE] {
                    unsafe {
                        AudioObjectAddPropertyListener(device, address, changed, self.changes)
                    };
                }
            }
            self.device = device;
        }
        let volume = unsafe { get::<f32>(device?, &VOLUME) }?;
        let muted = unsafe { get::<u32>(device?, &MUTE) }.unwrap_or(0) != 0;
        Some(Level {
            percent: (volume * 100.0).round().clamp(0.0, 100.0) as u8,
            muted,
        })
    }

    pub fn set(&self, percent: u8) {
        if let Some(device) = self.device {
            unsafe { set(device, &VOLUME, f32::from(percent) / 100.0) };
        }
    }

    pub fn set_muted(&self, muted: bool) {
        if let Some(device) = self.device {
            unsafe { set(device, &MUTE, u32::from(muted)) };
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.forget();
        unsafe {
            AudioObjectRemovePropertyListener(SYSTEM, &DEFAULT_OUTPUT, changed, self.changes)
        };
    }
}
