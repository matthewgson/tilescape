//! Global hot keys through Carbon, which needs no permission and works during password entry.

use crate::app::{Event, post};
use crate::config::Binding;
use crate::ffi::{Id, NIL};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct KeyId {
    signature: u32,
    id: u32,
}

#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

unsafe extern "C" {
    fn GetEventDispatcherTarget() -> Id;
    fn InstallEventHandler(target: Id, f: extern "C" fn(Id, Id, Id) -> i32, n: usize, types: *const EventType, data: Id, out: *mut Id) -> i32;
    fn RegisterEventHotKey(key: u32, mods: u32, id: KeyId, target: Id, options: u32, out: *mut Id) -> i32;
    fn UnregisterEventHotKey(k: Id) -> i32;
    fn GetEventParameter(e: Id, name: u32, kind: u32, actual: Id, size: usize, actual_size: Id, out: *mut KeyId) -> i32;
    fn GetEventKind(e: Id) -> u32;
}

const TILESCAPE: u32 = u32::from_be_bytes(*b"tile");

extern "C" fn pressed(_: Id, event: Id, _: Id) -> i32 {
    let mut k = KeyId::default();
    let (direct, hkid) = (u32::from_be_bytes(*b"----"), u32::from_be_bytes(*b"hkid"));
    let e = unsafe { GetEventParameter(event, direct, hkid, NIL, size_of::<KeyId>(), NIL, &mut k) };
    if e != 0 || k.signature != TILESCAPE {
        return -9874; // Not ours: pass it on.
    }
    post(Event::Key { index: k.id as usize, down: unsafe { GetEventKind(event) } == 5 });
    0
}

#[derive(Default)]
pub struct Keys(Vec<Id>);

impl Keys {
    pub fn new() -> Keys {
        let class = u32::from_be_bytes(*b"keyb");
        let types = [EventType { class, kind: 5 }, EventType { class, kind: 6 }];
        unsafe { InstallEventHandler(GetEventDispatcherTarget(), pressed, 2, types.as_ptr(), NIL, &mut NIL.clone()) };
        Keys::default()
    }

    /// Replace the registered keys. Returns those that another app holds.
    pub fn set(&mut self, bindings: &[Binding]) -> Vec<String> {
        for k in self.0.drain(..) {
            unsafe { UnregisterEventHotKey(k) };
        }
        let mut taken = vec![];
        for (i, b) in bindings.iter().enumerate() {
            let mut out = NIL;
            let id = KeyId { signature: TILESCAPE, id: i as u32 };
            let e = unsafe { RegisterEventHotKey(b.key, b.mods, id, GetEventDispatcherTarget(), 0, &mut out) };
            if e == 0 {
                self.0.push(out);
            } else {
                taken.push(b.text.clone());
            }
        }
        taken
    }
}
