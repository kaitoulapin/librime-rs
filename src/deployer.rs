use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::MutexGuard;

use librime_sys::RimeApi;

use crate::Traits;
use crate::engine::{load_api, lock_runtime};
use crate::errors::{Error, Result};
use crate::ffi::rime_api_call;

/// Owns librime's headless deployment lifecycle, without starting its input service.
///
/// A deployer and an [Engine](crate::Engine) cannot coexist in the same
/// process. Do not initialize or finalize librime through sys bindings
/// while either Rust owner is live.
#[derive(Debug)]
pub struct Deployer {
    api: &'static RimeApi,
    _traits: Traits,
    _exclusive: MutexGuard<'static, ()>,
}

impl Deployer {
    /// Applies the paths and metadata from the traits and loads librime's
    /// built-in deployer modules. A custom list from [Traits::set_modules]
    /// does not override this headless module set.
    pub fn new(mut traits: Traits) -> Result<Self> {
        let exclusive = lock_runtime()?;
        let api = load_api(&exclusive)?;
        for (name, present) in [
            ("setup", api.setup.is_some()),
            ("deployer_initialize", api.deployer_initialize.is_some()),
            ("finalize", api.finalize.is_some()),
            ("find_module", api.find_module.is_some()),
            ("run_task", api.run_task.is_some()),
        ] {
            if !present {
                return Err(Error::MissingApi(name));
            }
        }
        // SAFETY: the runtime lock excludes other owners. The checked setup
        // receives live traits, and null selects the built-in deployer modules.
        unsafe {
            rime_api_call!(api, setup, &raw mut traits.inner);
            rime_api_call!(api, deployer_initialize, null_mut());
        }
        Ok(Self {
            api,
            _traits: traits,
            _exclusive: exclusive,
        })
    }

    /// Runs librime's installation metadata update without deploying schemes.
    ///
    /// Returns the native task status. This operation can update files in the
    /// user directory.
    pub fn update_installation(&mut self) -> bool {
        // SAFETY: the headless runtime is live and run_task was validated.
        unsafe { rime_api_call!(self.api, run_task, c"installation_update".as_ptr()) != 0 }
    }

    /// Synchronously deploys the workspace and prepares the selected schemes.
    ///
    /// Returns librime's success status. The operation can update the user
    /// directory and staging directory. The input service should not be using
    /// the same workspace while deployment runs.
    pub fn deploy_workspace(&mut self) -> Result<bool> {
        let deploy = self.api.deploy.ok_or(Error::MissingApi("deploy"))?;
        // SAFETY: the process-wide headless deployer is live and exclusive.
        Ok(unsafe { deploy() } != 0)
    }

    /// Synchronously builds all `*.schema.yaml` files in the shared data directory,
    /// including schemes outside the enabled list. This can write compiled
    /// schemes and dictionaries. A false result may leave some schemes built.
    pub fn prebuild_all_schemas(&mut self) -> Result<bool> {
        let prebuild = self.api.prebuild.ok_or(Error::MissingApi("prebuild"))?;
        // SAFETY: the headless deployer is live and exclusively borrowed.
        Ok(unsafe { prebuild() } != 0)
    }

    /// Synchronously deploys one scheme and prepares its dictionary if needed.
    ///
    /// Pass the UTF-8 path to a source `.schema.yaml` file in the configured
    /// data directories. librime reads the scheme ID from that file and
    /// resolves the resource by ID. Returns false if the native task fails,
    /// including when the file is missing. An interior NUL returns an error.
    pub fn deploy_schema(&mut self, schema_file: &str) -> Result<bool> {
        let deploy = self
            .api
            .deploy_schema
            .ok_or(Error::MissingApi("deploy_schema"))?;
        let file = CString::new(schema_file)?;
        // SAFETY: the exclusive deployer and terminated path live through the call.
        Ok(unsafe { deploy(file.as_ptr()) } != 0)
    }

    /// Synchronously deploys a configuration file by its resource name.
    ///
    /// The version key, often "config_version", is passed to librime to check
    /// whether the source configuration is newer. Returns the native status.
    pub fn deploy_config_file(&mut self, file: &str, version_key: &str) -> Result<bool> {
        let deploy = self
            .api
            .deploy_config_file
            .ok_or(Error::MissingApi("deploy_config_file"))?;
        let file = CString::new(file)?;
        let key = CString::new(version_key)?;
        // SAFETY: the process-wide headless deployer is live and both C
        // strings remain valid for the synchronous call.
        Ok(unsafe { deploy(file.as_ptr(), key.as_ptr()) } != 0)
    }

