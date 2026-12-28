//! Hand-written bindings to the system frameworks, and thin safe wrappers around them.
//!
//! Private SkyLight functions are looked up at run time. If a macOS update drops one, the feature
//! that needs it turns off; Tilescape still starts. Apple silicon only: `msg!` relies on its calling
//! convention.

#![allow(non_upper_case_globals)]

use crate::geom::{Point, Rect};
use std::ffi::{CStr, c_char, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

pub type Id = *mut c_void;
pub const NIL: Id = null_mut();

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub w: f64,
    pub h: f64,
}

// --- Frameworks -----------------------------------------------------------------------------

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}
#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {}
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub fn CFRetain(o: Id) -> Id;
    fn CFRelease(o: Id);
    pub fn CFEqual(a: Id, b: Id) -> u8;
    fn CFGetTypeID(o: Id) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithBytes(a: Id, b: *const u8, n: isize, enc: u32, ext: u8) -> Id;
    fn CFStringGetCString(s: Id, b: *mut c_char, n: isize, enc: u32) -> u8;
    fn CFStringGetLength(s: Id) -> isize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(b: Id) -> u8;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(n: Id, t: isize, out: *mut c_void) -> u8;
    fn CFNumberCreate(a: Id, t: isize, v: *const c_void) -> Id;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(a: Id) -> isize;
    fn CFArrayGetValueAtIndex(a: Id, i: isize) -> Id;
    fn CFArrayCreate(a: Id, v: *const Id, n: isize, cb: *const c_void) -> Id;
    fn CFDictionaryGetValue(d: Id, k: Id) -> Id;
    fn CFDictionaryCreate(a: Id, k: *const Id, v: *const Id, n: isize, kc: *const c_void, vc: *const c_void) -> Id;
    static kCFTypeArrayCallBacks: c_void;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFBooleanTrue: Id;
    static kCFBooleanFalse: Id;
    pub static kCFRunLoopDefaultMode: Id;
    pub static kCFRunLoopCommonModes: Id;
    pub fn CFRunLoopGetCurrent() -> Id;
    pub fn CFRunLoopGetMain() -> Id;
    pub fn CFRunLoopRunInMode(mode: Id, secs: f64, return_after: u8) -> i32;
    pub fn CFRunLoopWakeUp(rl: Id);
    pub fn CFRunLoopAddSource(rl: Id, src: Id, mode: Id);
    pub fn CFRunLoopRemoveSource(rl: Id, src: Id, mode: Id);
    fn CFRunLoopSourceCreate(a: Id, order: isize, ctx: *mut SourceContext) -> Id;
    pub fn CFRunLoopSourceSignal(src: Id);
    fn CFRunLoopTimerCreate(a: Id, at: f64, every: f64, flags: usize, order: isize, f: extern "C" fn(Id, Id), ctx: Id) -> Id;
    fn CFRunLoopAddTimer(rl: Id, t: Id, mode: Id);
    fn CFRunLoopTimerSetNextFireDate(t: Id, at: f64);
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFUUIDCreateString(a: Id, u: Id) -> Id;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrustedWithOptions(o: Id) -> u8;
    pub fn AXUIElementCreateApplication(pid: i32) -> Id;
    fn AXUIElementCreateSystemWide() -> Id;
    fn AXUIElementSetMessagingTimeout(e: Id, secs: f32) -> i32;
    fn AXUIElementCopyAttributeValue(e: Id, a: Id, v: *mut Id) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(e: Id, a: Id, opt: u32, v: *mut Id) -> i32;
    fn AXUIElementSetAttributeValue(e: Id, a: Id, v: Id) -> i32;
    fn AXUIElementPerformAction(e: Id, a: Id) -> i32;
    fn _AXUIElementGetWindow(e: Id, id: *mut u32) -> i32;
    fn AXValueCreate(t: u32, v: *const c_void) -> Id;
    fn AXValueGetValue(v: Id, t: u32, out: *mut c_void) -> u8;
    fn AXValueGetTypeID() -> usize;
    fn AXObserverCreate(pid: i32, f: extern "C" fn(Id, Id, Id, Id), out: *mut Id) -> i32;
    fn AXObserverAddNotification(o: Id, e: Id, n: Id, refcon: Id) -> i32;
    fn AXObserverGetRunLoopSource(o: Id) -> Id;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGWindowListCreateDescriptionFromArray(a: Id) -> Id;
    fn CGWindowListCopyWindowInfo(opt: u32, rel: u32) -> Id;
    fn CGRectMakeWithDictionaryRepresentation(d: Id, r: *mut Rect) -> bool;
    fn CGDisplayBounds(d: u32) -> Rect;
    fn CGDisplayIsBuiltin(d: u32) -> u32;
    fn CGDisplayCreateUUIDFromDisplayID(d: u32) -> Id;
    fn CGMainDisplayID() -> u32;
    fn CGWarpMouseCursorPosition(p: Point) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(on: u8) -> i32;
    fn CGEventCreate(src: Id) -> Id;
    fn CGEventGetLocation(e: Id) -> Point;
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    fn CGColorCreateSRGB(r: f64, g: f64, b: f64, a: f64) -> Id;
    fn CGColorSpaceCreateDeviceRGB() -> Id;
    fn CGBitmapContextCreate(data: *mut u8, w: usize, h: usize, bits: usize, row: usize, space: Id, info: u32) -> Id;
    fn CGBitmapContextGetData(c: Id) -> *mut u8;
    fn CGImageGetWidth(i: Id) -> usize;
    fn CGBitmapContextCreateImage(c: Id) -> Id;
    fn GetProcessForPID(pid: i32, psn: *mut u64) -> i32;
    fn pthread_set_qos_class_self_np(class: u32, priority: i32) -> i32;
}

