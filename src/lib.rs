use std::borrow::Cow;
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::fmt::{Debug, Formatter};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use librime_sys::{
    RimeApi, RimeCommit, RimeContext, RimeKeyCode, RimeModifier, RimeSchemaList,
    RimeSchemaListItem, RimeSessionId, RimeStatus, rime_get_api, rime_struct,
};
#[cfg(feature = "serde")]
use serde::Serialize;

use crate::errors::{Error, Result};

pub mod errors;

static ENGINE: Mutex<()> = Mutex::new(());

macro_rules! rime_api_call {
    ($api:expr, $f:ident $(, $arg:expr)* $(,)?) => {
        $api.$f.expect(concat!("validated librime API: ", stringify!($f)))($($arg),*)
    };
}

fn validate_api(api: &RimeApi) -> Result<()> {
    macro_rules! require {
        ($($field:ident),+ $(,)?) => {
            $(if api.$field.is_none() {
                return Err(Error::MissingApi(stringify!($field)));
            })+
        };
    }
    require!(
        setup,
        initialize,
        finalize,
        set_notification_handler,
        start_maintenance,
        join_maintenance_thread,
        create_session,
        find_session,
        destroy_session,
        select_schema,
        process_key,
        get_context,
        free_context,
        get_commit,
        free_commit,
        get_status,
        free_status,
        select_candidate_on_current_page,
        commit_composition,
        simulate_key_sequence,
        find_module,
        get_schema_list,
        free_schema_list,
        get_option,
        set_option,
        clear_composition,
        change_page,
        highlight_candidate_on_current_page,
    );
    Ok(())
}

macro_rules! mutex_lock {
    ($e:expr) => {
        $e.lock().unwrap_or_else(|error| error.into_inner())
    };
}

pub struct Traits {
    inner: librime_sys::RimeTraits,
    resources: Vec<(&'static str, CString)>,
    modules: Vec<CString>,
    module_ptrs: Vec<*const c_char>,
}

impl Debug for Traits {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        for (i, x) in self.resources.iter().enumerate() {
            let value = x.1.to_string_lossy();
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
            pub fn $fn_name(&mut self, value: &str) -> Result<&mut Self> {
                let value = CString::new(value)?;
                let key = stringify!($field_name);
                self.inner.$field_name = value.as_ptr();
                if let Some((_, previous)) = self.resources.iter_mut().find(|(tag, _)| *tag == key)
                {
                    *previous = value;
                } else {
                    self.resources.push((key, value));
                }
                Ok(self)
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

    /// Replaces the native default module list. Omit this call to use the defaults.
    /// An empty list loads no startup modules; include `"default"` to load the
    /// core modules when specifying a custom list. Unknown names are rejected by
    /// [Engine::new].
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
    api: &'static RimeApi,
    notifications: Arc<NotificationState>,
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
        let notifications = Arc::new(NotificationState::default());
        // SAFETY: the exclusive guard serializes engine access. The linked SDK
        // supplies the API table; check its size and required slots before use.
        // Traits and the notification context outlive native initialization.
        let api = unsafe {
            let api = rime_get_api();
            // Read only the version field until the whole table is known to fit.
            if api.is_null()
                || std::ptr::addr_of!((*api).data_size).read()
                    < (std::mem::size_of::<RimeApi>() - std::mem::size_of::<c_int>()) as c_int
            {
                return Err(Error::IncompatibleApi);
            }
            let api = &*api;
            validate_api(api)?;
            if !traits.modules.is_empty() {
                // Register built-ins without applying paths or logging settings.
                // Some builds do this registration from setup, not at load time.
                rime_api_call!(api, setup, null_mut());
                for module in &traits.modules {
                    if rime_api_call!(api, find_module, module.as_ptr()).is_null() {
                        return Err(Error::UnknownModule(module.to_string_lossy().into_owned()));
                    }
                }
            }
            // Validation succeeded; only now apply the caller's configuration.
            rime_api_call!(api, setup, &mut traits.inner);
            rime_api_call!(api, initialize, &mut traits.inner);
            rime_api_call!(
                api,
                set_notification_handler,
                Some(notification_handler),
                Arc::as_ptr(&notifications).cast_mut().cast()
            );
            api
        };
        Ok(Self {
            api,
            notifications,
            _traits: traits,
            _exclusive: exclusive,
        })
    }

