use std::ffi::{CStr, CString, c_char, c_int};
use std::mem::{offset_of, size_of};
use std::path::Path;
use std::ptr::addr_of;

use librime_sys::{RimeApi, RimeLeversApi, RimeModule, RimeUserDictIterator};

use crate::Engine;
use crate::errors::{Error, Result};
use crate::ffi::rime_api_call;

impl Engine {
    /// Lists user dictionary names from this engine's user data directory.
    ///
    /// This reads the native levers listing without opening the dictionaries or
    /// reading their entries. Names are in librime's enumeration order (not
    /// necessarily sorted), and the returned strings own their storage.
    /// librime reports no dictionaries, including for an absent directory, as
    /// an empty list.
    ///
    /// # Errors
    ///
    /// Returns an error if the levers API is missing or incompatible, the
    /// engine was initialized without built-in dictionary support, or a name is
    /// not valid UTF-8. The default module list includes dictionary support.
    /// If you supply your own list, include "default", "dict", or "deployer".
    pub fn user_dictionaries(&self) -> Result<Vec<String>> {
        // The native enumerator assumes Registry contains the userdb component
        // and dereferences it when visiting entries. Empty custom setups lack it.
        if !self.has_dictionary_module() {
            return Err(Error::MissingDictionaryModule);
        }

        user_dictionaries(self.api())
    }
}

pub(crate) fn user_dictionaries(rime: &RimeApi) -> Result<Vec<String>> {
    let api = DictionaryApi::load(rime)?;
    let mut raw = RimeUserDictIterator::default();
    // SAFETY: the initialized engine lives throughout this call; the
    // checked levers slot receives a fresh writable iterator.
    if unsafe { (api.init)(&raw mut raw) } == 0 {
        return Ok(Vec::new());
    }

    let mut iterator = UserDictionaries {
        api,
        raw,
        _runtime: rime,
    };
    let mut names = Vec::new();
    loop {
        // SAFETY: initialization succeeded and the guard owns the live
        // iterator. librime's result is valid until it is advanced or freed.
        let name = unsafe { (iterator.api.next)(&raw mut iterator.raw) };
        if name.is_null() {
            return Ok(names);
        }
        // SAFETY: a non-null returned name points to a NUL-terminated
        // string in the live native iterator. Copy it before advancing.
        let name = unsafe { CStr::from_ptr(name) }
            .to_str()
            .map_err(Error::InvalidUserDictionaryName)?;
        names.push(name.to_owned());
    }
}

struct DictionaryApi {
    init: unsafe extern "C" fn(*mut RimeUserDictIterator) -> c_int,
    next: unsafe extern "C" fn(*mut RimeUserDictIterator) -> *const c_char,
    destroy: unsafe extern "C" fn(*mut RimeUserDictIterator),
}

impl DictionaryApi {
    fn load(rime: &RimeApi) -> Result<Self> {
        // Validate only the prefix used by enumeration.
        let api = levers_prefix(rime, offset_of!(RimeLeversApi, backup_user_dict))?;
        // SAFETY: the checked prefix covers all three slots. Do not create a
        // Rust reference to the whole table, which may be shorter than our type.
        unsafe {
            Ok(Self {
                init: addr_of!((*api).user_dict_iterator_init)
                    .read()
                    .ok_or(Error::MissingApi("levers.user_dict_iterator_init"))?,
                next: addr_of!((*api).next_user_dict)
                    .read()
                    .ok_or(Error::MissingApi("levers.next_user_dict"))?,
                destroy: addr_of!((*api).user_dict_iterator_destroy)
                    .read()
                    .ok_or(Error::MissingApi("levers.user_dict_iterator_destroy"))?,
            })
        }
    }
}

pub(crate) fn backup_user_dictionary(rime: &RimeApi, name: &str) -> Result<()> {
    let api = levers_prefix(rime, offset_of!(RimeLeversApi, restore_user_dict))?;
    let name_c = CString::new(name)?;
    // SAFETY: the checked prefix contains backup_user_dict. The deployer
    // remains initialized and name_c lasts through the native call.
    let backed_up = unsafe {
        let backup = addr_of!((*api).backup_user_dict)
            .read()
            .ok_or(Error::MissingApi("levers.backup_user_dict"))?;
        backup(name_c.as_ptr()) != 0
    };
    if backed_up {
        Ok(())
    } else {
        Err(Error::UserDictionaryBackupFailed(name.to_owned()))
    }
}