unsafe extern "C" {
    fn objc_getClass(n: *const c_char) -> Id;
    fn sel_registerName(n: *const c_char) -> Id;
    pub fn objc_msgSend();
    fn objc_allocateClassPair(sup: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(c: Id);
    fn class_addMethod(c: Id, sel: Id, imp: *const c_void, types: *const c_char) -> u8;
    fn objc_autoreleasePoolPush() -> Id;
    fn objc_autoreleasePoolPop(p: Id);
    static _NSConcreteGlobalBlock: c_void;
    fn dlopen(p: *const c_char, f: i32) -> Id;
    fn dlsym(h: Id, n: *const c_char) -> Id;
}

// --- Core Foundation ------------------------------------------------------------------------

/// An owned Core Foundation or Objective-C object.
pub struct Cf(Id);

// CF objects are reference counted atomically. Tilescape never mutates one from two threads.
unsafe impl Send for Cf {}
unsafe impl Sync for Cf {}

impl Cf {
    /// Take over a reference that a Create/Copy function returned.
    pub fn own(o: Id) -> Option<Cf> {
        if o.is_null() { None } else { Some(Cf(o)) }
    }
    /// Keep an object that someone else owns.
    pub fn keep(o: Id) -> Option<Cf> {
        if o.is_null() { None } else { Some(Cf(unsafe { CFRetain(o) })) }
    }
    pub fn id(&self) -> Id {
        self.0
    }
}
impl Clone for Cf {
    fn clone(&self) -> Cf {
        Cf(unsafe { CFRetain(self.0) })
    }
}
impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

const UTF8: u32 = 0x0800_0100;

pub fn cfstr(s: &str) -> Cf {
    Cf::own(unsafe { CFStringCreateWithBytes(NIL, s.as_ptr(), s.len() as isize, UTF8, 0) }).expect("a string")
}

/// A constant string, created once.
macro_rules! name {
    ($s:expr) => {{
        static S: std::sync::OnceLock<$crate::ffi::Cf> = std::sync::OnceLock::new();
        S.get_or_init(|| $crate::ffi::cfstr($s)).id()
    }};
}
pub(crate) use name;

pub fn string(o: Id) -> Option<String> {
    unsafe {
        if o.is_null() || CFGetTypeID(o) != CFStringGetTypeID() {
            return None;
        }
        let mut buf = vec![0u8; CFStringGetLength(o) as usize * 4 + 1];
        (CFStringGetCString(o, buf.as_mut_ptr().cast(), buf.len() as isize, UTF8) != 0)
            .then(|| CStr::from_bytes_until_nul(&buf).map(|c| c.to_string_lossy().into_owned()).unwrap_or_default())
    }
}
pub fn boolean(o: Id) -> Option<bool> {
    unsafe { (!o.is_null() && CFGetTypeID(o) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(o) != 0) }
}
pub fn number(o: Id) -> Option<f64> {
    let mut v = 0f64;
    unsafe { (!o.is_null() && CFGetTypeID(o) == CFNumberGetTypeID() && CFNumberGetValue(o, 13, (&raw mut v).cast()) != 0).then_some(v) }
}
/// The items of an array, borrowed from it.
pub fn items(a: &Cf) -> Vec<Id> {
    unsafe {
        if CFGetTypeID(a.0) != CFArrayGetTypeID() {
            return vec![];
        }
        (0..CFArrayGetCount(a.0)).map(|i| CFArrayGetValueAtIndex(a.0, i)).collect()
    }
}
fn field(d: Id, key: Id) -> Id {
    unsafe { CFDictionaryGetValue(d, key) }
}
fn array(v: &[Id]) -> Cf {
    Cf::own(unsafe { CFArrayCreate(NIL, v.as_ptr(), v.len() as isize, &raw const kCFTypeArrayCallBacks) }).expect("an array")
}
fn id_numbers(ids: &[u32]) -> Cf {
    let n: Vec<Cf> = ids.iter().filter_map(|i| Cf::own(unsafe { CFNumberCreate(NIL, 3, (&raw const *i).cast()) })).collect();
    array(&n.iter().map(Cf::id).collect::<Vec<_>>())
}

// --- Run loops ------------------------------------------------------------------------------

#[repr(C)]
struct SourceContext {
    version: isize,
    info: Id,
    unused: [Id; 7],
    perform: extern "C" fn(Id),
}

pub fn loop_source(perform: extern "C" fn(Id)) -> Cf {
    let mut c = SourceContext { version: 0, info: NIL, unused: [NIL; 7], perform };
    Cf::own(unsafe { CFRunLoopSourceCreate(NIL, 0, &mut c) }).expect("a run loop source")
}

/// A timer on the main run loop that fires when told to.
pub struct Timer(Cf);

impl Timer {
    pub fn new(f: extern "C" fn(Id, Id)) -> Timer {
        unsafe {
            let t = Cf::own(CFRunLoopTimerCreate(NIL, 1e12, 1e9, 0, 0, f, NIL)).expect("a timer");
            CFRunLoopAddTimer(CFRunLoopGetMain(), t.0, kCFRunLoopCommonModes);
            Timer(t)
        }
    }
    pub fn fire_in(&self, secs: Option<f64>) {
        unsafe { CFRunLoopTimerSetNextFireDate(self.0.0, secs.map_or(1e12, |s| CFAbsoluteTimeGetCurrent() + s.max(0.0))) }
    }
}

// --- Processes ------------------------------------------------------------------------------

#[repr(C)]
struct KEvent {
    ident: usize,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: isize,
    udata: Id,
}

unsafe extern "C" {
    fn kqueue() -> i32;
    fn kevent(kq: i32, changes: *const KEvent, n: i32, events: *mut KEvent, room: i32, timeout: *const c_void) -> i32;
}

/// Tells when programs end. The kernel always knows; `NSWorkspace` says nothing about a program that
/// is not an ordinary app at that moment, and FaceTime is one that slips through.
pub struct Exits(i32);

impl Exits {
    /// `gone` gets the process number, on a thread of its own.
    pub fn new(gone: impl Fn(i32) + Send + 'static) -> Exits {
        let kq = unsafe { kqueue() };
        let wait = move || {
            let mut e = KEvent { ident: 0, filter: 0, flags: 0, fflags: 0, data: 0, udata: NIL };
            loop {
                match unsafe { kevent(kq, std::ptr::null(), 0, &mut e, 1, std::ptr::null()) } {
                    1 => gone(e.ident as i32),
                    -1 if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => {}
                    _ => return,
                }
            }
        };
        std::thread::Builder::new().name("exits".into()).stack_size(64 << 10).spawn(wait).expect("a thread");
        Exits(kq)
    }
    /// False if the program has already ended.
    pub fn watch(&self, pid: i32) -> bool {
        const NO_SUCH_PROCESS: i32 = 3;
        // Its exit (EVFILT_PROC, NOTE_EXIT), once (EV_ADD | EV_ONESHOT).
        let e = KEvent { ident: pid as usize, filter: -5, flags: 0x11, fflags: 1 << 31, data: 0, udata: NIL };
        let r = unsafe { kevent(self.0, &e, 1, null_mut(), 0, std::ptr::null()) };
        r != -1 || std::io::Error::last_os_error().raw_os_error() != Some(NO_SUCH_PROCESS)
    }
}

// --- Objective-C ----------------------------------------------------------------------------

pub fn class(n: &CStr) -> Id {
    unsafe { objc_getClass(n.as_ptr()) }
}
pub fn sel(n: &CStr) -> Id {
    unsafe { sel_registerName(n.as_ptr()) }
}

/// `msg!(Return; object, c"selector:", Type = argument)`.
macro_rules! msg {
    ($r:ty; $o:expr, $s:expr $(, $t:ty = $a:expr)*) => {{
        type F = unsafe extern "C" fn($crate::ffi::Id, $crate::ffi::Id $(, $t)*) -> $r;
        #[allow(unused_unsafe, clippy::macro_metavars_in_unsafe)]
        let r: $r = unsafe {
            let f = std::mem::transmute::<*const (), F>($crate::ffi::objc_msgSend as *const ());
            f($o, $crate::ffi::sel($s) $(, $a)*)
        };
        r
    }};
}
pub(crate) use msg;

pub fn pooled<T>(f: impl FnOnce() -> T) -> T {
    unsafe {
        let p = objc_autoreleasePoolPush();
        let r = f();
        objc_autoreleasePoolPop(p);
        r
    }
}

#[repr(C)]
struct Block {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: *const c_void,
    desc: *const [usize; 2],
}

/// A block around a plain function whose first argument is the block itself. Never freed: Tilescape
/// makes a handful of these at startup.
pub fn block(f: extern "C" fn(Id, Id)) -> Id {
    static DESC: [usize; 2] = [0, size_of::<Block>()];
    let b = Block { isa: &raw const _NSConcreteGlobalBlock, flags: 1 << 28, reserved: 0, invoke: f as *const c_void, desc: &raw const DESC };
    Box::into_raw(Box::new(b)).cast()
}

/// A window class that can take the keyboard and quietly ignores what is typed.
pub fn quiet_window_class() -> Id {
    extern "C" fn yes(_: Id, _: Id) -> u8 {
        1
    }
    extern "C" fn ignore(_: Id, _: Id, _: Id) {}
    static CLASS: OnceLock<usize> = OnceLock::new();
    *CLASS.get_or_init(|| unsafe {
        let c = objc_allocateClassPair(class(c"NSWindow"), c"TilescapeQuietWindow".as_ptr(), 0);
        class_addMethod(c, sel(c"canBecomeKeyWindow"), yes as *const c_void, c"B@:".as_ptr());
        class_addMethod(c, sel(c"keyDown:"), ignore as *const c_void, c"v@:@".as_ptr());
        objc_registerClassPair(c);
        c as usize
    }) as Id
}

pub fn color(c: [f64; 4]) -> Cf {
    Cf::own(unsafe { CGColorCreateSRGB(c[0], c[1], c[2], c[3]) }).expect("a color")
}

/// A black picture, `w` pixels wide, with the given opacities.
pub fn shade(alpha: &[u8], w: usize) -> Option<Cf> {
    unsafe {
        let space = Cf::own(CGColorSpaceCreateDeviceRGB())?;
        // 4 bytes a pixel in rows without padding, opacity last.
        let c = Cf::own(CGBitmapContextCreate(null_mut(), w, alpha.len() / w, 8, w * 4, space.0, 1))?;
        let px = std::slice::from_raw_parts_mut(CGBitmapContextGetData(c.0), alpha.len() * 4);
        px.as_chunks_mut::<4>().0.iter_mut().zip(alpha).for_each(|(p, a)| *p = [0, 0, 0, *a]);
        Cf::own(CGBitmapContextCreateImage(c.0))
    }
}

/// In pixels.
pub fn image_width(i: &Cf) -> f64 {
    unsafe { CGImageGetWidth(i.0) as f64 }
}

// --- Accessibility --------------------------------------------------------------------------

pub const AX_CANNOT_COMPLETE: i32 = -25204;

/// Whether Tilescape may control windows; `ask` shows the system prompt.
pub fn trusted(ask: bool) -> bool {
    unsafe {
        let (k, v) = ([name!("AXTrustedCheckOptionPrompt")], [if ask { kCFBooleanTrue } else { kCFBooleanFalse }]);
        let d = Cf::own(CFDictionaryCreate(NIL, k.as_ptr(), v.as_ptr(), 1, &raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks));
        AXIsProcessTrustedWithOptions(d.as_ref().map_or(NIL, Cf::id)) != 0
    }
}

/// How long a call to an unresponsive app may block its worker.
pub fn ax_timeout(secs: f32) {
    if let Some(e) = Cf::own(unsafe { AXUIElementCreateSystemWide() }) {
        unsafe { AXUIElementSetMessagingTimeout(e.0, secs) };
    }
}

pub struct Element(pub Cf);

impl Element {
    pub fn app(pid: i32) -> Element {
        Element(Cf::own(unsafe { AXUIElementCreateApplication(pid) }).expect("an element"))
    }
    pub fn get(&self, attr: Id) -> Result<Cf, i32> {
        let mut v = NIL;
        let e = unsafe { AXUIElementCopyAttributeValue(self.0.0, attr, &mut v) };
        if e == 0 { Cf::own(v).ok_or(-25212) } else { Err(e) }
    }
    /// Several attributes in one round trip. Missing ones come back as error values, which no
    /// reader here accepts.
    pub fn get_all(&self, attrs: &[Id]) -> Result<Vec<Cf>, i32> {
        let mut v = NIL;
        let e = unsafe { AXUIElementCopyMultipleAttributeValues(self.0.0, array(attrs).0, 0, &mut v) };
        let a = if e == 0 { Cf::own(v).ok_or(-25212)? } else { return Err(e) };
        Ok(items(&a).into_iter().filter_map(Cf::keep).collect())
    }
    pub fn set(&self, attr: Id, v: &Cf) -> i32 {
        unsafe { AXUIElementSetAttributeValue(self.0.0, attr, v.0) }
    }
    pub fn set_bool(&self, attr: Id, on: bool) -> i32 {
        unsafe { AXUIElementSetAttributeValue(self.0.0, attr, if on { kCFBooleanTrue } else { kCFBooleanFalse }) }
    }
    pub fn act(&self, action: Id) -> i32 {
        unsafe { AXUIElementPerformAction(self.0.0, action) }
    }
    pub fn window_id(&self) -> Option<u32> {
        window_of(self.0.0)
    }
}

pub fn window_of(e: Id) -> Option<u32> {
    let mut id = 0;
    (unsafe { _AXUIElementGetWindow(e, &mut id) } == 0 && id != 0).then_some(id)
}

pub fn ax_point(p: Point) -> Cf {
    Cf::own(unsafe { AXValueCreate(1, (&raw const p).cast()) }).expect("a value")
}
pub fn ax_size(s: Size) -> Cf {
    Cf::own(unsafe { AXValueCreate(2, (&raw const s).cast()) }).expect("a value")
}
fn ax_value<T: Default>(o: Id, kind: u32) -> Option<T> {
    let mut v = T::default();
    unsafe { (!o.is_null() && CFGetTypeID(o) == AXValueGetTypeID() && AXValueGetValue(o, kind, (&raw mut v).cast()) != 0).then_some(v) }
}
pub fn ax_rect(pos: Id, size: Id) -> Option<Rect> {
    let (p, s): (Point, Size) = (ax_value(pos, 1)?, ax_value(size, 2)?);
    Some(Rect::new(p.x, p.y, s.w, s.h))
}

pub struct Observer(Cf);

impl Observer {
    pub fn new(pid: i32, f: extern "C" fn(Id, Id, Id, Id)) -> Option<Observer> {
        let mut o = NIL;
        let e = unsafe { AXObserverCreate(pid, f, &mut o) };
        Cf::own(o).filter(|_| e == 0).map(Observer)
    }
    pub fn add(&self, e: &Element, notification: Id, refcon: Id) -> i32 {
        unsafe { AXObserverAddNotification(self.0.0, e.0.0, notification, refcon) }
    }
    pub fn source(&self) -> Id {
        unsafe { AXObserverGetRunLoopSource(self.0.0) }
    }
}

// --- The window server ----------------------------------------------------------------------

#[allow(clippy::type_complexity)]
struct Sky {
    cid: i32,
    capture: Option<unsafe extern "C" fn(i32, *const u32, i32, u32) -> Id>,
    bounds: Option<unsafe extern "C" fn(i32, u32, *mut Rect) -> i32>,
    spaces: Option<unsafe extern "C" fn(i32, i32, Id) -> Id>,
    front: Option<unsafe extern "C" fn(*const u64, u32, u32) -> i32>,
    post: Option<unsafe extern "C" fn(*const u64, *const u8) -> i32>,
    query: Option<unsafe extern "C" fn(i32, Id, usize) -> Id>,
    result: Option<unsafe extern "C" fn(Id) -> Id>,
    advance: Option<unsafe extern "C" fn(Id) -> bool>,
    radii: Option<unsafe extern "C" fn(Id, isize) -> Id>,
}

fn sky() -> &'static Sky {
    static S: OnceLock<Sky> = OnceLock::new();
    S.get_or_init(|| unsafe {
        let h = dlopen(c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight".as_ptr(), 1);
        /// The function called `n`, as whatever type the caller's field has.
        unsafe fn find<F: Copy>(h: Id, n: &CStr) -> Option<F> {
            assert_eq!(size_of::<F>(), size_of::<Id>());
            let p = unsafe { dlsym(h, n.as_ptr()) };
            if p.is_null() {
                eprintln!("tilescape: this macOS has no {}", n.to_string_lossy());
                return None;
            }
            Some(unsafe { std::mem::transmute_copy::<Id, F>(&p) })
        }
        let cid: Option<unsafe extern "C" fn() -> i32> = find(h, c"SLSMainConnectionID");
        Sky {
            cid: cid.map_or(0, |f| f()),
            capture: find(h, c"SLSHWCaptureWindowList"),
            bounds: find(h, c"SLSGetWindowBounds"),
            spaces: find(h, c"SLSCopySpacesForWindows"),
            front: find(h, c"_SLPSSetFrontProcessWithOptions"),
            post: find(h, c"SLPSPostEventRecordTo"),
            query: find(h, c"SLSWindowQueryWindows"),
            result: find(h, c"SLSWindowQueryResultCopyWindows"),
            advance: find(h, c"SLSWindowIteratorAdvance"),
            radii: find(h, c"SLSWindowIteratorGetCornerRadii"),
        }
    })
}

/// Give a window the keyboard, through the window server: no waiting for the app.
pub fn give_keyboard(pid: i32, wid: u32) -> bool {
    let (s, mut psn) = (sky(), 0u64);
    let (Some(front), Some(post)) = (s.front, s.post) else { return false };
    unsafe {
        if GetProcessForPID(pid, &mut psn) != 0 || front(&psn, wid, 0x200) != 0 {
            return false;
        }
        // The pair of events that a click on the window would have caused.
        let mut e = [0u8; 0x100];
        e[0x04] = 0xf8;
        e[0x08] = 0x01;
        e[0x3a] = 0x10;
        e[0x20..0x30].fill(0xff);
        e[0x3c..0x40].copy_from_slice(&wid.to_le_bytes());
        post(&psn, e.as_ptr());
        e[0x08] = 0x02;
        post(&psn, e.as_ptr());
    }
    true
}

/// One picture of all `ids` together, as they sit on screen. macOS may never answer, for example
/// once an update has replaced the app on disk. So another thread asks, and nobody waits for long.
pub fn capture(ids: &[u32]) -> Option<Cf> {
    type Job = (Vec<u32>, mpsc::Sender<Option<Cf>>);
    static ASK: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    if !captures() {
        return None;
    }
    let ask = ASK.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let run = move || {
            unsafe { pthread_set_qos_class_self_np(0x21, 0) }; // The main thread waits for this one.
            rx.iter().for_each(|(ids, reply)| drop(reply.send(pooled(|| capture_now(&ids)))));
        };
        std::thread::Builder::new().name("pictures".into()).stack_size(512 << 10).spawn(run).expect("a thread");
        Mutex::new(tx)
    });
    let (tx, rx) = mpsc::channel();
    ask.lock().expect("not poisoned").send((ids.to_vec(), tx)).ok()?;
    rx.recv_timeout(Duration::from_millis(400)).unwrap_or_else(|_| {
        SILENT.store(true, Ordering::Relaxed);
        eprintln!("tilescape: macOS stopped sending pictures of windows, so animations are plain until Tilescape is restarted");
        None
    })
}
static SILENT: AtomicBool = AtomicBool::new(false);
/// Whether macOS has answered every request for a picture so far.
pub fn captures() -> bool {
    !SILENT.load(Ordering::Relaxed)
}
fn capture_now(ids: &[u32]) -> Option<Cf> {
    let s = sky();
    // 1<<11: without shadows; 1<<8: at full resolution.
    let a = Cf::own(unsafe { (s.capture?)(s.cid, ids.as_ptr(), ids.len() as i32, 1 << 11 | 1 << 8) })?;
    items(&a).first().and_then(|i| Cf::keep(*i))
}