    pub fn create_session(&self) -> Result<Session<'_>> {
        // SAFETY: self owns the initialized engine and a validated API table.
        let session_id = unsafe { rime_api_call!(self.api, create_session) };
        if session_id == 0 {
            return Err(Error::CreateSession);
        }
        Ok(Session {
            engine: self,
            session_id,
        })
    }

    /// Returns the selectable schemes from the deployed configuration.
    ///
    /// An absent or empty native schema list yields an empty vector. Each
    /// entry owns its strings and can outlive this engine.
    pub fn schemas(&self) -> Result<Vec<Schema>> {
        let mut schemas = SchemaList {
            engine: self,
            raw: RimeSchemaList::default(),
        };
        // SAFETY: the engine is initialized; the guard owns a fresh writable
        // output structure and will release any native allocation via Drop.
        if unsafe { rime_api_call!(self.api, get_schema_list, &mut schemas.raw) } == 0 {
            return Ok(Vec::new());
        }
        schemas.to_owned_schemas()
    }

    /// Drains queued notifications. Process these after the native call returns.
    /// The queue keeps the latest 256 events and reports any discarded events.
    pub fn take_notifications(&self) -> Notifications {
        let mut state = mutex_lock!(self.notifications.inner);
        std::mem::take(&mut state.pending)
    }

    pub fn full_deploy_and_wait(&mut self) -> DeployResult {
        mutex_lock!(self.notifications.inner).deploy_result = None;
        // SAFETY: exclusive &mut self access keeps sessions and other calls
        // from using the engine concurrently with maintenance.
        if unsafe { rime_api_call!(self.api, start_maintenance, 1) } == 0 {
            return DeployResult::Failure;
        }
        // SAFETY: this engine owns the maintenance worker just started above.
        unsafe { rime_api_call!(self.api, join_maintenance_thread) };
        mutex_lock!(self.notifications.inner)
            .deploy_result
            .unwrap_or(DeployResult::Failure)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: sessions and snapshots cannot outlive the engine. Join the
        // worker and unregister the callback while its context is still alive.
        unsafe {
            rime_api_call!(self.api, join_maintenance_thread);
            rime_api_call!(self.api, set_notification_handler, None, null_mut());
            rime_api_call!(self.api, finalize);
        }
    }
}

/// A selectable scheme in the engine's deployed configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Schema {
    /// Identifier to pass to [Session::select_schema].
    pub id: String,
    /// Human-readable display name.
    pub name: String,
}

struct SchemaList<'engine> {
    engine: &'engine Engine,
    raw: RimeSchemaList,
}

impl SchemaList<'_> {
    fn to_owned_schemas(&self) -> Result<Vec<Schema>> {
        let len = self.raw.size;
        if len == 0 {
            return Ok(Vec::new());
        }
        if self.raw.list.is_null()
            || !self.raw.list.is_aligned()
            || len > isize::MAX as usize / std::mem::size_of::<RimeSchemaListItem>()
        {
            return Err(Error::InvalidSchemaList);
        }
        // SAFETY: after a successful get_schema_list, the guard owns this
        // initialized array until Drop. The slice stays within that borrow.
        let entries = unsafe { std::slice::from_raw_parts(self.raw.list, len) };
        entries
            .iter()
            .map(|entry| {
                // SAFETY: each initialized entry owns NUL-terminated strings for
                // the list's lifetime. Copy the contents before freeing the list.
                let (id, name) = unsafe {
                    (
                        native_cstr(self, entry.schema_id),
                        native_text(self, entry.name),
                    )
                };
                let id = id
                    .ok_or(Error::InvalidSchemaList)?
                    .to_str()
                    .map_err(Error::InvalidSchemaId)?;
                let name = name.ok_or(Error::InvalidSchemaList)?;
                Ok(Schema {
                    id: id.to_owned(),
                    name: name.into_owned(),
                })
            })
            .collect()
    }
}

