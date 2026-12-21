use std::ffi::{CStr, CString};
use std::fmt::{Debug, Formatter};
use std::os::raw::{c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use librime_sys::{
    RimeApi, RimeCommit, RimeContext, RimeKeyCode, RimeModifier, RimeSessionId, RimeStatus,
    rime_get_api, rime_struct,
};
#[cfg(feature = "serde")]
use serde::Serialize;

use crate::errors::{Error, Result};

pub mod errors;

static ENGINE: Mutex<()> = Mutex::new(());

macro_rules! rime_api_call {
    ($f:ident $(, $arg:expr)* $(,)?) => {
        (*rime_get_api()).$f.expect(concat!("missing librime API: ", stringify!($f)))($($arg),*)
    };
}

macro_rules! new_c_string {
    ($x:expr) => {
        std::ffi::CString::new($x).expect("CString creation failed")
    };
}

macro_rules! mutex_lock {
    ($e:expr) => {
        $e.lock().unwrap_or_else(|error| error.into_inner())
    };
}

pub struct Traits {
    inner: librime_sys::RimeTraits,
    resources: Vec<(&'static str /* tag */, *mut c_char /* value */)>,
    modules: Vec<CString>,
    module_ptrs: Vec<*const c_char>,
}

impl Debug for Traits {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        for (i, x) in self.resources.iter().enumerate() {
            let value = unsafe { CStr::from_ptr(x.1).to_string_lossy() };
            write!(f, "{}: {}", x.0, value)?;
            if i != self.resources.len() - 1 {
                writeln!(f)?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum KeyStatus {
    Accept,
    Pass,
}

macro_rules! setter_fn_impl {
    ($field_name:ident, $fn_name:ident) => {
        impl Traits {
            // TODO: support `Path`
            pub fn $fn_name(&mut self, path: &str) -> &mut Self {
                let c_string = CString::new(path).expect("CString creation failed");
                let ptr = c_string.into_raw();
                self.inner.$field_name = ptr;
                self.resources.push((stringify!($field_name), ptr));
                self
            }
        }
    };
}

setter_fn_impl!(shared_data_dir, set_shared_data_dir);
setter_fn_impl!(user_data_dir, set_user_data_dir);
setter_fn_impl!(distribution_name, set_distribution_name);
setter_fn_impl!(distribution_code_name, set_distribution_code_name);
setter_fn_impl!(distribution_version, set_distribution_version);
setter_fn_impl!(app_name, set_app_name);
setter_fn_impl!(log_dir, set_log_dir);
setter_fn_impl!(prebuilt_data_dir, set_prebuilt_data_dir);
setter_fn_impl!(staging_dir, set_staging_dir);

impl Traits {
    pub fn new() -> Self {
        rime_struct!(rime_traits: librime_sys::RimeTraits);
        Self {
            inner: rime_traits,
            resources: Vec::new(),
            modules: Vec::new(),
            module_ptrs: Vec::new(),
        }
    }

    pub fn set_min_log_level(&mut self, level: u8) -> &mut Self {
        self.inner.min_log_level = level as c_int;
        self
    }

    pub fn set_modules(&mut self, modules: &[&str]) -> Result<&mut Self> {
        let names = modules
            .iter()
            .map(|name| CString::new(*name))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let pointers = names
            .iter()
            .map(|name| name.as_ptr())
            .chain(std::iter::once(std::ptr::null()))
            .collect::<Vec<_>>();
        self.modules = names;
        self.module_ptrs = pointers;
        self.inner.modules = self.module_ptrs.as_mut_ptr();
        Ok(self)
    }
}

impl Default for Traits {
    fn default() -> Self {
        Self::new()
    }
}

/// Owns librime's process-wide engine. Sessions and their results cannot outlive it.
///
/// ```compile_fail
/// fn bad(engine: rime_api::Engine) {
///     let session = engine.create_session().unwrap();
///     drop(engine);
///     drop(session);
/// }
/// ```
#[derive(Debug)]
pub struct Engine {
    _traits: Traits,
    _exclusive: MutexGuard<'static, ()>,
}

impl Engine {
    pub fn new(mut traits: Traits) -> Result<Self> {
        let exclusive = match ENGINE.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => return Err(Error::EngineAlreadyRunning),
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
        };
        unsafe {
            let api = rime_get_api();
            // Read only the version field until the whole table is known to fit.
            if api.is_null()
                || std::ptr::addr_of!((*api).data_size).read()
                    < (std::mem::size_of::<RimeApi>() - std::mem::size_of::<c_int>()) as c_int
            {
                return Err(Error::IncompatibleApi);
            }
            rime_api_call!(setup, &mut traits.inner);
            rime_api_call!(initialize, &mut traits.inner);
            rime_api_call!(
                set_notification_handler,
                Some(notification_handler),
                null_mut()
            );
        }
        Ok(Self {
            _traits: traits,
            _exclusive: exclusive,
        })
    }

    pub fn create_session(&self) -> Result<Session<'_>> {
        let session_id = unsafe { rime_api_call!(create_session) };
        if session_id == 0 {
            return Err(Error::CreateSession);
        }
        Ok(Session {
            engine: self,
            session_id,
        })
    }

    pub fn set_notification_handler<F>(&self, handler: F)
    where
        F: Fn(&str, &str) + Send + Sync + 'static,
    {
        let old = mutex_lock!(NOTIFICATION_HANDLER).replace(Arc::new(handler));
        drop(old);
    }

    pub fn full_deploy_and_wait(&mut self) -> DeployResult {
        *mutex_lock!(DEPLOY_RESULT) = None;
        if unsafe { rime_api_call!(start_maintenance, 1) } == 0 {
            return DeployResult::Failure;
        }
        unsafe { rime_api_call!(join_maintenance_thread) };
        mutex_lock!(DEPLOY_RESULT).unwrap_or(DeployResult::Failure)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            rime_api_call!(join_maintenance_thread);
            rime_api_call!(set_notification_handler, None, null_mut());
            rime_api_call!(finalize);
        }
        let old = mutex_lock!(NOTIFICATION_HANDLER).take();
        drop(old);
    }
}

impl Drop for Traits {
    fn drop(&mut self) {
        for x in &self.resources {
            unsafe {
                drop(CString::from_raw(x.1));
            }
        }
    }
}

pub struct Session<'engine> {
    engine: &'engine Engine,
    session_id: RimeSessionId,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if self.session_id != 0 {
            let _ = self.close_inner();
        }
    }
}

