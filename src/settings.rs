use std::cell::UnsafeCell;
use std::collections::HashSet;
use std::ffi::{CStr, CString, c_char};
use std::marker::PhantomData;
use std::mem::{offset_of, size_of};
use std::path::PathBuf;
use std::ptr::{NonNull, addr_of, null_mut};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use librime_sys::{
    RimeConfig, RimeCustomSettings, RimeLeversApi, RimeSchemaList, RimeSchemaListItem,
    RimeSwitcherSettings,
};

use crate::Deployer;
use crate::config::ConfigIterator;
use crate::engine::Schema;
use crate::errors::{Error, Result};
use crate::levers::{covers, levers_prefix};

type Destroy = unsafe extern "C" fn(*mut RimeCustomSettings);

/// Installed schemes and enabled scheme IDs in switcher order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaSelection {
    pub available: Vec<Schema>,
    pub enabled: Vec<String>,
}

/// Metadata from an installed scheme's source configuration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaDetails {
    /// Identifier and display name.
    pub schema: Schema,
    /// Author text; librime separates multiple authors with newlines.
    pub author: Option<String>,
    /// Scheme introduction, including any original line breaks.
    pub description: Option<String>,
}

/// A scheme source discovered by the switcher, independent of its native list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaSource {
    /// Identifier and display name.
    pub schema: Schema,
    /// The source's `schema/version`, if nonempty.
    pub version: Option<String>,
    /// Path to the source YAML file, if reported by librime.
    pub file_path: Option<PathBuf>,
}

/// A read-only snapshot of the installed schemes and switcher settings.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SwitcherDetails {
    /// Schemes discovered in the shared and user data directories.
    pub available: Vec<SchemaDetails>,
    /// Enabled scheme IDs in switcher order.
    pub enabled: Vec<String>,
    /// Display-formatted shortcuts, or None if no shortcuts are configured.
    pub hotkeys: Option<String>,
}

/// Owns a loaded customization file while exclusively borrowing its deployer.
///
/// Changes are only written by [Self::save]. Reading the configuration
/// queries the deployed base, not mutations buffered for the next deployment.
pub struct UserSettings<'d> {
    runtime: &'d mut Deployer,
    api: *const RimeLeversApi,
    raw: NonNull<RimeCustomSettings>,
    destroy: Destroy,
    custom_path: Option<PathBuf>,
}

// Read one slot, not a reference to the entire versioned ABI table.
macro_rules! slot {
    ($api:expr, $slot:ident) => {{
        let api: *const RimeLeversApi = $api;
        // SAFETY: levers_prefix validated the header and the deployer is live.
        let bytes = unsafe { addr_of!((*api).data_size).read() };
        // All slots are nullable C function pointers. Check the whole slot
        // before projecting its address, even on an older, shorter table.
        let end = offset_of!(RimeLeversApi, $slot) + size_of::<unsafe extern "C" fn()>();
        if !covers(bytes, end) {
            return Err(Error::IncompatibleLeversApi);
        }
        // SAFETY: the advertised table includes this function pointer.
        unsafe { addr_of!((*api).$slot).read() }
            .ok_or(Error::MissingApi(concat!("levers.", stringify!($slot))))?
    }};
}

impl Deployer {
    /// Lists scheme sources in native discovery order, including disabled
    /// schemes. Paths identify source files, which can differ from the
    /// compiled files. See [crate::DataDirectories] for path encoding.
    pub fn schema_sources(&mut self) -> Result<Vec<SchemaSource>> {
        let settings = UserSettings::load(self, "default", None)?;
        let version = slot!(settings.api, get_schema_version);
        let file_path = slot!(settings.api, get_schema_file_path);
        settings.read_schema_list(true, |entry| {
            let info = NonNull::new(entry.reserved.cast::<librime_sys::RimeSchemaInfo>())
                .ok_or(Error::InvalidSchemaList)?;
            let schema = copy_schema(entry)?;
            // SAFETY: available entries borrow SchemaInfo from the live switcher.
            let version_ptr = unsafe { version(info.as_ptr()) };
            // SAFETY: the optional version is terminated and copied immediately.
            let version = unsafe { copy_text(version_ptr) }?;
            // SAFETY: the list and switcher still own the same SchemaInfo.
            let path_ptr = unsafe { file_path(info.as_ptr()) };
            // SAFETY: the nullable path is terminated and borrowed from settings.
            let file_path = unsafe { crate::ffi::native_cstr(&settings, path_ptr) }
                .map(|path| crate::ffi::native_path(path, "get_schema_file_path"))
                .transpose()?;
            Ok(SchemaSource {
                schema,
                version,
                file_path,
            })
        })
    }

