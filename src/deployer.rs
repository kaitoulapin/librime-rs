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
