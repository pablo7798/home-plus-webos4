//! The TV's libluna-service2 and glib, loaded at run time (as the launcher's `native/src/luna.c` does), so the
//! binary links against nothing of LG's. Every LS call runs on one thread, the glib loop's: other threads hand
//! theirs over with `g_main_context_invoke`, which glib makes safe across threads.

use super::{Bus, Handler, Request};
use libloading::Library;
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

#[repr(C)]
struct LSError {
    error_code: c_int,
    message: *mut c_char,
    file: *const c_char,
    line: c_int,
    func: *const c_char,
    padding: *mut c_void,
    magic: std::ffi::c_ulong,
}

impl LSError {
    fn new() -> Self {
        LSError { error_code: 0, message: ptr::null_mut(), file: ptr::null(), line: 0, func: ptr::null(), padding: ptr::null_mut(), magic: 0 }
    }
}

type LSHandle = c_void;
type LSMessage = c_void;
type GMainContext = c_void;
type GMainLoop = c_void;
type LSMessageToken = std::ffi::c_ulong;
type LSFilterFunc = extern "C" fn(*mut LSHandle, *mut LSMessage, *mut c_void) -> bool;
type LSMethodFunction = extern "C" fn(*mut LSHandle, *mut LSMessage, *mut c_void) -> bool;
type GSourceFunc = extern "C" fn(*mut c_void) -> c_int;

#[repr(C)]
struct LSMethod {
    name: *const c_char,
    function: Option<LSMethodFunction>,
    flags: c_int,
}

struct Api {
    _ls: Library,
    _gl: Library,
    error_init: unsafe extern "C" fn(*mut LSError) -> bool,
    error_free: unsafe extern "C" fn(*mut LSError),
    register: unsafe extern "C" fn(*const c_char, *mut *mut LSHandle, *mut LSError) -> bool,
    category_append: unsafe extern "C" fn(*mut LSHandle, *const c_char, *const LSMethod, *const c_void, *mut LSError) -> bool,
    attach: unsafe extern "C" fn(*mut LSHandle, *mut GMainContext, *mut LSError) -> bool,
    call: unsafe extern "C" fn(*mut LSHandle, *const c_char, *const c_char, LSFilterFunc, *mut c_void, *mut LSMessageToken, *mut LSError) -> bool,
    call_one: unsafe extern "C" fn(*mut LSHandle, *const c_char, *const c_char, LSFilterFunc, *mut c_void, *mut LSMessageToken, *mut LSError) -> bool,
    call_cancel: unsafe extern "C" fn(*mut LSHandle, LSMessageToken, *mut LSError) -> bool,
    payload: unsafe extern "C" fn(*mut LSMessage) -> *const c_char,
    sender: unsafe extern "C" fn(*mut LSMessage) -> *const c_char,
    method: unsafe extern "C" fn(*mut LSMessage) -> *const c_char,
    reply: unsafe extern "C" fn(*mut LSHandle, *mut LSMessage, *const c_char, *mut LSError) -> bool,
    msg_ref: unsafe extern "C" fn(*mut LSMessage),
    msg_unref: unsafe extern "C" fn(*mut LSMessage),
    context_new: unsafe extern "C" fn() -> *mut GMainContext,
    loop_new: unsafe extern "C" fn(*mut GMainContext, c_int) -> *mut GMainLoop,
    loop_run: unsafe extern "C" fn(*mut GMainLoop),
    invoke: unsafe extern "C" fn(*mut GMainContext, GSourceFunc, *mut c_void),
}

static API: OnceLock<Api> = OnceLock::new();
/// The handle and the loop's context, once registered. Raw pointers, only ever used on the loop's thread
/// (the context with `invoke` from anywhere).
struct Raw(*mut c_void);
unsafe impl Send for Raw {}
unsafe impl Sync for Raw {}
static HANDLE: OnceLock<Raw> = OnceLock::new();
static CONTEXT: OnceLock<Raw> = OnceLock::new();
static HANDLERS: OnceLock<Mutex<HashMap<String, Handler>>> = OnceLock::new();

fn handlers() -> &'static Mutex<HashMap<String, Handler>> {
    HANDLERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn api() -> &'static Api {
    API.get().expect("libluna-service2 not loaded")
}