    /// Reads the scheme catalog and the effective, deployed switcher order.
    pub fn switcher_schemas(&mut self) -> Result<SchemaSelection> {
        let settings = UserSettings::load(self, "default", None)?;
        let available = settings.schema_list(true)?;
        let enabled = settings
            .schema_list(false)?
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        Ok(SchemaSelection { available, enabled })
    }

    /// Copies scheme metadata, enabled IDs and configured switcher shortcuts.
    ///
    /// This does not change settings. All returned strings are owned and remain
    /// valid after the deployer is dropped.
    pub fn switcher_details(&mut self) -> Result<SwitcherDetails> {
        let settings = UserSettings::load(self, "default", None)?;
        let author = slot!(settings.api, get_schema_author);
        let description = slot!(settings.api, get_schema_description);
        let hotkeys = slot!(settings.api, get_hotkeys);
        let available = settings.read_schema_list(true, |entry| {
            let schema = copy_schema(entry)?;
            let info = entry.reserved.cast();
            if entry.reserved.is_null() {
                return Err(Error::InvalidSchemaList);
            }
            // SAFETY: available entries carry a SchemaInfo borrowed from the
            // live switcher settings; copy the strings before dropping either.
            let author = unsafe { copy_text(author(info)) }?;
            // SAFETY: the same live SchemaInfo owns this optional string.
            let description = unsafe { copy_text(description(info)) }?;
            Ok(SchemaDetails {
                schema,
                author,
                description,
            })
        })?;
        let enabled = settings
            .schema_list(false)?
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        // SAFETY: the handle is the live switcher subtype, and the optional
        // borrowed hotkey string is copied immediately.
        let hotkeys = unsafe { copy_text(hotkeys(settings.raw.as_ptr().cast())) }?;
        Ok(SwitcherDetails {
            available,
            enabled,
            hotkeys,
        })
    }

    /// Saves the exact enabled scheme list, in the supplied order.
    ///
    /// Deploy the workspace after saving. An empty list, unknown ID, or
    /// duplicate is rejected without writing the configuration.
    /// The native save has the same limitations as [UserSettings::save].
    pub fn save_switcher_schemas(&mut self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Err(Error::InvalidSchemaSelection(
                "select at least one scheme".into(),
            ));
        }
        let count = i32::try_from(ids.len())
            .map_err(|_| Error::InvalidSchemaSelection("too many schemes".into()))?;
        let mut settings = UserSettings::load(self, "default", None)?;
        let available: HashSet<_> = settings
            .schema_list(true)?
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        let mut unique = HashSet::new();
        for id in ids {
            if !available.contains(id) {
                return Err(Error::InvalidSchemaSelection(format!(
                    "unknown scheme {id:?}"
                )));
            }
            if !unique.insert(id) {
                return Err(Error::InvalidSchemaSelection(format!(
                    "duplicate scheme {id:?}"
                )));
            }
        }
        let values = ids
            .iter()
            .map(|id| CString::new(id.as_str()))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut pointers = values.iter().map(|id| id.as_ptr()).collect::<Vec<_>>();
        let select = slot!(settings.api, select_schemas);
        // SAFETY: this handle is the switcher subtype; each pointer is a
        // live NUL-terminated ID for the synchronous call.
        if unsafe { select(settings.raw.as_ptr().cast(), pointers.as_mut_ptr(), count) } == 0 {
            return Err(Error::SettingsOperation("select schemes"));
        }
        settings.save()
    }

    /// Opens a customization such as "weasel" and keeps its native storage alive.
    pub fn user_settings(&mut self, config_id: &str, generator: &str) -> Result<UserSettings<'_>> {
        UserSettings::load(self, config_id, Some(generator))
    }
}