impl<'engine> Session<'engine> {
    pub fn id(&self) -> RimeSessionId {
        self.session_id
    }

    pub fn find_session(&self) -> bool {
        unsafe { rime_api_call!(find_session, self.session_id) != 0 }
    }

    pub fn select_schema(&self, id: &str) -> Result<()> {
        unsafe {
            let s = new_c_string!(id);
            if rime_api_call!(select_schema, self.session_id, s.as_ptr()) == 0 {
                return Err(Error::SelectSchema);
            }
        }
        Ok(())
    }

    pub fn process_key(&self, key: KeyEvent) -> KeyStatus {
        let status =
            unsafe { rime_api_call!(process_key, self.session_id, key.key_code, key.modifiers) };
        if status != 0 {
            KeyStatus::Accept
        } else {
            KeyStatus::Pass
        }
    }

    pub fn context(&self) -> Option<Context<'engine>> {
        unsafe {
            rime_struct!(context: RimeContext);
            if rime_api_call!(get_context, self.session_id, &mut context) == 0 {
                return None;
            }
            Some(Context {
                inner: context,
                _engine: self.engine,
            })
        }
    }

    pub fn commit(&self) -> Option<Commit<'engine>> {
        rime_struct!(commit: RimeCommit);
        unsafe {
            if rime_api_call!(get_commit, self.session_id, &mut commit) == 0 {
                return None;
            }
        }
        Some(Commit {
            inner: commit,
            _engine: self.engine,
        })
    }

    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    fn close_inner(&mut self) -> Result<()> {
        unsafe {
            if rime_api_call!(destroy_session, self.session_id) == 0 {
                Err(Error::CloseSession)
            } else {
                self.session_id = 0;
                Ok(())
            }
        }
    }

    pub fn status(&self) -> Result<Status<'engine>> {
        rime_struct!(status: RimeStatus);
        unsafe {
            if rime_api_call!(get_status, self.session_id, &mut status) == 0 {
                Err(Error::GetStatus)
            } else {
                Ok(Status::from_rime(status, self.engine))
            }
        }
    }

    /// Select a zero-based candidate on the displayed page.
    pub fn select_candidate_on_current_page(&self, index: usize) -> bool {
        unsafe { rime_api_call!(select_candidate_on_current_page, self.session_id, index) != 0 }
    }

    /// Request that librime commit the current composition.
    pub fn commit_composition(&self) -> bool {
        unsafe { rime_api_call!(commit_composition, self.session_id) != 0 }
    }

    pub fn simulate_key_sequence(&self, key_sequence: &str) -> Result<()> {
        unsafe {
            let key_sequence = CString::new(key_sequence)?;
            if rime_api_call!(
                simulate_key_sequence,
                self.session_id,
                key_sequence.as_ptr()
            ) == 1
            {
                Ok(())
            } else {
                Err(Error::SimulateKeySequence)
            }
        }
    }
}