impl Drop for SchemaList<'_> {
    fn drop(&mut self) {
        // SAFETY: self owns the native list or an empty zero-initialized list;
        // free_schema_list accepts either and the engine still lives.
        unsafe { rime_api_call!(self.engine.api, free_schema_list, &mut self.raw) };
    }
}

/// Direction of a candidate-page request.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PageDirection {
    Previous,
    Next,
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
        // SAFETY: the engine is live, and librime checks this opaque session ID.
        unsafe { rime_api_call!(self.engine.api, find_session, self.session_id) != 0 }
    }

    pub fn select_schema(&self, id: &str) -> Result<()> {
        let s = CString::new(id)?;
        // SAFETY: the engine and session are live, and s remains a valid C
        // string for the duration of this call.
        unsafe {
            if rime_api_call!(self.engine.api, select_schema, self.session_id, s.as_ptr()) == 0 {
                return Err(Error::SelectSchema);
            }
        }
        Ok(())
    }

    pub fn process_key(&self, key: KeyEvent) -> KeyStatus {
        // SAFETY: the engine and session are live; both arguments are C ints.
        let status = unsafe {
            rime_api_call!(
                self.engine.api,
                process_key,
                self.session_id,
                key.key_code,
                key.modifiers
            )
        };
        if status != 0 {
            KeyStatus::Accept
        } else {
            KeyStatus::Pass
        }
    }

    pub fn context(&self) -> Option<Context<'engine>> {
        rime_struct!(context: RimeContext);
        // SAFETY: the live session writes into a fresh, size-initialized
        // output buffer. On success Context takes ownership of that snapshot.
        unsafe {
            if rime_api_call!(self.engine.api, get_context, self.session_id, &mut context) == 0 {
                return None;
            }
            Some(Context {
                inner: context,
                _engine: self.engine,
            })
        }
    }

    /// Retrieves and clears the last committed text; does not commit composition.
    pub fn take_commit(&self) -> Option<Commit<'engine>> {
        rime_struct!(commit: RimeCommit);
        // SAFETY: the live session writes into a fresh, size-initialized buffer.
        // Commit owns the output only after a successful call.
        unsafe {
            if rime_api_call!(self.engine.api, get_commit, self.session_id, &mut commit) == 0 {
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
        let id = std::mem::take(&mut self.session_id);
        // SAFETY: this consumes the session ID once while the engine is live.
        if unsafe { rime_api_call!(self.engine.api, destroy_session, id) } == 0 {
            Err(Error::CloseSession)
        } else {
            Ok(())
        }
    }

    pub fn status(&self) -> Result<Status<'engine>> {
        rime_struct!(status: RimeStatus);
        // SAFETY: the live session writes into a fresh, size-initialized buffer.
        // Status owns the output only after a successful call.
        unsafe {
            if rime_api_call!(self.engine.api, get_status, self.session_id, &mut status) == 0 {
                Err(Error::GetStatus)
            } else {
                Ok(Status::from_rime(status, self.engine))
            }
        }
    }

    /// Reads a per-session option. Unset options return `false`.
    /// Returns an error if the option name contains an interior NUL byte.
    pub fn option(&self, name: &str) -> Result<bool> {
        let name = CString::new(name)?;
        // SAFETY: the session is live, and the C string is valid for this call.
        Ok(unsafe {
            rime_api_call!(self.engine.api, get_option, self.session_id, name.as_ptr()) != 0
        })
    }

    /// Sets a per-session option such as `ascii_mode` or a custom scheme switch.
    /// Returns an error if the option name contains an interior NUL byte.
    pub fn set_option(&self, name: &str, enabled: bool) -> Result<()> {
        let name = CString::new(name)?;
        // SAFETY: the session is live and the native setter reads the C string
        // synchronously. Rust bool is translated to a C integer flag.
        unsafe {
            rime_api_call!(
                self.engine.api,
                set_option,
                self.session_id,
                name.as_ptr(),
                c_int::from(enabled)
            );
        }
        Ok(())
    }

    /// Discards the pending composition without committing it.
    pub fn clear_composition(&self) {
        // SAFETY: the session and engine remain live for the entire call.
        unsafe { rime_api_call!(self.engine.api, clear_composition, self.session_id) };
    }

    /// Requests a candidate-page change. Returns whether librime moved the
    /// highlight; at a list boundary it can move without advancing the page.
    pub fn change_page(&self, direction: PageDirection) -> bool {
        let backward = c_int::from(direction == PageDirection::Previous);
        // SAFETY: the session is live and backward is a C integer flag.
        unsafe { rime_api_call!(self.engine.api, change_page, self.session_id, backward) != 0 }
    }

    /// Moves the highlight using a zero-based index on the displayed page,
    /// without selecting or committing a candidate. Returns whether it moved.
    pub fn highlight_candidate_on_current_page(&self, index: usize) -> bool {
        // SAFETY: the session is live; librime checks the page-relative index.
        unsafe {
            rime_api_call!(
                self.engine.api,
                highlight_candidate_on_current_page,
                self.session_id,
                index
            ) != 0
        }
    }

    /// Select a zero-based candidate on the displayed page.
    pub fn select_candidate_on_current_page(&self, index: usize) -> bool {
        // SAFETY: the session is live, and librime handles the numeric index.
        unsafe {
            rime_api_call!(
                self.engine.api,
                select_candidate_on_current_page,
                self.session_id,
                index
            ) != 0
        }
    }

    /// Request that librime commit the current composition.
    pub fn commit_composition(&self) -> bool {
        // SAFETY: the engine and session remain live for the entire call.
        unsafe { rime_api_call!(self.engine.api, commit_composition, self.session_id) != 0 }
    }

    pub fn simulate_key_sequence(&self, key_sequence: &str) -> Result<()> {
        let key_sequence = CString::new(key_sequence)?;
        // SAFETY: the session is live and the C string remains valid throughout
        // the synchronous native call.
        unsafe {
            if rime_api_call!(
                self.engine.api,
                simulate_key_sequence,
                self.session_id,
                key_sequence.as_ptr()
            ) != 0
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
            // bindgen can use signed or unsigned C enum aliases depending on
            // the target. Preserve their bits for process_key's signed C ints.
            key_code: i32::from_ne_bytes(key_code.to_ne_bytes()),
            modifiers: i32::from_ne_bytes(modifiers.to_ne_bytes()),
        }
    }
}