impl<'d> UserSettings<'d> {
    fn load(runtime: &'d mut Deployer, id: &str, generator: Option<&str>) -> Result<Self> {
        // A config ID is a file stem, not a user-supplied path.
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(Error::SettingsOperation("validate configuration ID"));
        }
        // Native load reports false if there is no custom file yet. Accept
        // first-run only when we know the file is absent; don't overwrite an
        // existing malformed or unreadable file.
        let custom_path = runtime
            .settings_user_dir()
            .map(|dir| dir.join(format!("{id}.custom.yaml")));
        let first_run = custom_path
            .as_ref()
            .map(std::fs::symlink_metadata)
            .is_some_and(|result| {
                result.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            });
        let api = levers_prefix(runtime.settings_rime_api(), size_of::<std::ffi::c_int>())?;
        let destroy = slot!(api, custom_settings_destroy);
        let load = slot!(api, load_settings);
        let raw = if let Some(generator) = generator {
            let init = slot!(api, custom_settings_init);
            let id = CString::new(id)?;
            let generator = CString::new(generator)?;
            // SAFETY: both NUL-terminated strings live through the call and
            // librime copies them into the initialized settings object.
            unsafe { init(id.as_ptr(), generator.as_ptr()) }
        } else {
            let init = slot!(api, switcher_settings_init);
            // SAFETY: librime's switcher handle derives from CustomSettings
            // and the same destruction and load functions accept it.
            unsafe { init().cast() }
        };
        let raw = NonNull::new(raw).ok_or(Error::SettingsOperation("create settings"))?;
        let settings = Self {
            runtime,
            api,
            raw,
            destroy,
            custom_path,
        };
        // SAFETY: settings now owns the initialized handle, even on load failure.
        if unsafe { load(settings.raw.as_ptr()) } == 0 && !first_run {
            return Err(Error::SettingsOperation("load existing customization"));
        }
        Ok(settings)
    }

    fn schema_list(&self, available: bool) -> Result<Vec<Schema>> {
        self.read_schema_list(available, copy_schema)
    }

    fn read_schema_list<T>(
        &self,
        available: bool,
        read: impl FnMut(&RimeSchemaListItem) -> Result<T>,
    ) -> Result<Vec<T>> {
        let list = if available {
            slot!(self.api, get_available_schema_list)
        } else {
            slot!(self.api, get_selected_schema_list)
        };
        let destroy = slot!(self.api, schema_list_destroy);
        let mut result = SchemaArray::new(self, destroy);
        let handle: *mut RimeSwitcherSettings = self.raw.as_ptr().cast();
        // SAFETY: private callers use only the switcher subtype; the guard
        // owns the native array and keeps its source settings alive.
        if unsafe { list(handle, &raw mut result.raw) } == 0 || result.raw.size == 0 {
            return Ok(Vec::new());
        }
        let len = result.raw.size;
        if result.raw.list.is_null()
            || !result.raw.list.is_aligned()
            || len > isize::MAX as usize / size_of::<RimeSchemaListItem>()
        {
            return Err(Error::InvalidSchemaList);
        }
        // SAFETY: the initialized list is readable for len entries while
        // result and the settings (which own the referenced strings) live.
        let entries = unsafe { std::slice::from_raw_parts(result.raw.list, len) };
        entries.iter().map(read).collect()
    }

    fn config(&self) -> Result<BorrowedConfig<'_>> {
        let config = slot!(self.api, settings_get_config);
        let mut value = RimeConfig { ptr: null_mut() };
        // SAFETY: the result is borrowed from the live settings handle. The
        // private caller never closes it or exposes the native pointer.
        if unsafe { config(self.raw.as_ptr(), &raw mut value) } == 0 || value.ptr.is_null() {
            return Err(Error::SettingsOperation("read deployed configuration"));
        }
        Ok(BorrowedConfig {
            raw: value,
            _owner: PhantomData,
        })
    }

    /// Reads a deployed Boolean. Missing or incompatible values return `None`.
    pub fn boolean(&self, key: &str) -> Result<Option<bool>> {
        let key = CString::new(key)?;
        let mut config = self.config()?;
        let get = self
            .runtime
            .settings_rime_api()
            .config_get_bool
            .ok_or(Error::MissingApi("config_get_bool"))?;
        let mut value = 0;
        // SAFETY: the borrowed config, key and native Bool output live through the call.
        let found = unsafe { get(&raw mut config.raw, key.as_ptr(), &mut value) };
        Ok((found != 0).then_some(value != 0))
    }

    /// Reads a deployed signed 32-bit integer. Missing or incompatible values return `None`.
    pub fn integer(&self, key: &str) -> Result<Option<i32>> {
        let key = CString::new(key)?;
        let mut config = self.config()?;
        let get = self
            .runtime
            .settings_rime_api()
            .config_get_int
            .ok_or(Error::MissingApi("config_get_int"))?;
        let mut value = 0;
        // SAFETY: the borrowed config, key and integer output live through the call.
        let found = unsafe { get(&raw mut config.raw, key.as_ptr(), &mut value) };
        Ok((found != 0).then_some(value))
    }

    /// Reads a deployed double-precision number. Missing or incompatible values return `None`.
    pub fn double(&self, key: &str) -> Result<Option<f64>> {
        let key = CString::new(key)?;
        let mut config = self.config()?;
        let get = self
            .runtime
            .settings_rime_api()
            .config_get_double
            .ok_or(Error::MissingApi("config_get_double"))?;
        let mut value = 0.0;
        // SAFETY: the borrowed config, key and double output live through the call.
        let found = unsafe { get(&raw mut config.raw, key.as_ptr(), &mut value) };
        Ok((found != 0).then_some(value))
    }

    /// Reads and copies a string from the deployed configuration.
    pub fn string(&self, key: &str) -> Result<Option<String>> {
        let key = CString::new(key)?;
        let mut config = self.config()?;
        let get = self
            .runtime
            .settings_rime_api()
            .config_get_cstring
            .ok_or(Error::MissingApi("config_get_cstring"))?;
        // SAFETY: the borrowed config and key remain live while the result is copied.
        unsafe { copy_text(get(&raw mut config.raw, key.as_ptr())) }
    }

    /// Copies the immediate keys in a deployed configuration map.
    pub fn map_keys(&self, key: &str) -> Result<Vec<String>> {
        let key = CString::new(key)?;
        let mut config = self.config()?;
        let api = self.runtime.settings_rime_api();
        let next = api.config_next.ok_or(Error::MissingApi("config_next"))?;
        // SAFETY: the config is borrowed from self and is kept alive for
        // the whole iterator. The settings cannot be mutated while borrowed.
        let Some(mut iter) =
            (unsafe { ConfigIterator::begin(self, api, &raw mut config.raw, &key, false) })?
        else {
            return Ok(Vec::new());
        };
        let mut keys = Vec::new();
        // SAFETY: this is the live iterator initialized by begin.
        while unsafe { next(&raw mut iter.raw) } != 0 {
            // SAFETY: the current key stays live until the next iteration.
            if let Some(key) = unsafe { copy_text(iter.raw.key) }? {
                keys.push(key);
            }
        }
        Ok(keys)
    }

    /// Returns whether librime has staged changes since loading or saving.
    /// Setting a key to its existing value can still mark it as modified.
    pub fn is_modified(&self) -> Result<bool> {
        let modified = slot!(self.api, settings_is_modified);
        // SAFETY: the settings handle is live for this synchronous query.
        Ok(unsafe { modified(self.raw.as_ptr()) } != 0)
    }

    /// Stages a Boolean patch. Call [Self::save] to persist it.
    pub fn set_boolean(&mut self, key: &str, value: bool) -> Result<()> {
        let key = CString::new(key)?;
        let set = slot!(self.api, customize_bool);
        // SAFETY: the live handle and terminated key outlive the call. Bool uses the int ABI.
        if unsafe { set(self.raw.as_ptr(), key.as_ptr(), value.into()) } == 0 {
            return Err(Error::SettingsOperation("stage a Boolean customization"));
        }
        Ok(())
    }

    /// Stages a signed 32-bit integer patch. Call [Self::save] to persist it.
    pub fn set_integer(&mut self, key: &str, value: i32) -> Result<()> {
        let key = CString::new(key)?;
        let set = slot!(self.api, customize_int);
        // SAFETY: the live handle and terminated key outlive the call.
        if unsafe { set(self.raw.as_ptr(), key.as_ptr(), value) } == 0 {
            return Err(Error::SettingsOperation("stage an integer customization"));
        }
        Ok(())
    }

    /// Stages a double-precision patch. Call [Self::save] to persist it.
    pub fn set_double(&mut self, key: &str, value: f64) -> Result<()> {
        let key = CString::new(key)?;
        let set = slot!(self.api, customize_double);
        // SAFETY: the live handle and terminated key outlive the call.
        if unsafe { set(self.raw.as_ptr(), key.as_ptr(), value) } == 0 {
            return Err(Error::SettingsOperation("stage a double customization"));
        }
        Ok(())
    }

    /// Stages a string patch. Call [Self::save] to persist it.
    pub fn set_string(&mut self, key: &str, value: &str) -> Result<()> {
        let key = CString::new(key)?;
        let value = CString::new(value)?;
        let set = slot!(self.api, customize_string);
        // SAFETY: the live handle and both NUL-terminated strings last until return.
        if unsafe { set(self.raw.as_ptr(), key.as_ptr(), value.as_ptr()) } == 0 {
            return Err(Error::SettingsOperation("stage a string customization"));
        }
        Ok(())
    }

    /// Copies the literal top-level keys of the persisted customization patch.
    ///
    /// Unlike map_keys, this reads the saved patch rather than its deployed
    /// result. Slash-delimited patch keys are returned verbatim. Staged changes
    /// are not included until saved.
    pub fn customization_keys(&self) -> Result<Vec<String>> {
        let path = self
            .custom_path
            .as_ref()
            .ok_or(Error::SettingsOperation("locate customization"))?;
        let yaml = match std::fs::read_to_string(path) {
            Ok(yaml) => CString::new(yaml)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(Error::SettingsOperation("read existing customization")),
        };
        let api = self.runtime.settings_rime_api();
        let init = api.config_init.ok_or(Error::MissingApi("config_init"))?;
        let load = api
            .config_load_string
            .ok_or(Error::MissingApi("config_load_string"))?;
        let close = api.config_close.ok_or(Error::MissingApi("config_close"))?;
        let next = api.config_next.ok_or(Error::MissingApi("config_next"))?;
        let mut raw = RimeConfig::default();
        // SAFETY: raw is a fresh writable config handle. The close operation was
        // resolved before initialization.
        if unsafe { init(&raw mut raw) } == 0 {
            return Err(Error::SettingsOperation("initialize customization reader"));
        }
        let owner = OwnedConfig {
            raw: UnsafeCell::new(raw),
            close,
        };
        // SAFETY: owner holds the live native config and yaml is NUL-terminated.
        if unsafe { load(owner.raw.get(), yaml.as_ptr()) } == 0 {
            return Err(Error::SettingsOperation("parse existing customization"));
        }
        // SAFETY: owner keeps the privately owned config live and unmodified
        // while this iterator is used. It is dropped after the iterator.
        let Some(mut iter) =
            (unsafe { ConfigIterator::begin(&owner, api, owner.raw.get(), c"patch", false) })?
        else {
            return Ok(Vec::new());
        };
        let mut keys = Vec::new();
        // SAFETY: begin initialized the live iterator.
        while unsafe { next(&raw mut iter.raw) } != 0 {
            // SAFETY: copy the current borrowed key before advancing.
            if let Some(key) = unsafe { copy_text(iter.raw.key) }? {
                keys.push(key);
            }
        }
        Ok(keys)
    }

    /// Removes a literal patch entry when saved, restoring the inherited value.
    /// This does not set the effective configuration node to YAML null.
    /// Returns [Error::IncompatibleLeversApi] if the native table predates
    /// `customize_item`. Earlier settings operations remain available.
    pub fn remove_customization(&mut self, key: &str) -> Result<()> {
        let key = CString::new(key)?;
        let customize = slot!(self.api, customize_item);
        // SAFETY: the live settings and NUL-terminated key remain valid during
        // the call. A null RimeConfig requests an empty native patch item,
        // which librime's config writer omits from the persisted map.
        if unsafe { customize(self.raw.as_ptr(), key.as_ptr(), null_mut()) } == 0 {
            return Err(Error::SettingsOperation("remove customization"));
        }
        Ok(())
    }

    /// Writes staged changes. Deploy the profile afterward to make them effective.
    /// Saving without changes can fail. Use [Self::is_modified] to check first.
    ///
    /// This reports the native save result. In librime 1.19.0-xbuild.2 a
    /// failed file write can still report success and clear the modified flag.
    /// Verify the saved file before discarding important changes.
    pub fn save(&mut self) -> Result<()> {
        let save = slot!(self.api, save_settings);
        // librime stores build dependency timestamps as whole seconds. If
        // successive writes land in the same tick it may reuse stale output.
        // Wait only on a same-second rewrite rather than backdating the file.
        if let Some(path) = &self.custom_path
            && let Ok(previous) = std::fs::metadata(path).and_then(|meta| meta.modified())
            && let (Ok(previous), Ok(now)) = (
                previous.duration_since(UNIX_EPOCH),
                SystemTime::now().duration_since(UNIX_EPOCH),
            )
            && previous.as_secs() == now.as_secs()
        {
            std::thread::sleep(Duration::from_nanos(
                1_000_000_000 - u64::from(now.subsec_nanos()),
            ));
        }
        // SAFETY: this is the live CustomSettings handle owned by self.
        if unsafe { save(self.raw.as_ptr()) } == 0 {
            return Err(Error::SettingsOperation("save customization"));
        }
        Ok(())
    }
}