#[derive(Copy, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct KeyEvent {
    pub key_code: i32,
    pub modifiers: i32,
}

impl KeyEvent {
    pub fn new(key_code: RimeKeyCode, modifiers: RimeModifier) -> Self {
        Self {
            key_code: key_code as i32,
            modifiers: modifiers as i32,
        }
    }
}

/// Context of a Rime session
///
/// This type doesn't need a lifetime parameter
/// since it stores full text (copies are done in librime)
/// on the heap once `Session::context()` is called,
/// and uses `RimeFreeContext` to free them in `drop()`.
///
/// Same for `Commit`, `Status`.
#[derive(Debug)]
pub struct Context<'engine> {
    _engine: &'engine Engine,
    inner: RimeContext,
}

impl Context<'_> {
    pub fn composition(&self) -> Composition<'_> {
        let composition = self.inner.composition;
        Composition {
            length: composition.length as usize,
            cursor_pos: composition.cursor_pos as usize,
            sel_start: composition.sel_start as usize,
            sel_end: composition.sel_end as usize,
            preedit: to_c_str_nullable(composition.preedit),
        }
    }

    pub fn menu(&self) -> Menu<'_> {
        let menu = self.inner.menu;

        Menu {
            page_size: menu.page_size as usize,
            page_no: menu.page_no as usize,
            is_last_page: menu.is_last_page == librime_sys::True as i32,
            highlighted_candidate_index: menu.highlighted_candidate_index as usize,
            num_candidates: menu.num_candidates as usize,
            candidates: unsafe {
                let mut candidates = Vec::new();
                for i in 0..menu.num_candidates as usize {
                    let candidate = &*menu.candidates.add(i);
                    candidates.push(Candidate {
                        text: to_c_str(candidate.text),
                        comment: to_c_str_nullable(candidate.comment),
                    });
                }
                candidates
            },
            select_keys: to_c_str_nullable(menu.select_keys),
        }
    }

    pub fn select_labels(&self) -> Option<Vec<&'_ str>> {
        to_c_str_vec(
            self.inner.select_labels,
            self.inner.menu.num_candidates as usize,
        )
    }

    pub fn raw(&self) -> RimeContext {
        self.inner
    }
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Composition<'a> {
    pub length: usize,
    pub cursor_pos: usize,
    pub sel_start: usize,
    pub sel_end: usize,
    pub preedit: Option<&'a str>,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Menu<'a> {
    pub page_size: usize,
    pub page_no: usize,
    pub is_last_page: bool,
    pub highlighted_candidate_index: usize,
    pub num_candidates: usize,
    pub candidates: Vec<Candidate<'a>>,
    pub select_keys: Option<&'a str>,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Candidate<'a> {
    pub text: &'a str,
    pub comment: Option<&'a str>,
}

fn to_c_str<'a>(ptr: *mut c_char) -> &'a str {
    // assume ptr is well-formed UTF-8 string
    unsafe { CStr::from_ptr(ptr).to_str().unwrap() }
}

fn to_c_str_nullable<'a>(ptr: *mut c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    Some(to_c_str(ptr))
}

fn to_c_str_vec<'a>(ptr: *mut *mut c_char, length: usize) -> Option<Vec<&'a str>> {
    if ptr.is_null() {
        return None;
    }
    let mut vec = Vec::with_capacity(length);
    for i in 0..length {
        unsafe {
            vec.push(to_c_str(*ptr.add(i)));
        }
    }
    Some(vec)
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        unsafe {
            rime_api_call!(free_context, &mut self.inner);
        }
    }
}

#[derive(Debug)]
pub struct Commit<'engine> {
    _engine: &'engine Engine,
    inner: RimeCommit,
}

impl Commit<'_> {
    pub fn text(&self) -> &'_ str {
        to_c_str(self.inner.text)
    }
}