pub fn window_bounds(wid: u32) -> Option<Rect> {
    let (s, mut r) = (sky(), Rect::default());
    (unsafe { (s.bounds?)(s.cid, wid, &mut r) } == 0).then_some(r)
}

/// The corner radius macOS gives a window, in points.
pub fn corner_radius(wid: u32) -> Option<f64> {
    let s = sky();
    unsafe {
        let q = Cf::own((s.query?)(s.cid, id_numbers(&[wid]).0, 1))?;
        let it = Cf::own((s.result?)(q.0))?;
        if !(s.advance?)(it.0) {
            return None;
        }
        let r = Cf::own((s.radii?)(it.0, 0))?;
        items(&r).first().and_then(|n| number(*n))
    }
}

/// Whether a window belongs to any Space. Windows that were ordered out (closed but kept by the
/// app, or a native tab that is not in front) belong to none.
pub fn has_space(wid: u32) -> bool {
    let s = sky();
    let Some(f) = s.spaces else { return true };
    Cf::own(unsafe { f(s.cid, 7, id_numbers(&[wid]).0) }).is_some_and(|a| !items(&a).is_empty())
}

#[derive(Clone, Debug)]
pub struct ServerWindow {
    pub id: u32,
    pub layer: i32,
    pub frame: Rect,
    pub on_screen: bool,
}