unsafe fn load() -> Result<Api, String> {
    let ls = Library::new("libluna-service2.so.3").map_err(|e| format!("libluna-service2: {e}"))?;
    let gl = Library::new("libglib-2.0.so.0").map_err(|e| format!("glib: {e}"))?;
    macro_rules! sym {
        ($lib:expr, $name:expr) => {
            *$lib.get(concat!($name, "\0").as_bytes()).map_err(|e| format!("{}: {e}", $name))?
        };
    }
    Ok(Api {
        error_init: sym!(ls, "LSErrorInit"),
        error_free: sym!(ls, "LSErrorFree"),
        register: sym!(ls, "LSRegister"),
        category_append: sym!(ls, "LSRegisterCategoryAppend"),
        attach: sym!(ls, "LSGmainContextAttach"),
        call: sym!(ls, "LSCall"),
        call_one: sym!(ls, "LSCallOneReply"),
        call_cancel: sym!(ls, "LSCallCancel"),
        payload: sym!(ls, "LSMessageGetPayload"),
        sender: sym!(ls, "LSMessageGetSender"),
        method: sym!(ls, "LSMessageGetMethod"),
        reply: sym!(ls, "LSMessageReply"),
        msg_ref: sym!(ls, "LSMessageRef"),
        msg_unref: sym!(ls, "LSMessageUnref"),
        context_new: sym!(gl, "g_main_context_new"),
        loop_new: sym!(gl, "g_main_loop_new"),
        loop_run: sym!(gl, "g_main_loop_run"),
        invoke: sym!(gl, "g_main_context_invoke"),
        _ls: ls,
        _gl: gl,
    })
}

fn err_text(e: &mut LSError) -> String {
    let a = api();
    let s = if e.message.is_null() { "?".to_string() } else { unsafe { CStr::from_ptr(e.message) }.to_string_lossy().into_owned() };
    unsafe { (a.error_free)(e) };
    s
}

fn cstr(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

type Job = Box<dyn FnOnce() + Send>;

extern "C" fn run_job(data: *mut c_void) -> c_int {
    let job: Box<Job> = unsafe { Box::from_raw(data as *mut Job) };
    job();
    0 // G_SOURCE_REMOVE
}

/// Runs `f` on the loop's thread.
fn on_loop(f: impl FnOnce() + Send + 'static) {
    let ctx = CONTEXT.get().expect("luna loop not running").0;
    let job: Box<Job> = Box::new(Box::new(f));
    unsafe { (api().invoke)(ctx, run_job, Box::into_raw(job) as *mut c_void) };
}

fn payload_of(msg: *mut LSMessage) -> Value {
    let s = cstr(unsafe { (api().payload)(msg) });
    serde_json::from_str(&s).unwrap_or(Value::Null)
}

// ---------------------------------------------------------------- calls

enum Callback {
    Once(Option<Box<dyn FnOnce(Value) + Send>>),
    Many(Box<dyn FnMut(Value) + Send>),
}

extern "C" fn on_reply(_sh: *mut LSHandle, msg: *mut LSMessage, ctx: *mut c_void) -> bool {
    let p = payload_of(msg);
    let cb = unsafe { &mut *(ctx as *mut Callback) };
    match cb {
        Callback::Once(f) => {
            if let Some(f) = f.take() {
                f(p);
            }
            // one reply: its state goes with it
            drop(unsafe { Box::from_raw(ctx as *mut Callback) });
        }
        Callback::Many(f) => f(p),
    }
    true
}

struct Ptr(*mut c_void);
unsafe impl Send for Ptr {}

static NEXT: AtomicU64 = AtomicU64::new(1);
/// subscription id -> (token, its callback's state), so cancel can stop it and free the state
static SUBS: OnceLock<Mutex<HashMap<u64, (LSMessageToken, usize)>>> = OnceLock::new();
fn subs() -> &'static Mutex<HashMap<u64, (LSMessageToken, usize)>> {
    SUBS.get_or_init(|| Mutex::new(HashMap::new()))
}

// ---------------------------------------------------------------- methods

extern "C" fn on_method(sh: *mut LSHandle, msg: *mut LSMessage, _ctx: *mut c_void) -> bool {
    let a = api();
    let method = cstr(unsafe { (a.method)(msg) });
    let handler = handlers().lock().unwrap().get(&method).cloned();
    let Some(handler) = handler else { return false };
    unsafe { (a.msg_ref)(msg) };
    let (sh, m) = (Ptr(sh), Ptr(msg));
    let req = Request {
        method,
        sender: cstr(unsafe { (a.sender)(msg) }),
        payload: payload_of(msg),
        responder: Box::new(move |v: Value| {
            let text = CString::new(v.to_string()).unwrap_or_default();
            on_loop(move || {
                let (sh, m) = (sh, m);
                let a = api();
                let mut e = LSError::new();
                unsafe {
                    (a.error_init)(&mut e);
                    if !(a.reply)(sh.0, m.0, text.as_ptr(), &mut e) {
                        crate::log::log(&["luna: reply failed:", &err_text(&mut e)]);
                    }
                    (a.msg_unref)(m.0);
                }
            });
        }),
    };
    // handlers may take long (a sign-in, a launch): never on the loop's thread
    std::thread::spawn(move || handler(req));
    true
}

