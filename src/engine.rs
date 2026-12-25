use std::ffi::CString;
use std::fmt::{Debug, Formatter};
use std::os::raw::{c_char, c_int};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use librime_sys::{RimeApi, RimeSchemaList, RimeSchemaListItem, rime_get_api, rime_struct};
#[cfg(feature = "serde")]
use serde::Serialize;

use crate::errors::{Error, Result};
use crate::ffi::{native_cstr, native_text, rime_api_call};
use crate::notification::{DeployResult, DetailedNotifications, NotificationState, Notifications};

static ENGINE: Mutex<()> = Mutex::new(());

pub(crate) fn lock_runtime() -> Result<MutexGuard<'static, ()>> {
    match ENGINE.try_lock() {
        Ok(guard) => Ok(guard),
        Err(TryLockError::WouldBlock) => Err(Error::EngineAlreadyRunning),
        Err(TryLockError::Poisoned(error)) => Ok(error.into_inner()),
    }
}

pub(crate) fn load_api(_exclusive: &MutexGuard<'static, ()>) -> Result<&'static RimeApi> {
    // SAFETY: the linked SDK supplies the API table. Read only the version
    // field until the allocation is known to cover the whole Rust table.
    unsafe {
        let api = rime_get_api();
        if api.is_null()
            || std::ptr::addr_of!((*api).data_size).read()
                < (std::mem::size_of::<RimeApi>() - std::mem::size_of::<c_int>()) as c_int
        {
            return Err(Error::IncompatibleApi);
        }
        Ok(&*api)
    }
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
        select_candidate,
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
        get_input,
        set_input,
        get_caret_pos,
        set_caret_pos,
        candidate_list_from_index,
        candidate_list_next,
        candidate_list_end,
    );
    Ok(())
}

pub struct Traits {
    pub(crate) inner: librime_sys::RimeTraits,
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
    pub(crate) fn settings_user_dir(&self) -> Option<&std::path::Path> {
        self.settings_dir("user_data_dir")
    }

    fn settings_dir(&self, key: &str) -> Option<&std::path::Path> {
        self.resources
            .iter()
            .find(|(name, _)| *name == key)
            .and_then(|(_, value)| value.to_str().ok())
            .map(std::path::Path::new)
    }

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
    /// An empty list loads no startup modules. Include `"default"`, `"core"`
    /// or `"deployer"` to create sessions and list schemas at startup.
    /// [Engine::new] rejects unknown names. This setter rejects interior NULs.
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

    fn includes_builtin(&self, name: &[u8]) -> bool {
        // Both built-in groups load core and dict. A null list selects
        // defaults, while an explicit empty list has a sentinel pointer.
        self.module_ptrs.is_empty()
            || self.modules.iter().any(|module| {
                matches!(module.as_bytes(), b"default" | b"deployer") || module.as_bytes() == name
            })
    }
}

impl Default for Traits {
    fn default() -> Self {
        Self::new()
    }
}

/// Result of a synchronous maintenance check. An incremental check may find
/// nothing to do; that is not a deployment failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceOutcome {
    NotStarted,
    Completed(Option<DeployResult>),
}

/// Owns the process-wide runtime across start/stop cycles, including the
/// notification callback allocation and the exclusive runtime guard.
/// Use [Engine] for a continuously running input engine.
#[derive(Debug)]
pub struct EngineRuntime {
    api: &'static RimeApi,
    notifications: Arc<NotificationState>,
    sessions: crate::runtime::SessionPool,
    traits: Traits,
    running: bool,
    _exclusive: MutexGuard<'static, ()>,
}