/// A snapshot of a session, owned by this value and freed by the engine's API.
/// Its borrowed strings cannot outlive the snapshot.
#[derive(Debug)]
pub struct Context<'engine> {
    _engine: &'engine Engine,
    inner: RimeContext,
}

impl Context<'_> {
    pub fn composition(&self) -> Composition<'_> {
        let composition = self.inner.composition;
        Composition {
            length: count(composition.length),
            cursor_pos: count(composition.cursor_pos),
            sel_start: count(composition.sel_start),
            sel_end: count(composition.sel_end),
            // SAFETY: the snapshot owns this nullable NUL-terminated string.
            preedit: unsafe { native_cstr(self, composition.preedit) }
                .and_then(|text| text.to_str().ok()),
        }
    }

    pub fn menu(&self) -> Menu<'_> {
        let menu = self.inner.menu;

        let len = count(menu.num_candidates);
        let page_size = count(menu.page_size);
        let candidates = if len == 0 || len > page_size || menu.candidates.is_null() {
            Vec::new()
        } else {
            // SAFETY: a successful get_context owns an array of num_candidates
            // entries, and each entry owns its nullable NUL-terminated strings.
            unsafe { std::slice::from_raw_parts(menu.candidates, len) }
                .iter()
                .map(|candidate| {
                    // SAFETY: candidate strings belong to this snapshot, and
                    // we return borrows tied to that snapshot.
                    unsafe {
                        Candidate {
                            text: native_text(self, candidate.text).unwrap_or_default(),
                            comment: native_text(self, candidate.comment),
                        }
                    }
                })
                .collect()
        };
        Menu {
            page_size,
            page_no: count(menu.page_no),
            is_last_page: menu.is_last_page != 0,
            highlighted_candidate_index: count(menu.highlighted_candidate_index),
            num_candidates: candidates.len(),
            candidates,
            // SAFETY: the snapshot owns this nullable NUL-terminated string.
            select_keys: unsafe { native_text(self, menu.select_keys) },
        }
    }

    pub fn select_labels(&self) -> Option<Vec<Cow<'_, str>>> {
        let labels = self.inner.select_labels;
        if labels.is_null() {
            return None;
        }
        let len = count(self.inner.menu.num_candidates).min(count(self.inner.menu.page_size));
        if len == 0 {
            return Some(Vec::new());
        }
        // SAFETY: librime allocates page_size entries when labels is non-null;
        // expose only the labels for actual candidates on this page.
        let labels = unsafe { std::slice::from_raw_parts(labels, len) };
        Some(
            labels
                .iter()
                .map(|&label| {
                    // SAFETY: the snapshot owns every label string in the array.
                    unsafe { native_text(self, label).unwrap_or_default() }
                })
                .collect(),
        )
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
    pub select_keys: Option<Cow<'a, str>>,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Candidate<'a> {
    pub text: Cow<'a, str>,
    pub comment: Option<Cow<'a, str>>,
}

