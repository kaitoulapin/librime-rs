//! Read-only access to deployed configuration files and scheme definitions.

use std::cell::UnsafeCell;
use std::ffi::{CStr, CString};
use std::marker::PhantomData;

use crate::SessionId;
use librime_sys::{RimeApi, RimeConfig, RimeConfigIterator};

use crate::errors::{Error, Result};
use crate::ffi::native_cstr;
use crate::{Engine, RuntimeRef};

enum ConfigKind {
    Deployed,
    Schema,
    User,
}

impl<'a> RuntimeRef<'a> {
    /// Opens a deployed configuration by ID, e.g. "weasel" or "default".
    /// Returns None when librime cannot open it.
    pub fn open_config(self, id: &str) -> Result<Option<Config<'a>>> {
        self.open_config_cstr(&CString::new(id)?)
    }

    /// Opens a deployed scheme by ID. Returns None if it cannot be opened.
    pub fn open_schema(self, id: &str) -> Result<Option<Config<'a>>> {
        self.open_schema_cstr(&CString::new(id)?)
    }

    /// Opens a deployed config with a NUL-terminated ID.
    pub fn open_config_cstr(self, id: &CStr) -> Result<Option<Config<'a>>> {
        self.open(id, ConfigKind::Deployed)
    }

    /// Opens a deployed schema with a NUL-terminated ID.
    pub fn open_schema_cstr(self, id: &CStr) -> Result<Option<Config<'a>>> {
        self.open(id, ConfigKind::Schema)
    }

    /// Opens a read-only view of a user configuration such as `user` or
    /// `installation`. Pass a file stem without directory components.
    /// Returns `None` if librime cannot open a handle. A missing file can
    /// still yield an empty handle. Changes made by librime may be visible.
    pub fn open_user_config(self, id: &str) -> Result<Option<Config<'a>>> {
        if matches!(id, "" | "." | "..") || id.contains(['/', '\\', ':']) {
            return Err(Error::InvalidUserConfigId);
        }
        self.open(&CString::new(id)?, ConfigKind::User)
    }

    fn open(self, id: &CStr, kind: ConfigKind) -> Result<Option<Config<'a>>> {
        let (slot, name) = match kind {
            ConfigKind::Deployed => (self.api().config_open, "config_open"),
            ConfigKind::Schema => (self.api().schema_open, "schema_open"),
            ConfigKind::User => (self.api().user_config_open, "user_config_open"),
        };
        let open = slot.ok_or(Error::MissingApi(name))?;
        let close = self
            .api()
            .config_close
            .ok_or(Error::MissingApi("config_close"))?;
        let mut raw = RimeConfig::default();
        // SAFETY: the external host or Engine owns the live runtime. ID is
        // NUL-terminated, and raw is a fresh writable native handle.
        if unsafe { open(id.as_ptr(), &mut raw) } == 0 {
            return Ok(None);
        }
        Ok(Some(Config {
            runtime: self,
            raw: UnsafeCell::new(raw),
            close,
        }))
    }

    /// Reads a session property into the supplied nonempty buffer.
    ///
    /// This preserves the native bounded-copy contract: true means a nonempty
    /// property exists, not that it fits. When truncated, the buffer may not
    /// contain a NUL terminator. The caller may reserve a final zero byte by
    /// passing only the preceding part of its buffer.
    pub fn property_into(self, id: SessionId, name: &CStr, buffer: &mut [u8]) -> Result<bool> {
        let get = self
            .api()
            .get_property
            .ok_or(Error::MissingApi("get_property"))?;
        if buffer.is_empty() {
            return Err(Error::EmptyNativeBuffer);
        }
        // SAFETY: the native function writes at most the supplied buffer size.
        // Librime validates the opaque session ID before accessing its context.
        Ok(unsafe {
            get(
                self.native_id(id),
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        } != 0)
    }

    /// Copies the full nonempty session property. Empty or absent values
    /// (including an expired session) return None, as in the native API.
    pub fn property(self, id: SessionId, name: &str) -> Result<Option<String>> {
        let name = CString::new(name)?;
        crate::ffi::read_native_string(
            |buffer| self.property_into(id, &name, buffer),
            Error::PropertyTooLong,
            Error::InvalidPropertyUtf8,
        )
    }

    /// Sets a session property. The native setter is void; an expired session
    /// is ignored by librime. Both arguments must be free of interior NULs.
    pub fn set_property(self, id: SessionId, name: &CStr, value: &CStr) -> Result<()> {
        let set = self
            .api()
            .set_property
            .ok_or(Error::MissingApi("set_property"))?;
        // SAFETY: the strings are valid throughout the call; librime resolves
        // the session ID itself and copies the property into its context.
        unsafe { set(self.native_id(id), name.as_ptr(), value.as_ptr()) };
        Ok(())
    }
}

