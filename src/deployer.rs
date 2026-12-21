use std::ffi::CStr;
use std::path::PathBuf;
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

    /// Backs up a named user dictionary and returns the snapshot path.
    ///
    /// Call [Self::update_installation] first to load the profile's configured
    /// sync directory and installation ID. The dictionary must not be open in
    /// another process. If its user ID differs from the current installation,
    /// librime can update the source database's metadata before backing it up.
    /// This may replace an existing snapshot.
    pub fn backup_user_dictionary(&mut self, name: &str) -> Result<PathBuf> {
        // A dictionary name is an identifier from user_dictionaries, not a
        // path. Reject both platforms' separators and Windows drive/stream
        // syntax before handing it to the native path builder.
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':']) {
            return Err(Error::InvalidUserDictionaryId(name.to_owned()));
        }
        let path = self
            .user_sync_directory()?
            .join(format!("{name}.userdb.txt"));
        crate::levers::backup_user_dictionary(self.api, name)?;
        Ok(path)
    }

    fn user_sync_directory(&self) -> Result<PathBuf> {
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

impl Drop for Deployer {
    fn drop(&mut self) {
        // SAFETY: this is the sole runtime owner and finalize was validated.
        // The lock is still held.
        unsafe { rime_api_call!(self.api, finalize) };
    }
}