impl EngineRuntime {
    /// Reserves and configures librime without starting the input service.
    ///
    /// If capture_state_labels is true, option notifications also capture the
    /// native label while the originating session's schema is current. No
    /// application callback is invoked by the native notification handler.
    /// Label capture has the same schema requirements as [crate::Session::state_label].
    pub fn prepare(mut traits: Traits, capture_state_labels: bool) -> Result<Self> {
        let exclusive = lock_runtime()?;
        let api = load_api(&exclusive)?;
        validate_api(api)?;
        let notifications = Arc::new(NotificationState::with_state_labels(
            if capture_state_labels {
                api.get_state_label
            } else {
                None
            },
        ));
        // SAFETY: the exclusive guard serializes runtime access, the required
        // API slots are validated and traits retain their native strings.
        unsafe {
            if !traits.modules.is_empty() {
                // Register built-ins without applying paths or logging settings.
                rime_api_call!(api, setup, null_mut());
                for module in &traits.modules {
                    if rime_api_call!(api, find_module, module.as_ptr()).is_null() {
                        return Err(Error::UnknownModule(module.to_string_lossy().into_owned()));
                    }
                }
            }
            rime_api_call!(api, setup, &mut traits.inner);
        }
        Ok(Self {
            api,
            sessions: crate::runtime::SessionPool::new(Arc::clone(&notifications)),
            notifications,
            traits,
            running: false,
            _exclusive: exclusive,
        })
    }

    /// Starts the service and registers its notification handler. Idempotent
    /// if the same runtime is already running. Previously closed sessions
    /// are never restored.
    pub fn start(&mut self) {
        if self.running {
            return;
        }
        self.notifications.clear();
        // SAFETY: the guard exclusively owns the runtime, and the callback
        // allocation remains stable through shutdown. Default modules can be
        // initialized without repeating setup of the profile and log paths.
        unsafe {
            rime_api_call!(
                self.api,
                set_notification_handler,
                NotificationState::HANDLER,
                Arc::as_ptr(&self.notifications).cast_mut().cast()
            );
            let traits = if self.traits.module_ptrs.is_empty() {
                null_mut()
            } else {
                &mut self.traits.inner
            };
            rime_api_call!(self.api, initialize, traits);
        }
        self.sessions.core_loaded = self.traits.includes_builtin(b"core");
        self.running = true;
    }

    /// Stops the service, closes all native sessions, joins the maintenance
    /// worker and detaches the notification callback. Retains the configured
    /// profile and exclusive runtime guard so [Self::start] can restart it.
    /// Repeated stop calls are harmless.
    pub fn stop(&mut self) {
        if !self.running {
            return;
        }
        // SAFETY: no sessions or configuration borrows can outlive an
        // exclusive stop; the callback remains alive until the worker joins
        // and detachment completes.
        unsafe {
            rime_api_call!(self.api, join_maintenance_thread);
            rime_api_call!(self.api, set_notification_handler, None, null_mut());
        }
        self.sessions.clear();
        // SAFETY: all Rust-owned sessions and the notification handler are gone.
        unsafe {
            rime_api_call!(self.api, finalize);
        }
        self.running = false;
        self.notifications.clear();
    }

    /// Borrows the running service. The borrow and any snapshots or configs
    /// derived from it must be dropped before stopping or restarting.
    /// Returns an error if the runtime is not running.
    ///
    /// ```compile_fail
    /// fn cannot_stop_with_live_snapshot(mut runtime: rime_api::EngineRuntime) {
    ///     let access = runtime.runtime_ref().unwrap();
    ///     let session = access.create_session_id().unwrap();
    ///     let context = access.context(session).unwrap();
    ///     runtime.stop();
    ///     drop(context);
    /// }
    /// ```
    #[inline]
    pub fn runtime_ref(&self) -> Result<crate::RuntimeRef<'_>> {
        if !self.running {
            return Err(Error::EngineNotRunning);
        }
        Ok(crate::RuntimeRef::owned(self.api, &self.sessions))
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Runs maintenance and waits for completion. With full_check=false,
    /// NotStarted includes the ordinary no-changes case. The native join
    /// reports no task result, so completion may have an unknown outcome.
    pub fn maintenance_and_wait(&mut self, full_check: bool) -> Result<MaintenanceOutcome> {
        if !self.running {
            return Err(Error::EngineNotRunning);
        }
        self.notifications.reset_deploy_result();
        // start_maintenance loads the deployer group even when no work starts.
        self.sessions.core_loaded = true;
        // SAFETY: exclusive access prevents other calls during maintenance.
        unsafe {
            if rime_api_call!(self.api, start_maintenance, c_int::from(full_check)) == 0 {
                return Ok(MaintenanceOutcome::NotStarted);
            }
            rime_api_call!(self.api, join_maintenance_thread);
        }
        Ok(MaintenanceOutcome::Completed(
            self.notifications.deploy_result(),
        ))
    }