impl Engine {
    /// Opens a user-directory configuration by file stem. See
    /// [RuntimeRef::open_user_config] for missing-file and sharing behavior.
    pub fn open_user_config(&self, id: &str) -> Result<Option<Config<'_>>> {
        self.runtime_ref().open_user_config(id)
    }

    /// Opens a read-only deployed configuration file.
    pub fn open_config(&self, id: &str) -> Result<Option<Config<'_>>> {
        self.runtime_ref().open_config(id)
    }

    /// Opens a read-only deployed scheme configuration.
    pub fn open_schema(&self, id: &str) -> Result<Option<Config<'_>>> {
        self.runtime_ref().open_schema(id)
    }
}

/// Owns an open, read-only native configuration handle.
/// Its lifetime is bounded by the engine or external runtime that opened it.
///
/// ```compile_fail
/// fn cannot_release_owner(engine: rime_api::Engine) {
///     let config = engine.open_config("default").unwrap();
///     drop(engine);
///     drop(config);
/// }
/// ```
pub struct Config<'a> {
    runtime: RuntimeRef<'a>,
    raw: UnsafeCell<RimeConfig>,
    close: unsafe extern "C" fn(*mut RimeConfig) -> i32,
}

/// One map/list entry in the native traversal order. The path is the full
/// configuration path (including @index for list items), not a scalar value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigEntry {
    pub key: Option<String>,
    pub path: String,
}

