//! Owns the sessions of a restartable runtime independently of its clients.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use librime_sys::RimeApi;

use crate::SessionId;
use crate::errors::{Error, Result};
use crate::notification::NotificationState;

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

type Destroy = unsafe extern "C" fn(SessionId) -> i32;

/// A successful native creation transfers ownership to this guard.
#[derive(Debug)]
struct NativeSession {
    id: SessionId,
    destroy: Destroy,
}

impl NativeSession {
    fn close(&mut self) -> bool {
        let id = std::mem::take(&mut self.id);
        // SAFETY: the pool owns this native session and releases it only while
        // its runtime is live. An already-expired ID is rejected by librime.
        id != 0 && unsafe { (self.destroy)(id) } != 0
    }

    fn expire(&mut self) {
        // The native service already freed this allocation. Never destroy an
        // address which might have been recycled for another session.
        self.id = 0;
    }
}

impl Drop for NativeSession {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Debug)]
pub(crate) struct SessionPool {
    pub(crate) core_loaded: bool,
    notifications: Arc<NotificationState>,
    entries: RefCell<BTreeMap<SessionId, NativeSession>>,
}

impl SessionPool {
    pub(crate) fn new(notifications: Arc<NotificationState>) -> Self {
        Self {
            core_loaded: false,
            notifications,
            entries: RefCell::new(BTreeMap::new()),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.borrow().is_empty()
    }

    #[inline]
    pub(crate) fn native_id(&self, id: SessionId) -> SessionId {
        self.entries.borrow().get(&id).map_or(0, |entry| entry.id)
    }

    pub(crate) fn require_core(&self) -> Result<()> {
        // Both session creation and schema enumeration construct a native
        // Schema, which dereferences the config component registered by core.
        if !self.core_loaded {
            return Err(Error::MissingCoreModule);
        }
        Ok(())
    }

    pub(crate) fn create(&self, api: &RimeApi) -> Result<SessionId> {
        self.require_core()?;
        let create = api
            .create_session
            .ok_or(Error::MissingApi("create_session"))?;
        let destroy = api
            .destroy_session
            .ok_or(Error::MissingApi("destroy_session"))?;
        // Never recycle a public ID, including across runtime restart or a
        // replacement runtime. Reserve it before creating a native resource.
        let id = NEXT_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| Error::CreateSession)?;
        // SAFETY: the caller borrows the live, exclusive runtime.
        let native = unsafe { create() };
        if native == 0 {
            return Err(Error::CreateSession);
        }
        let session = NativeSession {
            id: native,
            destroy,
        };
        let mut entries = self.entries.borrow_mut();
        entries.retain(|_, previous| {
            if previous.id == native {
                previous.expire();
                false
            } else {
                true
            }
        });
        entries.insert(id, session);
        drop(entries);
        self.notifications.register_session(native, id);
        Ok(id)
    }

    pub(crate) fn destroy(&self, id: SessionId) -> bool {
        // Drop the map borrow before calling native code.
        let session = self.entries.borrow_mut().remove(&id);
        session.is_some_and(|mut session| {
            let native = session.id;
            let closed = session.close();
            self.notifications.retire_session(native, id);
            closed
        })
    }

    pub(crate) fn retire_expired(&self, id: SessionId) {
        if let Some(mut session) = self.entries.borrow_mut().remove(&id) {
            self.notifications.retire_session(session.id, id);
            session.expire();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.get_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RuntimeRef;

    // The fake allocator deliberately reuses the same address after a native
    // inactivity cleanup. No real librime runtime is involved in this test.
    static DESTROYS: AtomicUsize = AtomicUsize::new(0);
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static MAINTENANCE: AtomicUsize = AtomicUsize::new(0);
    const ADDRESS: SessionId = 0x1234;

    unsafe extern "C" fn create() -> SessionId {
        LIVE.store(ADDRESS, Ordering::Relaxed);
        ADDRESS
    }

    unsafe extern "C" fn destroy(id: SessionId) -> i32 {
        DESTROYS.fetch_add(1, Ordering::Relaxed);
        (LIVE.swap(0, Ordering::Relaxed) == id).into()
    }

    unsafe extern "C" fn find(id: SessionId) -> i32 {
        (MAINTENANCE.load(Ordering::Relaxed) == 0 && id != 0 && LIVE.load(Ordering::Relaxed) == id)
            .into()
    }

    unsafe extern "C" fn maintenance() -> i32 {
        MAINTENANCE.load(Ordering::Relaxed) as i32
    }

    #[test]
    fn recycled_address_never_revives_an_id_and_drop_closes_live_sessions() {
        DESTROYS.store(0, Ordering::Relaxed);
        let api = RimeApi {
            create_session: Some(create),
            destroy_session: Some(destroy),
            find_session: Some(find),
            is_maintenance_mode: Some(maintenance),
            ..RimeApi::default()
        };
        let state = Arc::new(NotificationState::default());
        let mut pool = SessionPool::new(state);
        assert!(matches!(pool.create(&api), Err(Error::MissingCoreModule)));
        assert_eq!(LIVE.load(Ordering::Relaxed), 0);
        pool.core_loaded = true;
        let access = RuntimeRef::owned(&api, &pool);
        let old = access.create_session_id().unwrap();
        assert!(access.find_session(old).unwrap());
        // Native cleanup expires it without notifying the Rust wrapper.
        LIVE.store(0, Ordering::Relaxed);
        let replacement = access.create_session_id().unwrap();
        assert_ne!(old, replacement);
        assert!(!access.find_session(old).unwrap());
        assert!(!access.destroy_session(old).unwrap());
        assert_eq!(DESTROYS.load(Ordering::Relaxed), 0);
        assert!(access.find_session(replacement).unwrap());
        assert!(access.destroy_session(replacement).unwrap());
        assert!(!access.destroy_session(replacement).unwrap());
        assert_eq!(DESTROYS.load(Ordering::Relaxed), 1);

        let retained = access.create_session_id().unwrap();
        MAINTENANCE.store(1, Ordering::Relaxed);
        assert!(!access.find_session(retained).unwrap());
        assert_eq!(access.tracks_session(retained), Some(true));
        MAINTENANCE.store(0, Ordering::Relaxed);
        assert!(access.find_session(retained).unwrap());
        pool.clear();
        assert_eq!(DESTROYS.load(Ordering::Relaxed), 2);
        let access = RuntimeRef::owned(&api, &pool);
        let expired = access.create_session_id().unwrap();
        LIVE.store(0, Ordering::Relaxed);
        assert!(!access.find_session(expired).unwrap());
        assert_eq!(access.tracks_session(expired), Some(false));
        let after_restart = access.create_session_id().unwrap();
        assert_ne!(retained, after_restart);
        assert!(!access.find_session(retained).unwrap());
        drop(pool);
        assert_eq!(DESTROYS.load(Ordering::Relaxed), 3);
        assert_eq!(LIVE.load(Ordering::Relaxed), 0);
    }
}