fn count(value: c_int) -> usize {
    usize::try_from(value).unwrap_or_default()
}

// SAFETY: ptr must be null or point to a NUL-terminated string readable and
// immutable for the borrow of owner.
unsafe fn native_cstr(_owner: &impl Sized, ptr: *const c_char) -> Option<&CStr> {
    if ptr.is_null() {
        None
    } else {
        // SAFETY: the caller guarantees a readable terminated string for the
        // owner's borrow, and the null case was handled above.
        Some(unsafe { CStr::from_ptr(ptr) })
    }
}

// SAFETY: same requirements as native_cstr.
unsafe fn native_text(owner: &impl Sized, ptr: *const c_char) -> Option<Cow<'_, str>> {
    // SAFETY: this helper requires exactly the same contract as native_cstr.
    unsafe { native_cstr(owner, ptr) }.map(CStr::to_string_lossy)
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // SAFETY: this snapshot is released exactly once with its matching
        // native free_context operation while its engine is still live.
        unsafe {
            rime_api_call!(self._engine.api, free_context, &mut self.inner);
        }
    }
}

#[derive(Debug)]
pub struct Commit<'engine> {
    _engine: &'engine Engine,
    inner: RimeCommit,
}

impl Commit<'_> {
    pub fn text(&self) -> Cow<'_, str> {
        // SAFETY: get_commit allocated this string for this owned snapshot.
        unsafe { native_text(self, self.inner.text) }.unwrap_or_default()
    }
}