    /// Starts native user-data synchronization and waits for its maintenance worker.
    ///
    /// The worker can merge dictionaries from the configured sync directory,
    /// write snapshots, and back up configuration files. Close other users of
    /// this profile before calling. Even after waiting, `true` only confirms
    /// that librime accepted the operation; the native join has no task result.
    pub fn sync_user_data(&mut self) -> Result<bool> {
        let sync = self
            .api
            .sync_user_data
            .ok_or(Error::MissingApi("sync_user_data"))?;
        let join = self
            .api
            .join_maintenance_thread
            .ok_or(Error::MissingApi("join_maintenance_thread"))?;
        // SAFETY: this exclusive headless runtime is live; both functions were
        // checked before starting work, and the worker is joined before return.
        unsafe {
            if sync() == 0 {
                return Ok(false);
            }
            join();
        }
        Ok(true)
    }

    /// Backs up a named user dictionary and returns the snapshot path.
    ///
    /// Call [Self::update_installation] first to load the profile's configured
    /// sync directory and installation ID. The dictionary must not be open in
    /// another process. If its user ID differs from the current installation,
    /// librime can update the source database's metadata before backing it up.
    /// This may replace an existing snapshot.
    pub fn backup_user_dictionary(&mut self, name: &str) -> Result<PathBuf> {
        validate_dictionary_name(name)?;
        let path = self
            .user_sync_directory()?
            .join(format!("{name}.userdb.txt"));
        crate::levers::backup_user_dictionary(self.api, name)?;
        Ok(path)
    }

    /// Merges a trusted librime snapshot into the dictionary named in the file.
    ///
    /// This can create or modify a dictionary in the user directory. Close
    /// other users of that directory first. Use a snapshot made by librime
    /// from a source you trust, not an arbitrary downloaded file.
    pub fn restore_user_dictionary(&mut self, snapshot: impl AsRef<Path>) -> Result<()> {
        crate::levers::restore_user_dictionary(self.api, snapshot.as_ref())
    }

    /// Exports a dictionary to a UTF-8 text table and returns the entry count.
    ///
    /// The destination can be overwritten. Close the dictionary in other
    /// processes first. A native result of zero is a successful empty export.
    pub fn export_user_dictionary(&mut self, name: &str, file: impl AsRef<Path>) -> Result<usize> {
        validate_dictionary_name(name)?;
        crate::levers::export_user_dictionary(self.api, name, file.as_ref())
    }

    /// Imports a UTF-8 text table into a dictionary and returns the entry count.
    ///
    /// This uses librime's native merge rules and can create or modify a
    /// dictionary. Close other users of the dictionary first. A zero native
    /// count means no entries were imported; it does not prove the file
    /// contained valid rows.
    pub fn import_user_dictionary(&mut self, name: &str, file: impl AsRef<Path>) -> Result<usize> {
        validate_dictionary_name(name)?;
        crate::levers::import_user_dictionary(self.api, name, file.as_ref())
    }

    pub(crate) fn settings_user_dir(&self) -> Option<&Path> {
        self._traits.settings_user_dir()
    }

    pub(crate) fn settings_rime_api(&self) -> &RimeApi {
        self.api
    }

    /// Returns the sync directory for this installation without creating it.
    ///
    /// Call [Self::update_installation] first to load the configured sync
    /// directory and installation ID. An empty, truncated or non-UTF-8 path
    /// returns an error.
    pub fn user_sync_directory(&self) -> Result<PathBuf> {
        let get_dir = self
            .api
            .get_user_data_sync_dir
            .ok_or(Error::MissingApi("get_user_data_sync_dir"))?;
        // The native strncpy-style getter can omit the NUL on truncation.
        // Retry with a larger buffer and cap at the Windows extended path
        // limit in UTF-8 bytes (plus terminator).
        for size in [1024, 4096, 16_384, 131_072] {
            let mut buf = vec![0; size];
            // SAFETY: the deployer is live and the buffer is writable for
            // exactly the size supplied to the native getter.
            unsafe { get_dir(buf.as_mut_ptr().cast(), buf.len()) };
            if let Ok(path) = CStr::from_bytes_until_nul(&buf) {
                if path.is_empty() {
                    break;
                }
                return Ok(path
                    .to_str()
                    .map_err(Error::InvalidUserSyncDirectoryUtf8)?
                    .into());
            }
        }
        Err(Error::InvalidUserSyncDirectory)
    }

    /// Lists user dictionary names without opening the dictionaries.
    ///
    /// Uses the same enumeration and error semantics as
    /// [Engine::user_dictionaries](crate::Engine::user_dictionaries).
    pub fn user_dictionaries(&self) -> Result<Vec<String>> {
        crate::levers::user_dictionaries(self.api)
    }
}

fn validate_dictionary_name(name: &str) -> Result<()> {
    // A dictionary name is an identifier, not a filesystem path.
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':']) {
        return Err(Error::InvalidUserDictionaryId(name.to_owned()));
    }
    Ok(())
}

impl Drop for Deployer {
    fn drop(&mut self) {
        // SAFETY: this is the sole runtime owner and finalize was validated.
        // The lock is still held.
        unsafe { rime_api_call!(self.api, finalize) };
    }
}