fn describe(a: Option<Cf>) -> Vec<ServerWindow> {
    let one = |d: Id| {
        let mut frame = Rect::default();
        unsafe { CGRectMakeWithDictionaryRepresentation(field(d, name!("kCGWindowBounds")), &mut frame) };
        Some(ServerWindow {
            id: number(field(d, name!("kCGWindowNumber")))? as u32,
            layer: number(field(d, name!("kCGWindowLayer"))).unwrap_or(0.0) as i32,
            frame,
            on_screen: boolean(field(d, name!("kCGWindowIsOnscreen"))).unwrap_or(false),
        })
    };
    a.map_or(vec![], |a| items(&a).into_iter().filter_map(one).collect())
}

pub fn server_window(wid: u32) -> Option<ServerWindow> {
    // This one function takes bare window numbers as the array's items.
    let v = [wid as usize as Id];
    let a = Cf::own(unsafe { CFArrayCreate(NIL, v.as_ptr(), 1, std::ptr::null()) })?;
    describe(Cf::own(unsafe { CGWindowListCreateDescriptionFromArray(a.0) })).pop()
}

/// Every window on screen, desktop included, front to back.
pub fn on_screen_windows() -> Vec<ServerWindow> {
    describe(Cf::own(unsafe { CGWindowListCopyWindowInfo(1, 0) }))
}