    /// Reads the effective [crate::DataDirectories], including native defaults.
    /// Returns an error for a missing getter, empty path, unsupported encoding
    /// or path that does not fit a 128 KiB buffer including its terminator.
    pub fn data_dirs(&self) -> Result<crate::DataDirectories> {
        crate::DataDirectories::read(self.api)
    }

    /// Returns the explicitly configured shared and user data directories.
    /// If either was omitted, returns None rather than guessing native defaults.
    pub fn configured_data_dirs(&self) -> Option<(&std::path::Path, &std::path::Path)> {
        Some((
            self.traits.settings_dir("shared_data_dir")?,
            self.traits.settings_user_dir()?,
        ))
    }

    /// Synchronously compiles a configuration resource before opening sessions.
    /// The version key is passed to librime's configuration update task.
    /// Returns the native task status; refuses calls with live owned sessions.
    pub fn deploy_config_file(&mut self, file: &str, version_key: &str) -> Result<bool> {
        if !self.running {
            return Err(Error::EngineNotRunning);
        }
        if !self.sessions.is_empty() {
            return Err(Error::ActiveSessions);
        }
        let initialize = self
            .api
            .deployer_initialize
            .ok_or(Error::MissingApi("deployer_initialize"))?;
        let deploy = self
            .api
            .deploy_config_file
            .ok_or(Error::MissingApi("deploy_config_file"))?;
        let file = CString::new(file)?;
        let key = CString::new(version_key)?;
        // SAFETY: this exclusive runtime owns no live sessions or config borrows.
        // Join maintenance before loading the built-in deployer modules without
        // changing configured paths. Both strings live through the synchronous call.
        let deployed = unsafe {
            rime_api_call!(self.api, join_maintenance_thread);
            initialize(null_mut());
            deploy(file.as_ptr(), key.as_ptr())
        };
        // The deployer group stays loaded until finalize, even on failure.
        self.sessions.core_loaded = true;
        Ok(deployed != 0)
    }
    /// Drains the same queue as [Self::take_notifications], including captured
    /// state labels when requested at preparation time.
    pub fn take_detailed_notifications(&self) -> DetailedNotifications {
        self.notifications.take_detailed()
    }

    /// Drains owned notifications without state label metadata.
    pub fn take_notifications(&self) -> Notifications {
        self.notifications.take_pending()
    }
}
impl Drop for EngineRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Owns librime's continuously running engine. Sessions and their results
/// cannot outlive it.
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
    runtime: EngineRuntime,
}

impl Engine {
    pub fn new(traits: Traits) -> Result<Self> {
        let mut runtime = EngineRuntime::prepare(traits, false)?;
        runtime.start();
        Ok(Self { runtime })
    }