impl Config<'_> {
    fn raw(&self) -> *mut RimeConfig {
        self.raw.get()
    }

    /// Reads a Boolean, returning None for a missing or incompatible value.
    pub fn boolean(&self, key: &str) -> Result<Option<bool>> {
        self.boolean_cstr(&CString::new(key)?)
    }

    /// Reads a Boolean from a NUL-terminated configuration path.
    pub fn boolean_cstr(&self, key: &CStr) -> Result<Option<bool>> {
        let get = self
            .runtime
            .api()
            .config_get_bool
            .ok_or(Error::MissingApi("config_get_bool"))?;
        let mut value = 0;
        // SAFETY: config stays open and key and output remain valid.
        Ok((unsafe { get(self.raw(), key.as_ptr(), &mut value) } != 0).then_some(value != 0))
    }

    /// Reads a signed 32-bit integer, returning None for missing or incompatible values.
    pub fn integer(&self, key: &str) -> Result<Option<i32>> {
        self.integer_cstr(&CString::new(key)?)
    }

    /// Reads an integer from a NUL-terminated configuration path.
    pub fn integer_cstr(&self, key: &CStr) -> Result<Option<i32>> {
        let get = self
            .runtime
            .api()
            .config_get_int
            .ok_or(Error::MissingApi("config_get_int"))?;
        let mut value = 0;
        // SAFETY: native handle, key and output are valid for the call.
        Ok((unsafe { get(self.raw(), key.as_ptr(), &mut value) } != 0).then_some(value))
    }

    /// Reads a double-precision number, returning None for missing or incompatible values.
    pub fn double(&self, key: &str) -> Result<Option<f64>> {
        self.double_cstr(&CString::new(key)?)
    }

    /// Reads a double-precision number from a NUL-terminated configuration path.
    pub fn double_cstr(&self, key: &CStr) -> Result<Option<f64>> {
        let get = self
            .runtime
            .api()
            .config_get_double
            .ok_or(Error::MissingApi("config_get_double"))?;
        let mut value = 0.0;
        // SAFETY: the open config, key and writable double live through the call.
        Ok((unsafe { get(self.raw(), key.as_ptr(), &mut value) } != 0).then_some(value))
    }

    /// Copies an entire scalar string. Missing or incompatible nodes return
    /// None; invalid UTF-8 is reported, not silently truncated or replaced.
    pub fn string(&self, key: &str) -> Result<Option<String>> {
        let key = CString::new(key)?;
        let get = self
            .runtime
            .api()
            .config_get_cstring
            .ok_or(Error::MissingApi("config_get_cstring"))?;
        // SAFETY: the native pointer is borrowed from the open configuration.
        // Copy it immediately, before invoking any other native operation.
        let value = unsafe { native_cstr(self, get(self.raw(), key.as_ptr())) };
        value
            .map(|v| {
                v.to_str()
                    .map(str::to_owned)
                    .map_err(Error::InvalidConfigUtf8)
            })
            .transpose()
    }

    /// Copies a scalar using librime's native bounded-buffer semantics.
    /// The result may be truncated and not NUL-terminated; use string() for
    /// the complete value. Missing/incompatible nodes return false.
    pub fn string_into(&self, key: &CStr, buffer: &mut [u8]) -> Result<bool> {
        let get = self
            .runtime
            .api()
            .config_get_string
            .ok_or(Error::MissingApi("config_get_string"))?;
        if buffer.is_empty() {
            return Err(Error::EmptyNativeBuffer);
        }
        // SAFETY: the buffer is writable for its entire length.
        Ok(unsafe {
            get(
                self.raw(),
                key.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        } != 0)
    }

    /// Returns the map's owned entries in native order, or None for a non-map.
    pub fn map_entries(&self, key: &str) -> Result<Option<Vec<ConfigEntry>>> {
        self.entries_cstr(&CString::new(key)?, false)
    }

    /// Returns the list's owned entries in native order, or None for a non-list.
    pub fn list_entries(&self, key: &str) -> Result<Option<Vec<ConfigEntry>>> {
        self.entries_cstr(&CString::new(key)?, true)
    }

    /// Tests whether the node is a map, including an empty map.
    pub fn is_map(&self, key: &str) -> Result<bool> {
        self.is_map_cstr(&CString::new(key)?)
    }

    /// Tests a map path without allocating the entry list.
    pub fn is_map_cstr(&self, key: &CStr) -> Result<bool> {
        Ok(self.iterator(key, false)?.is_some())
    }

    /// Tests whether the node is a list, including an empty list.
    pub fn is_list(&self, key: &str) -> Result<bool> {
        self.is_list_cstr(&CString::new(key)?)
    }

    /// Tests a list path without copying the entries.
    pub fn is_list_cstr(&self, key: &CStr) -> Result<bool> {
        Ok(self.iterator(key, true)?.is_some())
    }

    /// Counts list entries without copying them. An empty list returns
    /// `Some(0)`. Missing paths and other node types return `None`.
    pub fn list_size(&self, key: &str) -> Result<Option<usize>> {
        let key = CString::new(key)?;
        let size = self
            .runtime
            .api()
            .config_list_size
            .ok_or(Error::MissingApi("config_list_size"))?;
        // SAFETY: the open config and terminated key live through the call.
        let len = unsafe { size(self.raw(), key.as_ptr()) };
        // Native zero also covers missing paths and non-list nodes.
        Ok((len != 0 || self.is_list_cstr(&key)?).then_some(len))
    }

    /// Copies map or list entries from a NUL-terminated path.
    pub fn entries_cstr(&self, key: &CStr, list: bool) -> Result<Option<Vec<ConfigEntry>>> {
        let Some(mut iter) = self.iterator(key, list)? else {
            return Ok(None);
        };
        let next = self
            .runtime
            .api()
            .config_next
            .ok_or(Error::MissingApi("config_next"))?;
        let mut entries = Vec::new();
        // SAFETY: iter owns a successfully opened native iterator.
        while unsafe { next(&mut iter.raw) } != 0 {
            // SAFETY: both pointers are valid until the next iterator call.
            let (key, path) = unsafe {
                (
                    native_cstr(&iter, iter.raw.key),
                    native_cstr(&iter, iter.raw.path),
                )
            };
            let key = key
                .map(|v| {
                    v.to_str()
                        .map(str::to_owned)
                        .map_err(Error::InvalidConfigUtf8)
                })
                .transpose()?;
            let path = path
                .ok_or(Error::InvalidConfigEntryPath)?
                .to_str()
                .map_err(Error::InvalidConfigUtf8)?
                .to_owned();
            entries.push(ConfigEntry { key, path });
        }
        Ok(Some(entries))
    }

    fn iterator(&self, key: &CStr, list: bool) -> Result<Option<ConfigIterator<'_>>> {
        // SAFETY: self owns the open config for the entire iterator borrow.
        unsafe { ConfigIterator::begin(self, self.runtime.api(), self.raw(), key, list) }
    }
}