/// Whether Tilescape may take pictures of windows; `ask` shows the system prompt (once, ever).
pub fn may_capture(ask: bool) -> bool {
    captures() && unsafe { CGPreflightScreenCaptureAccess() || (ask && CGRequestScreenCaptureAccess()) }
}

// --- Displays and the pointer ---------------------------------------------------------------

pub fn display_frame(id: u32) -> Rect {
    unsafe { CGDisplayBounds(id) }
}
pub fn is_builtin(id: u32) -> bool {
    unsafe { CGDisplayIsBuiltin(id) != 0 }
}
pub fn main_display() -> u32 {
    unsafe { CGMainDisplayID() }
}
pub fn display_key(id: u32) -> String {
    let u = Cf::own(unsafe { CGDisplayCreateUUIDFromDisplayID(id) });
    let s = u.and_then(|u| Cf::own(unsafe { CFUUIDCreateString(NIL, u.0) }));
    s.and_then(|s| string(s.0)).unwrap_or_else(|| id.to_string())
}
pub fn pointer() -> Point {
    Cf::own(unsafe { CGEventCreate(NIL) }).map_or(Point::default(), |e| unsafe { CGEventGetLocation(e.0) })
}
pub fn warp_pointer(p: Point) {
    unsafe {
        CGWarpMouseCursorPosition(p);
        // Without this the pointer ignores the mouse for a quarter second after a warp.
        CGAssociateMouseAndMouseCursorPosition(1);
    }
}
pub fn mouse_down() -> bool {
    unsafe { CGEventSourceButtonState(0, 0) }
}