impl Drop for Commit<'_> {
    fn drop(&mut self) {
        unsafe {
            rime_api_call!(free_commit, &mut self.inner);
        }
    }
}

#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Status<'engine> {
    #[cfg_attr(feature = "serde", serde(skip))]
    _engine: &'engine Engine,
    #[cfg_attr(feature = "serde", serde(skip))]
    inner: RimeStatus,
    pub is_disabled: bool,
    pub is_composing: bool,
    pub is_ascii_mode: bool,
    pub is_full_shape: bool,
    pub is_simplified: bool,
    pub is_traditional: bool,
    pub is_ascii_punct: bool,
}

impl<'engine> Status<'engine> {
    fn from_rime(raw: RimeStatus, engine: &'engine Engine) -> Self {
        Status {
            _engine: engine,
            inner: raw,
            is_disabled: raw.is_disabled != 0,
            is_composing: raw.is_composing != 0,
            is_ascii_mode: raw.is_ascii_mode != 0,
            is_full_shape: raw.is_full_shape != 0,
            is_simplified: raw.is_simplified != 0,
            is_traditional: raw.is_traditional != 0,
            is_ascii_punct: raw.is_ascii_punct != 0,
        }
    }

    pub fn schema_id(&self) -> &'_ str {
        to_c_str(self.inner.schema_id)
    }

    pub fn schema_name(&self) -> &'_ str {
        to_c_str(self.inner.schema_name)
    }
}

impl Drop for Status<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = rime_api_call!(free_status, &mut self.inner);
        }
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum DeployResult {
    Success,
    Failure,
}

type Handler = dyn Fn(&str, &str) + Send + Sync + 'static;

static DEPLOY_RESULT: Mutex<Option<DeployResult>> = Mutex::new(None);
static NOTIFICATION_HANDLER: Mutex<Option<Arc<Handler>>> = Mutex::new(None);

extern "C" fn notification_handler(
    _object: *mut c_void,
    _session_id: RimeSessionId,
    message_type: *const c_char,
    message_value: *const c_char,
) {
    if message_type.is_null() || message_value.is_null() {
        return;
    }
    let (Ok(kind), Ok(value)) = (
        unsafe { CStr::from_ptr(message_type) }.to_str(),
        unsafe { CStr::from_ptr(message_value) }.to_str(),
    ) else {
        return;
    };
    if kind == "deploy" {
        let result = match value {
            "success" => Some(DeployResult::Success),
            "failure" => Some(DeployResult::Failure),
            _ => None,
        };
        if let Some(result) = result {
            *mutex_lock!(DEPLOY_RESULT) = Some(result);
        }
    }
    // Snapshot the callback before invoking user code; do not hold the lock.
    let callback = mutex_lock!(NOTIFICATION_HANDLER).clone();
    if let Some(callback) = callback {
        // A client panic must not unwind through the C callback.
        let _ = catch_unwind(AssertUnwindSafe(|| callback(kind, value)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn macros_accept_inline_const_expressions() {
        assert_eq!(new_c_string!(const { "rime" }).as_bytes(), b"rime");
        assert_eq!(*mutex_lock!(const { Mutex::new(7) }), 7);
    }

    #[test]
    fn mutex_lock_recovers_poisoned_value() {
        let lock = Mutex::new(7);
        let _ = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let mut value = mutex_lock!(lock);
                    *value += 1;
                    panic!("poison the mutex for this test");
                })
                .join()
        });
        assert!(lock.is_poisoned());
        assert_eq!(*mutex_lock!(lock), 8);
    }

    #[test]
    fn notification_releases_lock_before_user_code() {
        let called = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&called);
        *mutex_lock!(NOTIFICATION_HANDLER) = Some(Arc::new(move |kind, value| {
            assert!(NOTIFICATION_HANDLER.try_lock().is_ok());
            assert_eq!((kind, value), ("deploy", "success"));
            seen.store(true, Ordering::Relaxed);
        }));
        notification_handler(
            null_mut(),
            0,
            b"deploy\0".as_ptr().cast(),
            b"success\0".as_ptr().cast(),
        );
        assert!(called.load(Ordering::Relaxed));
        assert_eq!(*mutex_lock!(DEPLOY_RESULT), Some(DeployResult::Success));
        *mutex_lock!(NOTIFICATION_HANDLER) = None;
    }
}
