//! Session operations for hosts which keep session identities independently of
//! the RAII Session type (for example, a server with several IPC clients).
use std::ffi::{CStr, c_void};
use std::os::raw::c_int;

use crate::errors::{Error, Result};
use crate::{KeyEvent, KeyStatus, PageDirection, SessionId};
use librime_sys::RimeApi;
use std::marker::PhantomData;

/// Borrows a librime runtime initialized and managed by an external host.
///
/// Obtain this borrow from [crate::EngineRuntime::runtime_ref], or use
/// [crate::Engine] directly for ordinary applications. Engine manages the
/// process-wide runtime, notifications and shutdown automatically.
#[derive(Clone, Copy)]
pub struct RuntimeRef<'a> {
    api: &'a RimeApi,
    _thread_bound: PhantomData<*mut ()>,
}

impl std::fmt::Debug for RuntimeRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeRef").finish_non_exhaustive()
    }
}

impl<'a> RuntimeRef<'a> {
    pub(crate) fn api(self) -> &'a RimeApi {
        self.api
    }

    /// Creates a non-owning adapter for an existing native runtime.
    ///
    /// # Safety
    /// The caller must provide a complete, immutable API table and keep the
    /// librime runtime alive until every derived handle and snapshot is dropped.
    /// Calls must be serialized with all other host access, including
    /// maintenance and finalization. This adapter does not initialize or
    /// finalize the process-wide runtime.
    pub unsafe fn from_api(api: &'a RimeApi) -> Self {
        Self {
            api,
            _thread_bound: PhantomData,
        }
    }

    /// Borrows a native runtime from an opaque, versioned API table supplied
    /// by a foreign host. The host must already have initialized librime.
    /// Validates the table size and the required frontend operation slots.
    ///
    /// Ordinary Rust callers should obtain a runtime reference from
    /// [crate::EngineRuntime::runtime_ref] instead.
    ///
    /// # Safety
    /// The pointer must be null or readable and aligned for the native
    /// version word; if that word advertises a complete table, the whole
    /// table must be valid and immutable for 'a. The host must keep the
    /// runtime live, serialize all calls, and prevent finalization until all
    /// borrowed handles and snapshots are released.
    pub unsafe fn from_raw(table: *const c_void) -> Result<Self> {
        let api = table.cast::<librime_sys::RimeApi>();
        if api.is_null() {
            return Err(Error::IncompatibleApi);
        }
        // SAFETY: only inspect the version word before checking the full size.
        let size = unsafe { std::ptr::addr_of!((*api).data_size).read() };
        if size < (size_of::<librime_sys::RimeApi>() - size_of::<c_int>()) as c_int {
            return Err(Error::IncompatibleApi);
        }
        // SAFETY: caller guarantees readability of the advertised table.
        let api = unsafe { &*api };
        macro_rules! require {
            ($($slot:ident),+ $(,)?) => {
                $(if api.$slot.is_none() {
                    return Err(Error::MissingApi(stringify!($slot)));
                })+
            };
        }
        require!(
            create_session,
            find_session,
            destroy_session,
            process_key,
            commit_composition,
            clear_composition,
            select_candidate_on_current_page,
            highlight_candidate_on_current_page,
            change_page,
            get_option,
            set_option,
            get_context,
            free_context,
            get_status,
            free_status,
            get_commit,
            free_commit,
        );
        // SAFETY: the external host guarantees runtime ownership and lifetime.
        Ok(unsafe { Self::from_api(api) })
    }

    /// Creates a session whose numeric identity is managed by the caller.
    ///
    /// The host must close it with [Self::destroy_session] or stop its runtime.
    /// For ordinary applications prefer [crate::Engine::create_session].
    #[inline]
    pub fn create_session_id(self) -> Result<SessionId> {
        let create = self
            .api()
            .create_session
            .ok_or(Error::MissingApi("create_session"))?;
        // SAFETY: this reference borrows a live runtime.
        let id = unsafe { create() };
        if id == 0 {
            Err(Error::CreateSession)
        } else {
            Ok(id)
        }
    }

    /// Returns whether the session is still recognized. A successful lookup
    /// also refreshes its inactivity timer in librime.
    #[inline]
    pub fn find_session(self, id: SessionId) -> Result<bool> {
        let find = self
            .api()
            .find_session
            .ok_or(Error::MissingApi("find_session"))?;
        // SAFETY: librime validates the supplied opaque session ID.
        Ok(unsafe { find(id) } != 0)
    }

    /// Closes the caller-managed session; false means librime did not close it.
    #[inline]
    pub fn destroy_session(self, id: SessionId) -> Result<bool> {
        let destroy = self
            .api()
            .destroy_session
            .ok_or(Error::MissingApi("destroy_session"))?;
        // SAFETY: librime validates the supplied opaque session ID.
        Ok(unsafe { destroy(id) } != 0)
    }

    /// Selects a deployed schema using its NUL-terminated ID.
    #[inline]
    pub fn select_schema_cstr(self, id: SessionId, schema: &CStr) -> Result<()> {
        let select = self
            .api()
            .select_schema
            .ok_or(Error::MissingApi("select_schema"))?;
        // SAFETY: the name stays valid and librime validates the session ID.
        if unsafe { select(id, schema.as_ptr()) } != 0 {
            Ok(())
        } else {
            Err(Error::SelectSchema)
        }
    }

    /// Forwards a key event; Pass means the host should handle the event.
    #[inline]
    pub fn process_key(self, id: SessionId, key: KeyEvent) -> Result<KeyStatus> {
        let process = self
            .api()
            .process_key
            .ok_or(Error::MissingApi("process_key"))?;
        // SAFETY: numeric key arguments and ID are handled by librime.
        let accepted = unsafe { process(id, key.key_code, key.modifiers) } != 0;
        Ok(if accepted {
            KeyStatus::Accept
        } else {
            KeyStatus::Pass
        })
    }

    /// Requests a commit; read committed text separately.
    #[inline]
    pub fn commit_composition(self, id: SessionId) -> Result<bool> {
        let commit = self
            .api()
            .commit_composition
            .ok_or(Error::MissingApi("commit_composition"))?;
        // SAFETY: librime validates the supplied session ID.
        Ok(unsafe { commit(id) } != 0)
    }

    /// Discards a composition without committing text.
    #[inline]
    pub fn clear_composition(self, id: SessionId) -> Result<()> {
        let clear = self
            .api()
            .clear_composition
            .ok_or(Error::MissingApi("clear_composition"))?;
        // SAFETY: librime validates the supplied session ID.
        unsafe { clear(id) };
        Ok(())
    }

    /// Selects a zero-based candidate index on the current page.
    #[inline]
    pub fn select_candidate_on_current_page(self, id: SessionId, index: usize) -> Result<bool> {
        let select = self
            .api()
            .select_candidate_on_current_page
            .ok_or(Error::MissingApi("select_candidate_on_current_page"))?;
        // SAFETY: librime checks the session ID and page-relative index.
        Ok(unsafe { select(id, index) } != 0)
    }

    /// Moves the highlight to a zero-based index on the current page.
    #[inline]
    pub fn highlight_candidate_on_current_page(self, id: SessionId, index: usize) -> Result<bool> {
        let highlight = self
            .api()
            .highlight_candidate_on_current_page
            .ok_or(Error::MissingApi("highlight_candidate_on_current_page"))?;
        // SAFETY: librime checks the session ID and page-relative index.
        Ok(unsafe { highlight(id, index) } != 0)
    }

    /// Moves the highlight toward the requested page. At a boundary it may
    /// move within the current page instead.
    #[inline]
    pub fn move_highlight_by_page(self, id: SessionId, direction: PageDirection) -> Result<bool> {
        let change = self
            .api()
            .change_page
            .ok_or(Error::MissingApi("change_page"))?;
        // SAFETY: the ID and direction flag are numeric values.
        Ok(unsafe { change(id, c_int::from(direction == PageDirection::Previous)) } != 0)
    }

    /// Reads an option using a borrowed NUL-terminated name. Unset options
    /// and expired sessions return false.
    #[inline]
    pub fn option_cstr(self, id: SessionId, name: &CStr) -> Result<bool> {
        let get = self
            .api()
            .get_option
            .ok_or(Error::MissingApi("get_option"))?;
        // SAFETY: name remains valid; librime validates the session ID.
        Ok(unsafe { get(id, name.as_ptr()) } != 0)
    }

    /// Sets an option without allocating a name. Expired sessions are ignored.
    #[inline]
    pub fn set_option_cstr(self, id: SessionId, name: &CStr, enabled: bool) -> Result<()> {
        let set = self
            .api()
            .set_option
            .ok_or(Error::MissingApi("set_option"))?;
        // SAFETY: name stays valid throughout the synchronous call.
        unsafe { set(id, name.as_ptr(), enabled.into()) };
        Ok(())
    }

    /// Reclaims inactive sessions according to librime's inactivity policy.
    /// This may invalidate caller-managed session IDs.
    #[inline]
    pub fn cleanup_stale_sessions(self) -> Result<()> {
        let cleanup = self
            .api()
            .cleanup_stale_sessions
            .ok_or(Error::MissingApi("cleanup_stale_sessions"))?;
        // SAFETY: this reference borrows a live, serialized runtime.
        unsafe { cleanup() };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_runtime_rejects_null_truncated_and_missing_frontend_slots() {
        assert!(matches!(
            // SAFETY: null is explicitly supported.
            unsafe { RuntimeRef::from_raw(std::ptr::null()) },
            Err(Error::IncompatibleApi)
        ));
        let short = 0i32;
        assert!(matches!(
            // SAFETY: only the readable version word is advertised and inspected.
            unsafe { RuntimeRef::from_raw((&short as *const i32).cast()) },
            Err(Error::IncompatibleApi)
        ));
        let api = RimeApi {
            data_size: (size_of::<RimeApi>() - size_of::<c_int>()) as c_int,
            ..RimeApi::default()
        };
        assert!(matches!(
            // SAFETY: the complete table remains live, but no missing slot is invoked.
            unsafe { RuntimeRef::from_raw((&api as *const RimeApi).cast()) },
            Err(Error::MissingApi("create_session"))
        ));
    }
}