/// Owns the native iterator while borrowing the config or settings that owns
/// its backing container. Both iteration paths use the same guard.
pub(crate) struct ConfigIterator<'owner> {
    pub(crate) raw: RimeConfigIterator,
    end: unsafe extern "C" fn(*mut RimeConfigIterator),
    _owner: PhantomData<&'owner ()>,
}

impl<'owner> ConfigIterator<'owner> {
    /// SAFETY: raw must be the live native config borrowed from owner. Its
    /// contents must not change for the duration of the iterator.
    pub(crate) unsafe fn begin(
        _owner: &'owner impl Sized,
        api: &'owner RimeApi,
        config: *mut RimeConfig,
        key: &CStr,
        list: bool,
    ) -> Result<Option<Self>> {
        let begin = if list {
            api.config_begin_list
                .ok_or(Error::MissingApi("config_begin_list"))?
        } else {
            api.config_begin_map
                .ok_or(Error::MissingApi("config_begin_map"))?
        };
        let end = api.config_end.ok_or(Error::MissingApi("config_end"))?;
        let mut raw = RimeConfigIterator::default();
        // SAFETY: the caller guarantees the config is live and the iterator
        // output and NUL-terminated key are valid during this call.
        if unsafe { begin(&mut raw, config, key.as_ptr()) } == 0 {
            return Ok(None);
        }
        Ok(Some(Self {
            raw,
            end,
            _owner: PhantomData,
        }))
    }
}

impl Drop for ConfigIterator<'_> {
    fn drop(&mut self) {
        // SAFETY: successful begin transferred exactly one iterator to this guard.
        unsafe { (self.end)(&mut self.raw) };
    }
}
impl Drop for Config<'_> {
    fn drop(&mut self) {
        // SAFETY: successful open transferred exactly one handle to this guard.
        unsafe { (self.close)(self.raw()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_char;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CLOSED: AtomicUsize = AtomicUsize::new(0);
    static ENDED: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn open(_: *const c_char, _: *mut RimeConfig) -> i32 {
        1
    }
    unsafe extern "C" fn close(_: *mut RimeConfig) -> i32 {
        CLOSED.fetch_add(1, Ordering::Relaxed);
        1
    }
    unsafe extern "C" fn begin(
        _: *mut RimeConfigIterator,
        _: *mut RimeConfig,
        _: *const c_char,
    ) -> i32 {
        1
    }
    unsafe extern "C" fn next(_: *mut RimeConfigIterator) -> i32 {
        1
    }
    unsafe extern "C" fn end(_: *mut RimeConfigIterator) {
        ENDED.fetch_add(1, Ordering::Relaxed);
    }

    #[test]
    fn invalid_entry_releases_iterator_before_config() {
        let api = RimeApi {
            config_open: Some(open),
            config_close: Some(close),
            config_begin_map: Some(begin),
            config_next: Some(next),
            config_end: Some(end),
            ..RimeApi::default()
        };
        // SAFETY: the fake table and all called functions live throughout the
        // test and the fake config has no external runtime storage.
        let runtime = unsafe { RuntimeRef::from_api(&api) };
        assert!(matches!(
            runtime.open_user_config("user"),
            Err(Error::MissingApi("user_config_open"))
        ));
        let config = runtime.open_config("fixture").unwrap().unwrap();
        assert!(matches!(
            config.double("number"),
            Err(Error::MissingApi("config_get_double"))
        ));
        assert!(matches!(
            config.list_size("items"),
            Err(Error::MissingApi("config_list_size"))
        ));
        assert!(matches!(
            config.is_list("items"),
            Err(Error::MissingApi("config_begin_list"))
        ));
        // The fake iterator reports an entry with its required path missing.
        assert!(matches!(
            config.map_entries("map"),
            Err(Error::InvalidConfigEntryPath)
        ));
        assert_eq!(ENDED.load(Ordering::Relaxed), 1);
        assert_eq!(CLOSED.load(Ordering::Relaxed), 0);
        drop(config);
        assert_eq!(CLOSED.load(Ordering::Relaxed), 1);
    }
}