impl Drop for UserSettings<'_> {
    fn drop(&mut self) {
        // SAFETY: this guard uniquely owns the live handle and releases it once.
        unsafe { (self.destroy)(self.raw.as_ptr()) };
    }
}

// A separately initialized configuration owns independent native storage.
struct OwnedConfig {
    raw: UnsafeCell<RimeConfig>,
    close: unsafe extern "C" fn(*mut RimeConfig) -> i32,
}

impl Drop for OwnedConfig {
    fn drop(&mut self) {
        // SAFETY: initialization transferred one live config to this guard.
        unsafe { (self.close)(self.raw.get()) };
    }
}

// A settings configuration is borrowed, not owned: calling config_close
// on it would destroy storage still owned by CustomSettings.
struct BorrowedConfig<'settings> {
    raw: RimeConfig,
    _owner: PhantomData<&'settings ()>,
}

struct SchemaArray<'settings> {
    raw: RimeSchemaList,
    destroy: unsafe extern "C" fn(*mut RimeSchemaList),
    _owner: PhantomData<&'settings ()>,
}

impl<'settings> SchemaArray<'settings> {
    fn new(
        _owner: &'settings UserSettings<'_>,
        destroy: unsafe extern "C" fn(*mut RimeSchemaList),
    ) -> Self {
        Self {
            raw: RimeSchemaList::default(),
            destroy,
            _owner: PhantomData,
        }
    }
}