pub fn nsstring(o: Id) -> String {
    string(o).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A macOS update can take any of these away. Tilescape then still runs, with less.
    #[test]
    fn private_functions_exist() {
        let s = sky();
        assert!(s.cid != 0, "no connection to the window server");
        assert!(s.capture.is_some() && s.bounds.is_some() && s.spaces.is_some(), "pictures");
        assert!(s.front.is_some() && s.post.is_some(), "focus");
        assert!(s.query.is_some() && s.result.is_some() && s.advance.is_some() && s.radii.is_some(), "corners");
    }

    #[test]
    fn sees_displays_and_windows() {
        assert!(display_frame(main_display()).w > 100.0);
        let all = on_screen_windows();
        assert!(all.len() > 3);
        let w = all.iter().find(|w| w.layer == 0 && w.frame.w > 50.0).expect("some ordinary window");
        assert!(window_bounds(w.id).is_some_and(|b| b.near(&w.frame, 1.0)));
        assert!(server_window(u32::MAX - 1).is_none());
    }

    #[test]
    fn hears_of_every_exit() {
        let (tx, rx) = mpsc::channel();
        let exits = Exits::new(move |pid| tx.send(pid).unwrap());
        let mut all: Vec<_> = (0..3).map(|_| std::process::Command::new("/bin/sleep").arg("60").spawn().unwrap()).collect();
        assert!(all.iter().all(|c| exits.watch(c.id() as i32)));
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err(), "all are running");
        for c in all.iter_mut().rev() {
            c.kill().unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(c.id() as i32));
            c.wait().unwrap();
            assert!(!exits.watch(c.id() as i32), "too late to watch it");
        }
    }

    #[test]
    fn nothing_from_macos_is_none() {
        assert!(Cf::own(NIL).is_none());
        // A display that has just been unplugged has no UUID.
        assert_eq!(display_key(0xdead), "57005");
    }
}