fn native_file(path: &Path) -> Result<CString> {
    let text = path
        .to_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| Error::InvalidUserDictionaryPath(path.to_owned()))?;
    Ok(CString::new(text)?)
}

pub(crate) fn restore_user_dictionary(rime: &RimeApi, path: &Path) -> Result<()> {
    let file = native_file(path)?;
    let api = levers_prefix(rime, offset_of!(RimeLeversApi, export_user_dict))?;
    // SAFETY: the prefix contains restore_user_dict and the initialized
    // headless runtime and NUL-terminated filename stay live during this call.
    let restored = unsafe {
        let restore = addr_of!((*api).restore_user_dict)
            .read()
            .ok_or(Error::MissingApi("levers.restore_user_dict"))?;
        restore(file.as_ptr()) != 0
    };
    if restored {
        Ok(())
    } else {
        Err(Error::UserDictionaryRestoreFailed(path.to_owned()))
    }
}

pub(crate) fn export_user_dictionary(rime: &RimeApi, name: &str, path: &Path) -> Result<usize> {
    let dict = CString::new(name)?;
    let file = native_file(path)?;
    let api = levers_prefix(rime, offset_of!(RimeLeversApi, import_user_dict))?;
    // SAFETY: the prefix contains export_user_dict and both strings are
    // NUL-terminated and owned for the whole synchronous call.
    let count = unsafe {
        let export = addr_of!((*api).export_user_dict)
            .read()
            .ok_or(Error::MissingApi("levers.export_user_dict"))?;
        export(dict.as_ptr(), file.as_ptr())
    };
    usize::try_from(count).map_err(|_| Error::UserDictionaryExportFailed {
        name: name.to_owned(),
        path: path.to_owned(),
    })
}

pub(crate) fn import_user_dictionary(rime: &RimeApi, name: &str, path: &Path) -> Result<usize> {
    let dict = CString::new(name)?;
    let file = native_file(path)?;
    let api = levers_prefix(rime, offset_of!(RimeLeversApi, customize_item))?;
    // SAFETY: the prefix contains import_user_dict and both strings are
    // NUL-terminated and owned for the whole synchronous call.
    let count = unsafe {
        let import = addr_of!((*api).import_user_dict)
            .read()
            .ok_or(Error::MissingApi("levers.import_user_dict"))?;
        import(dict.as_ptr(), file.as_ptr())
    };
    usize::try_from(count).map_err(|_| Error::UserDictionaryImportFailed {
        name: name.to_owned(),
        path: path.to_owned(),
    })
}

pub(crate) fn levers_prefix(rime: &RimeApi, end: usize) -> Result<*const RimeLeversApi> {
    // SAFETY: the owner validated find_module and keeps librime initialized.
    let module = unsafe { rime_api_call!(rime, find_module, c"levers".as_ptr()) };
    if module.is_null()
        || !covers(
            // SAFETY: the non-null module starts with its version field.
            unsafe { addr_of!((*module).data_size).read() },
            size_of::<RimeModule>(),
        )
    {
        return Err(Error::IncompatibleLeversApi);
    }
    // SAFETY: the versioned module covers get_api. The "levers" module
    // returns a RimeLeversApi using the same int-Bool ABI as rime_get_api.
    let api = unsafe {
        let get_api = addr_of!((*module).get_api)
            .read()
            .ok_or(Error::MissingApi("levers.get_api"))?;
        get_api().cast::<RimeLeversApi>()
    };

    if api.is_null()
        || !covers(
            // SAFETY: a non-null levers API starts with its version field.
            unsafe { addr_of!((*api).data_size).read() },
            end,
        )
    {
        return Err(Error::IncompatibleLeversApi);
    }
    Ok(api.cast_const())
}

pub(crate) fn covers(data_size: c_int, end: usize) -> bool {
    // librime's data_size excludes the size field itself.
    usize::try_from(data_size).is_ok_and(|bytes| bytes + size_of::<c_int>() >= end)
}

struct UserDictionaries<'runtime> {
    _runtime: &'runtime RimeApi,
    api: DictionaryApi,
    raw: RimeUserDictIterator,
}

impl Drop for UserDictionaries<'_> {
    fn drop(&mut self) {
        // SAFETY: this guard is constructed only after successful init and
        // owns the iterator until Drop, including early returns.
        unsafe { (self.api.destroy)(&raw mut self.raw) };
    }
}
