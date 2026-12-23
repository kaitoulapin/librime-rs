//! Read-only access to deployed configuration files and scheme definitions.

use std::cell::UnsafeCell;
use std::ffi::{CStr, CString};
use std::marker::PhantomData;

use librime_sys::{RimeApi, RimeConfig, RimeConfigIterator, RimeSessionId};

use crate::Engine;
use crate::errors::{Error, Result};
use crate::ffi::native_cstr;

/// Borrows a librime runtime initialized and managed by an external host.
///
/// Ordinary Rust applications should use [Engine] instead, which manages the
/// process-wide runtime, notifications and shutdown automatically.
#[derive(Clone, Copy)]
pub struct RuntimeRef<'a> {
    api: &'a RimeApi,
    _thread_bound: PhantomData<*mut ()>,
}

impl<'a> RuntimeRef<'a> {
    /// Creates a non-owning adapter for an existing native runtime.
    ///
    /// # Safety
    /// The caller must provide a complete, immutable API table and keep the
    /// librime runtime alive until every configuration handle is dropped.
    /// Calls must be serialized with all other host access, including
    /// maintenance and finalization. This adapter does not initialize or
    /// finalize the process-wide runtime.
    pub unsafe fn from_api(api: &'a RimeApi) -> Self {
        Self {
            api,
            _thread_bound: PhantomData,
        }
    }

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
        self.open(id, false)
    }

    /// Opens a deployed schema with a NUL-terminated ID.
    pub fn open_schema_cstr(self, id: &CStr) -> Result<Option<Config<'a>>> {
        self.open(id, true)
    }

    fn open(self, id: &CStr, schema: bool) -> Result<Option<Config<'a>>> {
        let open = if schema {
            self.api
                .schema_open
                .ok_or(Error::MissingApi("schema_open"))?
        } else {
            self.api
                .config_open
                .ok_or(Error::MissingApi("config_open"))?
        };
        let close = self
            .api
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
    pub fn property_into(self, id: RimeSessionId, name: &CStr, buffer: &mut [u8]) -> Result<bool> {
        let get = self
            .api
            .get_property
            .ok_or(Error::MissingApi("get_property"))?;
        if buffer.is_empty() {
            return Err(Error::EmptyNativeBuffer);
        }
        // SAFETY: the native function writes at most the supplied buffer size.
        // Librime validates the opaque session ID before accessing its context.
        Ok(unsafe { get(id, name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len()) } != 0)
    }

    /// Copies the full nonempty session property. Empty or absent values
    /// (including an expired session) return None, as in the native API.
    pub fn property(self, id: RimeSessionId, name: &str) -> Result<Option<String>> {
        let name = CString::new(name)?;
        let mut buffer = vec![0; 256];
        // Native get_property uses strncpy and does not report the length.
        // Retry only when no terminator fits; bound allocation explicitly.
        const MAX_SIZE: usize = 16 * 1024 * 1024;
        loop {
            if !self.property_into(id, &name, &mut buffer)? {
                return Ok(None);
            }
            if let Some(end) = buffer.iter().position(|&byte| byte == 0) {
                buffer.truncate(end);
                return String::from_utf8(buffer)
                    .map(Some)
                    .map_err(Error::InvalidPropertyUtf8);
            }
            if buffer.len() == MAX_SIZE {
                return Err(Error::PropertyTooLong);
            }
            buffer.resize((buffer.len() * 2).min(MAX_SIZE), 0);
        }
    }

    /// Sets a session property. The native setter is void; an expired session
    /// is ignored by librime. Both arguments must be free of interior NULs.
    pub fn set_property(self, id: RimeSessionId, name: &CStr, value: &CStr) -> Result<()> {
        let set = self
            .api
            .set_property
            .ok_or(Error::MissingApi("set_property"))?;
        // SAFETY: the strings are valid throughout the call; librime resolves
        // the session ID itself and copies the property into its context.
        unsafe { set(id, name.as_ptr(), value.as_ptr()) };
        Ok(())
    }
}

impl Engine {
    pub(crate) fn runtime_ref(&self) -> RuntimeRef<'_> {
        // SAFETY: Engine owns the validated native table and the exclusive
        // runtime guard, and the result cannot outlive the engine.
        unsafe { RuntimeRef::from_api(self.api()) }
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

    /// Temporarily exposes the native handle to an existing C integration.
    ///
    /// # Safety
    /// The caller may only read it during this Config's lifetime. Do not
    /// close, mutate, or retain it, or access it concurrently with Rust.
    pub unsafe fn as_raw(&self) -> *mut RimeConfig {
        self.raw()
    }

    /// Reads a Boolean, returning None for a missing or incompatible value.
    pub fn boolean(&self, key: &str) -> Result<Option<bool>> {
        self.boolean_cstr(&CString::new(key)?)
    }

    /// Reads a Boolean from a NUL-terminated configuration path.
    pub fn boolean_cstr(&self, key: &CStr) -> Result<Option<bool>> {
        let get = self
            .runtime
            .api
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
            .api
            .config_get_int
            .ok_or(Error::MissingApi("config_get_int"))?;
        let mut value = 0;
        // SAFETY: native handle, key and output are valid for the call.
        Ok((unsafe { get(self.raw(), key.as_ptr(), &mut value) } != 0).then_some(value))
    }

    /// Copies an entire scalar string. Missing or incompatible nodes return
    /// None; invalid UTF-8 is reported, not silently truncated or replaced.
    pub fn string(&self, key: &str) -> Result<Option<String>> {
        let key = CString::new(key)?;
        let get = self
            .runtime
            .api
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
            .api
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

    /// Copies map or list entries from a NUL-terminated path.
    pub fn entries_cstr(&self, key: &CStr, list: bool) -> Result<Option<Vec<ConfigEntry>>> {
        let Some(mut iter) = self.iterator(key, list)? else {
            return Ok(None);
        };
        let next = self
            .runtime
            .api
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

    fn iterator(&self, key: &CStr, list: bool) -> Result<Option<ConfigIterator>> {
        let begin = if list {
            self.runtime
                .api
                .config_begin_list
                .ok_or(Error::MissingApi("config_begin_list"))?
        } else {
            self.runtime
                .api
                .config_begin_map
                .ok_or(Error::MissingApi("config_begin_map"))?
        };
        let end = self
            .runtime
            .api
            .config_end
            .ok_or(Error::MissingApi("config_end"))?;
        let mut raw = RimeConfigIterator::default();
        // SAFETY: native config and key are live, and raw is fresh.
        if unsafe { begin(&mut raw, self.raw(), key.as_ptr()) } == 0 {
            return Ok(None);
        }
        Ok(Some(ConfigIterator { raw, end }))
    }
}

struct ConfigIterator {
    raw: RimeConfigIterator,
    end: unsafe extern "C" fn(*mut RimeConfigIterator),
}
impl Drop for ConfigIterator {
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