pub struct Ls2;

impl Ls2 {
    /// Loads the libraries, registers as `name` and runs the loop on its own thread.
    pub fn start(name: &str) -> Result<Ls2, String> {
        let a = unsafe { load()? };
        let _ = API.set(a);
        let name = CString::new(name).map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("luna".into())
            .spawn(move || {
                let a = api();
                unsafe {
                    let ctx = (a.context_new)();
                    let mut sh: *mut LSHandle = ptr::null_mut();
                    let mut e = LSError::new();
                    (a.error_init)(&mut e);
                    if !(a.register)(name.as_ptr(), &mut sh, &mut e) {
                        let _ = tx.send(Err(format!("register: {}", err_text(&mut e))));
                        return;
                    }
                    if !(a.attach)(sh, ctx, &mut e) {
                        let _ = tx.send(Err(format!("attach: {}", err_text(&mut e))));
                        return;
                    }
                    let _ = HANDLE.set(Raw(sh));
                    let _ = CONTEXT.set(Raw(ctx));
                    let lp = (a.loop_new)(ctx, 0);
                    let _ = tx.send(Ok(()));
                    (a.loop_run)(lp);
                }
            })
            .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())??;
        Ok(Ls2)
    }
}

fn handle() -> *mut LSHandle {
    HANDLE.get().map(|r| r.0).unwrap_or(ptr::null_mut())
}

impl Bus for Ls2 {
    fn call(&self, uri: &str, params: &Value, cb: Box<dyn FnOnce(Value) + Send>) {
        let uri = CString::new(uri).unwrap_or_default();
        let body = CString::new(params.to_string()).unwrap_or_default();
        on_loop(move || {
            let a = api();
            let state = Box::into_raw(Box::new(Callback::Once(Some(cb))));
            let mut e = LSError::new();
            unsafe {
                (a.error_init)(&mut e);
                if !(a.call_one)(handle(), uri.as_ptr(), body.as_ptr(), on_reply, state as *mut c_void, ptr::null_mut(), &mut e) {
                    let text = err_text(&mut e);
                    let mut st = Box::from_raw(state);
                    if let Callback::Once(Some(f)) = std::mem::replace(&mut *st, Callback::Once(None)) {
                        f(serde_json::json!({ "returnValue": false, "errorText": text }));
                    }
                }
            }
        });
    }

    fn subscribe(&self, uri: &str, params: &Value, cb: Box<dyn FnMut(Value) + Send>) -> u64 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let uri = CString::new(uri).unwrap_or_default();
        let body = CString::new(params.to_string()).unwrap_or_default();
        on_loop(move || {
            let a = api();
            let state = Box::into_raw(Box::new(Callback::Many(cb)));
            let mut token: LSMessageToken = 0;
            let mut e = LSError::new();
            unsafe {
                (a.error_init)(&mut e);
                if (a.call)(handle(), uri.as_ptr(), body.as_ptr(), on_reply, state as *mut c_void, &mut token, &mut e) {
                    subs().lock().unwrap().insert(id, (token, state as usize));
                } else {
                    let text = err_text(&mut e);
                    let mut st = Box::from_raw(state);
                    if let Callback::Many(f) = &mut *st {
                        f(serde_json::json!({ "returnValue": false, "errorText": text }));
                    }
                }
            }
        });
        id
    }

    fn cancel(&self, id: u64) {
        on_loop(move || {
            let Some((token, state)) = subs().lock().unwrap().remove(&id) else { return };
            let a = api();
            let mut e = LSError::new();
            unsafe {
                (a.error_init)(&mut e);
                if !(a.call_cancel)(handle(), token, &mut e) {
                    (a.error_free)(&mut e);
                }
                drop(Box::from_raw(state as *mut Callback));
            }
        });
    }

    fn register(&self, method: &str, handler: Handler) {
        handlers().lock().unwrap().insert(method.to_string(), handler);
        let name = CString::new(method).unwrap_or_default();
        on_loop(move || {
            let a = api();
            // the table must outlive the handle: it's leaked, once per method
            let methods: &'static [LSMethod; 2] = Box::leak(Box::new([
                LSMethod { name: name.into_raw(), function: Some(on_method), flags: 0 },
                LSMethod { name: ptr::null(), function: None, flags: 0 },
            ]));
            let mut e = LSError::new();
            unsafe {
                (a.error_init)(&mut e);
                if !(a.category_append)(handle(), c"/".as_ptr(), methods.as_ptr(), ptr::null(), &mut e) {
                    crate::log::log(&["luna: register method failed:", &err_text(&mut e)]);
                }
            }
        });
    }
}

#[allow(dead_code)]
pub fn running() -> bool {
    HANDLE.get().is_some() && Arc::strong_count(&Arc::new(())) > 0
}