    pub(crate) fn runtime_ref(&self) -> crate::RuntimeRef<'_> {
        self.runtime
            .runtime_ref()
            .expect("Engine owns a running runtime")
    }

    pub(crate) fn api(&self) -> &RimeApi {
        self.runtime.api
    }

    pub(crate) fn has_dictionary_module(&self) -> bool {
        self.runtime.traits.includes_builtin(b"dict")
    }

    /// Copies the version string reported by the linked librime library.
    /// A missing API slot returns an error. A null string returns `None`.
    pub fn version(&self) -> Result<Option<String>> {
        let get = self
            .api()
            .get_version
            .ok_or(Error::MissingApi("get_version"))?;
        // SAFETY: librime returns a static NUL-terminated version string.
        // native_text also accepts null and we copy the text before returning.
        Ok(unsafe { native_text(self, get()) }.map(|version| version.into_owned()))
    }

    /// Reads the effective [crate::DataDirectories], including defaults. See
    /// [EngineRuntime::data_dirs] for errors and [Self::configured_data_dirs]
    /// for the original explicitly configured paths.
    pub fn data_dirs(&self) -> Result<crate::DataDirectories> {
        self.runtime.data_dirs()
    }

    /// Returns the explicitly configured shared and user data directories,
    /// or `None` if either directory was omitted from [Traits].
    pub fn configured_data_dirs(&self) -> Option<(&std::path::Path, &std::path::Path)> {
        self.runtime.configured_data_dirs()
    }

    /// Synchronously compiles one configuration resource, such as `weasel.yaml`,
    /// using the supplied version key (usually `config_version`).
    /// Returns the native task status. Close sessions before calling or the
    /// operation returns [Error::ActiveSessions].
    pub fn deploy_config_file(&mut self, file: &str, version_key: &str) -> Result<bool> {
        self.runtime.deploy_config_file(file, version_key)
    }

    /// Returns the selectable schemes from the deployed configuration.
    ///
    /// An absent or empty native schema list yields an empty vector. Each
    /// entry owns its strings and can outlive this engine.
    /// Returns [Error::MissingCoreModule] if core has not been loaded.
    pub fn schemas(&self) -> Result<Vec<Schema>> {
        self.runtime.sessions.require_core()?;
        let mut schemas = SchemaList {
            engine: self,
            raw: RimeSchemaList::default(),
        };
        // SAFETY: the engine is initialized; the guard owns a fresh writable
        // output structure and will release any native allocation via Drop.
        if unsafe { rime_api_call!(self.api(), get_schema_list, &mut schemas.raw) } == 0 {
            return Ok(Vec::new());
        }
        schemas.to_owned_schemas()
    }

    /// Drains queued notifications. Process these after the native call returns.
    /// The queue keeps the latest 256 events and reports any discarded events.
    /// Events own their text and carry an optional session ID; the native
    /// handler only queues them and never runs application callbacks.
    pub fn take_notifications(&self) -> Notifications {
        self.runtime.take_notifications()
    }

    /// Performs a full deployment and returns the reported deployment result.
    pub fn full_deploy_and_wait(&mut self) -> DeployResult {
        match self.runtime.maintenance_and_wait(true) {
            Ok(MaintenanceOutcome::Completed(Some(result))) => result,
            _ => DeployResult::Failure,
        }
    }

    /// Performs an incremental maintenance check and waits if work starts.
    pub fn incremental_maintenance_and_wait(&mut self) -> Result<MaintenanceOutcome> {
        self.runtime.maintenance_and_wait(false)
    }
}

/// A selectable scheme in the engine's deployed configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Schema {
    /// Identifier to pass to [crate::Session::select_schema].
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
        unsafe { rime_api_call!(self.engine.api(), free_schema_list, &mut self.raw) };
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;

    use super::*;

    #[test]
    fn missing_api_is_reported_before_calling_native_functions() {
        assert!(matches!(
            validate_api(&RimeApi::default()),
            Err(Error::MissingApi("setup"))
        ));
    }

    #[test]
    fn custom_modules_distinguish_core_and_dictionary_support() {
        let mut traits = Traits::new();
        for (modules, core, dict) in [
            (&["core"], true, false),
            (&["dict"], false, true),
            (&["default"], true, true),
            (&["deployer"], true, true),
        ] {
            traits.set_modules(modules).unwrap();
            assert_eq!(traits.includes_builtin(b"core"), core);
            assert_eq!(traits.includes_builtin(b"dict"), dict);
        }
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
                read_path(engine.api().get_shared_data_dir_s.unwrap()),
                read_path(engine.api().get_user_data_dir_s.unwrap()),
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
}