impl Drop for Commit<'_> {
    fn drop(&mut self) {
        // SAFETY: this snapshot is released exactly once with its matching
        // native free_commit operation while its engine is still live.
        unsafe {
            rime_api_call!(self._engine.api, free_commit, &mut self.inner);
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

    pub fn schema_id(&self) -> Cow<'_, str> {
        // SAFETY: get_status allocated this string for this owned snapshot.
        unsafe { native_text(self, self.inner.schema_id) }.unwrap_or_default()
    }

    pub fn schema_name(&self) -> Cow<'_, str> {
        // SAFETY: get_status allocated this string for this owned snapshot.
        unsafe { native_text(self, self.inner.schema_name) }.unwrap_or_default()
    }
}

impl Drop for Status<'_> {
    fn drop(&mut self) {
        // SAFETY: this snapshot is released exactly once with its matching
        // native free_status operation while its engine is still live.
        unsafe {
            let _ = rime_api_call!(self._engine.api, free_status, &mut self.inner);
        }
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum DeployResult {
    Success,
    Failure,
}

const MAX_PENDING_NOTIFICATIONS: usize = 256;

/// A native notification copied before librime releases its message buffers.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Notification {
    /// None for global notifications, such as deployment.
    pub session_id: Option<RimeSessionId>,
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Default)]
pub struct Notifications {
    /// Events in arrival order.
    pub events: VecDeque<Notification>,
    /// Number of oldest events discarded since the last drain.
    pub dropped: usize,
}

#[derive(Debug, Default)]
struct NotificationState {
    inner: Mutex<NotificationData>,
}

#[derive(Debug, Default)]
struct NotificationData {
    pending: Notifications,
    deploy_result: Option<DeployResult>,
}

extern "C" fn notification_handler(
    object: *mut c_void,
    session_id: RimeSessionId,
    message_type: *const c_char,
    message_value: *const c_char,
) {
    if object.is_null() {
        return;
    }
    // SAFETY: Engine keeps the Arc allocation alive until all maintenance work
    // has joined and librime has unregistered this callback. The native string
    // buffers are NUL-terminated and live until this call returns.
    let state = unsafe { &*object.cast::<NotificationState>() };
    // SAFETY: librime supplies both nullable C strings for the duration of this
    // callback. The strings are copied into owned data before returning.
    let (kind, value) = unsafe {
        (
            native_text(state, message_type),
            native_text(state, message_value),
        )
    };
    let (Some(kind), Some(value)) = (kind, value) else {
        return;
    };
    let deploy_result = if session_id == 0 && kind == "deploy" {
        match value.as_ref() {
            "success" => Some(DeployResult::Success),
            "failure" => Some(DeployResult::Failure),
            _ => None,
        }
    } else {
        None
    };
    let event = Notification {
        session_id: (session_id != 0).then_some(session_id),
        kind: kind.into_owned(),
        value: value.into_owned(),
    };
    // No application code runs here: librime can still hold its own lock.
    let mut state = mutex_lock!(state.inner);
    if let Some(result) = deploy_result {
        state.deploy_result = Some(result);
    }
    if state.pending.events.len() == MAX_PENDING_NOTIFICATIONS {
        state.pending.events.pop_front();
        state.pending.dropped = state.pending.dropped.saturating_add(1);
    }
    state.pending.events.push_back(event);
}

#[cfg(test)]
#[path = "../tests/support/native_logs.rs"]
mod native_test_logs;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macros_accept_inline_const_expressions() {
        assert_eq!(CString::new(const { "rime" }).unwrap().as_bytes(), b"rime");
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
    fn notifications_own_text_and_keep_session_ids() {
        let state = NotificationState::default();
        let ptr = std::ptr::from_ref(&state).cast_mut().cast();
        {
            let value = CString::new("ascii_mode").unwrap();
            notification_handler(ptr, 42, c"option".as_ptr(), value.as_ptr());
        }
        notification_handler(ptr, 0, c"deploy".as_ptr(), c"success".as_ptr());
        let state = mutex_lock!(state.inner);
        assert_eq!(state.deploy_result, Some(DeployResult::Success));
        assert_eq!(
            state.pending.events[0],
            Notification {
                session_id: Some(42),
                kind: "option".into(),
                value: "ascii_mode".into(),
            }
        );
        assert_eq!(state.pending.events[1].session_id, None);
    }

