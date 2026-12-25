//! Session operations for hosts which keep session identities independently of
//! the RAII Session type (for example, a server with several IPC clients).
use std::ffi::{CStr, c_void};
use std::os::raw::c_int;

use crate::errors::{Error, Result};
use crate::{KeyEvent, KeyStatus, PageDirection, SessionId};
use librime_sys::RimeApi;
use std::marker::PhantomData;

mod sessions;
pub(crate) use sessions::SessionPool;

/// Borrows a live librime runtime without transferring its ownership.
///
/// Obtain this borrow from [crate::EngineRuntime::runtime_ref], or use
/// [crate::Engine] directly for ordinary applications. Engine manages the
/// process-wide runtime, notifications and shutdown automatically.
#[derive(Clone, Copy)]
pub struct RuntimeRef<'a> {
    api: &'a RimeApi,
    sessions: Option<&'a SessionPool>,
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

    pub(crate) fn owned(api: &'a RimeApi, sessions: &'a SessionPool) -> Self {
        Self {
            api,
            sessions: Some(sessions),
            _thread_bound: PhantomData,
        }
    }

    // A runtime-managed identity is not a librime address. Invalid identities
    // become the native invalid-session sentinel, never an arbitrary pointer.
    #[inline]
    pub(crate) fn native_id(self, id: SessionId) -> SessionId {
        self.sessions.map_or(id, |sessions| sessions.native_id(id))
    }

    /// Creates a non-owning adapter for an existing native runtime.
    ///
    /// # Safety
    /// The caller must provide a complete, immutable API table and keep the
    /// librime runtime alive until every derived handle and snapshot is dropped.
    /// Calls must be serialized with all other host access, including
    /// maintenance and finalization. This adapter does not initialize or
    /// finalize the process-wide runtime. External hosts own their native
    /// session identities and must prevent use after destruction or address reuse.
    /// They must load core before allowing session creation.
    pub unsafe fn from_api(api: &'a RimeApi) -> Self {
        Self {
            api,
            sessions: None,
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
    /// The host must load core before allowing session creation.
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

    /// Creates a session owned by the running runtime.
    ///
    /// A Rust-owned runtime returns a process-unique logical ID, never a
    /// native address. Dropping or stopping the runtime releases all sessions.
    /// Call [Self::destroy_session] to release one early. The unsafe foreign
    /// adapter instead uses the host's native IDs and ownership contract.
    /// For ordinary applications prefer [crate::Engine::create_session].
    /// A Rust-owned runtime returns [Error::MissingCoreModule] if core is absent.
    #[inline]
    pub fn create_session_id(self) -> Result<SessionId> {
        if let Some(sessions) = self.sessions {
            return sessions.create(self.api());
        }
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

    /// Checks whether this Rust-owned runtime still tracks the identity,
    /// without touching the native inactivity timer. Returns None when
    /// borrowing a foreign host. A tracked ID may still have expired
    /// natively; use [Self::find_session] for an authoritative check.
    pub fn tracks_session(self, id: SessionId) -> Option<bool> {
        self.sessions.map(|pool| pool.native_id(id) != 0)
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
        let found = unsafe { find(self.native_id(id)) } != 0;
        if !found
            && let Some(sessions) = self.sessions
            && let Some(maintenance) = self.api().is_maintenance_mode
        {
            // SAFETY: the borrowed runtime is live. Native find can also
            // return false during maintenance, without destroying the session.
            if unsafe { maintenance() } == 0 {
                sessions.retire_expired(id);
            }
        }
        Ok(found)
    }

    /// Releases a session early; false means librime did not close it.
    #[inline]
    pub fn destroy_session(self, id: SessionId) -> Result<bool> {
        if let Some(sessions) = self.sessions {
            return Ok(sessions.destroy(id));
        }
        let destroy = self
            .api()
            .destroy_session
            .ok_or(Error::MissingApi("destroy_session"))?;
        // SAFETY: librime validates the supplied opaque session ID.
        Ok(unsafe { destroy(id) } != 0)
    }

    /// Copies the active schema ID without fetching a full status snapshot.
    /// Returns `None` if librime cannot find the session or its schema.
    ///
    /// Returns an error if the native function is unavailable, the ID is
    /// invalid UTF-8, or the ID including its terminator exceeds 16 MiB.
    pub fn current_schema_id(self, id: SessionId) -> Result<Option<String>> {
        let get = self
            .api()
            .get_current_schema
            .ok_or(Error::MissingApi("get_current_schema"))?;
        let native_id = self.native_id(id);
        crate::ffi::read_native_string(
            |buffer| {
                // SAFETY: librime validates the resolved ID and writes at most
                // buffer.len() bytes into the exclusively borrowed slice.
                Ok(unsafe { get(native_id, buffer.as_mut_ptr().cast(), buffer.len()) } != 0)
            },
            Error::SchemaIdTooLong,
            |error| Error::InvalidSchemaId(error.utf8_error()),
        )
    }

    /// Selects a deployed schema using its NUL-terminated ID.
    #[inline]
    pub fn select_schema_cstr(self, id: SessionId, schema: &CStr) -> Result<()> {
        let select = self
            .api()
            .select_schema
            .ok_or(Error::MissingApi("select_schema"))?;
        // SAFETY: the name stays valid and librime validates the session ID.
        if unsafe { select(self.native_id(id), schema.as_ptr()) } != 0 {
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
        let accepted = unsafe { process(self.native_id(id), key.key_code, key.modifiers) } != 0;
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
        Ok(unsafe { commit(self.native_id(id)) } != 0)
    }

    /// Discards a composition without committing text.
    #[inline]
    pub fn clear_composition(self, id: SessionId) -> Result<()> {
        let clear = self
            .api()
            .clear_composition
            .ok_or(Error::MissingApi("clear_composition"))?;
        // SAFETY: librime validates the supplied session ID.
        unsafe { clear(self.native_id(id)) };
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
        Ok(unsafe { select(self.native_id(id), index) } != 0)
    }

    /// Moves the highlight to a zero-based index on the current page.
    /// On a partial last page, librime may clamp an unused slot to the
    /// last candidate. See [crate::Session::highlight_candidate_on_current_page].
    #[inline]
    pub fn highlight_candidate_on_current_page(self, id: SessionId, index: usize) -> Result<bool> {
        let highlight = self
            .api()
            .highlight_candidate_on_current_page
            .ok_or(Error::MissingApi("highlight_candidate_on_current_page"))?;
        // SAFETY: librime checks the session ID and page-relative index.
        Ok(unsafe { highlight(self.native_id(id), index) } != 0)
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
        Ok(unsafe {
            change(
                self.native_id(id),
                c_int::from(direction == PageDirection::Previous),
            )
        } != 0)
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
        Ok(unsafe { get(self.native_id(id), name.as_ptr()) } != 0)
    }

    /// Sets an option without allocating a name. Expired sessions are ignored.
    #[inline]
    pub fn set_option_cstr(self, id: SessionId, name: &CStr, enabled: bool) -> Result<()> {
        let set = self
            .api()
            .set_option
            .ok_or(Error::MissingApi("set_option"))?;
        // SAFETY: name stays valid throughout the synchronous call.
        unsafe { set(self.native_id(id), name.as_ptr(), enabled.into()) };
        Ok(())
    }

    /// Reclaims inactive sessions according to librime's inactivity policy.
    /// Stale IDs never identify a later Rust-owned session, even if librime
    /// recycles the same address. No lookup of surviving sessions is performed
    /// here, since that would reset their native inactivity timers. Metadata
    /// for an expired ID is retired when it is queried or its native address
    /// is reused; the native allocation itself is released by librime here.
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
    fn current_schema_reads_complete_utf8_without_status() {
        unsafe extern "C" fn get(id: SessionId, out: *mut std::ffi::c_char, size: usize) -> i32 {
            // The first read ends inside the three-byte character.
            let long = format!("{}中\0", "a".repeat(255));
            let bytes = match id {
                1 => long.as_bytes(),
                2 => b"\xff\0",
                _ => return 0,
            };
            // SAFETY: the caller supplies size writable bytes separate from
            // these test strings. Copy at most the available source bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast(), size.min(bytes.len()))
            };
            1
        }

        let api = RimeApi {
            get_current_schema: Some(get),
            ..RimeApi::default()
        };
        // SAFETY: the fake getter uses only its arguments and the table outlives access.
        let access = unsafe { RuntimeRef::from_api(&api) };
        assert_eq!(
            access.current_schema_id(1).unwrap(),
            Some(format!("{}中", "a".repeat(255)))
        );
        assert!(matches!(
            access.current_schema_id(2),
            Err(Error::InvalidSchemaId(_))
        ));
        assert_eq!(access.current_schema_id(0).unwrap(), None);

        let missing = RimeApi::default();
        // SAFETY: the table lives through the query and no missing function is called.
        let access = unsafe { RuntimeRef::from_api(&missing) };
        assert!(matches!(
            access.current_schema_id(1),
            Err(Error::MissingApi("get_current_schema"))
        ));
    }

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