impl Drop for SchemaArray<'_> {
    fn drop(&mut self) {
        // SAFETY: the guard owns the list's storage; the native destructor also
        // accepts an empty list, and does not free its borrowed strings.
        unsafe { (self.destroy)(&raw mut self.raw) };
    }
}

fn copy_schema(entry: &RimeSchemaListItem) -> Result<Schema> {
    // SAFETY: callers only pass entries borrowed from an initialized native
    // list while its source settings live. Copy strings before returning.
    let id = unsafe { copy_text(entry.schema_id) }?.ok_or(Error::InvalidSchemaList)?;
    // SAFETY: selected entries may omit a name; copy_text handles null.
    let name = unsafe { copy_text(entry.name) }?.unwrap_or_default();
    Ok(Schema { id, name })
}

unsafe fn copy_text(ptr: *const c_char) -> Result<Option<String>> {
    if ptr.is_null() {
        return Ok(None);
    }
    // SAFETY: callers supply a valid NUL-terminated result with live storage.
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .map(|text| Some(text.to_owned()))
        .map_err(Error::InvalidSettingsUtf8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_require_the_entire_requested_slot() {
        fn check_removal(api: &RimeLeversApi) -> Result<()> {
            let _ = slot!(api, customize_item);
            Ok(())
        }

        let mut api = RimeLeversApi::default();
        let header = size_of_val(&api.data_size);
        let start = offset_of!(RimeLeversApi, customize_item);
        let end = start + size_of_val(&api.customize_item);
        for size in [start, end - 1] {
            api.data_size = (size - header) as i32;
            assert!(matches!(
                check_removal(&api),
                Err(Error::IncompatibleLeversApi)
            ));
        }
        api.data_size = (end - header) as i32;
        assert!(matches!(
            check_removal(&api),
            Err(Error::MissingApi("levers.customize_item"))
        ));
    }
}