    #[test]
    fn notification_queue_is_bounded_without_losing_deploy_result() {
        let state = NotificationState::default();
        let ptr = std::ptr::from_ref(&state).cast_mut().cast();
        notification_handler(ptr, 0, c"deploy".as_ptr(), c"success".as_ptr());
        for id in 1..=MAX_PENDING_NOTIFICATIONS {
            notification_handler(ptr, id as RimeSessionId, c"option".as_ptr(), c"x".as_ptr());
        }
        let state = mutex_lock!(state.inner);
        assert_eq!(state.deploy_result, Some(DeployResult::Success));
        assert_eq!(state.pending.dropped, 1);
        assert_eq!(state.pending.events.len(), MAX_PENDING_NOTIFICATIONS);
        assert_eq!(state.pending.events[0].session_id, Some(1));
    }

    #[test]
    fn missing_api_is_reported_before_calling_native_functions() {
        assert!(matches!(
            validate_api(&RimeApi::default()),
            Err(Error::MissingApi("setup"))
        ));
    }

    #[test]
    fn traits_replace_values_and_report_nul_errors() {
        let mut traits = Traits::new();
        traits.set_app_name("rime.first").unwrap();
        traits.set_app_name("rime.second").unwrap();
        assert!(matches!(
            traits.set_app_name("a\0b"),
            Err(Error::CStringNul(_))
        ));
        assert_eq!(traits.resources.len(), 1);
        assert_eq!(traits.resources[0].1.as_c_str(), c"rime.second");
        assert_eq!(traits.inner.app_name, traits.resources[0].1.as_ptr());
    }

    #[test]
    fn unknown_module_does_not_leave_paths_for_the_next_engine() {
        let _logs = crate::native_test_logs::NativeLogCapture::start();
        fn paths(engine: &Engine) -> (Vec<u8>, Vec<u8>) {
            fn read_path(get: unsafe extern "C" fn(*mut c_char, usize)) -> Vec<u8> {
                let mut buf = [0 as c_char; 1024];
                // SAFETY: the getter receives a writable buffer of the supplied
                // size, with one extra zero byte reserved to terminate the string.
                unsafe { get(buf.as_mut_ptr(), buf.len() - 1) };
                // SAFETY: the buffer is initialized and the final zero was not
                // writable by the getter under its output-buffer contract.
                unsafe { CStr::from_ptr(buf.as_ptr()) }.to_bytes().to_vec()
            }

            (
                read_path(engine.api.get_shared_data_dir_s.unwrap()),
                read_path(engine.api.get_user_data_dir_s.unwrap()),
            )
        }

        let expected = {
            let engine = Engine::new(Traits::new()).unwrap();
            paths(&engine)
        };

        let mut rejected = Traits::new();
        rejected
            .set_shared_data_dir("__rime_api_rejected_shared__")
            .unwrap()
            .set_user_data_dir("__rime_api_rejected_user__")
            .unwrap()
            .set_modules(&["default", "__rime_api_missing_test_module__"])
            .unwrap();
        assert!(matches!(
            Engine::new(rejected),
            Err(Error::UnknownModule(_))
        ));

        let mut retry = Traits::new();
        retry.set_modules(&["default"]).unwrap();
        let engine = Engine::new(retry).unwrap();
        assert_eq!(paths(&engine), expected);
    }

    #[test]
    fn native_text_handles_null_and_invalid_utf8() {
        let text = c"invalid: \xff";
        // SAFETY: the C string outlives the result, and null is explicitly permitted.
        let (decoded, absent) = unsafe {
            (
                native_text(&text, text.as_ptr()),
                native_text(&text, std::ptr::null()),
            )
        };
        assert_eq!(decoded.unwrap(), "invalid: \u{fffd}");
        assert!(absent.is_none());
    }
}
