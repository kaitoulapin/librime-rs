use std::collections::VecDeque;
use std::os::raw::{c_char, c_int, c_void};
use std::sync::Mutex;

use librime_sys::{RimeNotificationHandler, RimeSessionId};

use crate::ffi::native_text;

macro_rules! mutex_lock {
    ($e:expr) => {
        $e.lock().unwrap_or_else(|error| error.into_inner())
    };
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum DeployResult {
    Success,
    Failure,
}

const MAX_PENDING_NOTIFICATIONS: usize = 256;

/// A native notification copied before librime releases its message buffers.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Notification {
    /// None for global notifications, such as deployment.
    pub session_id: Option<RimeSessionId>,
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Default)]
pub struct Notifications {
    /// Events in arrival order.
    pub events: VecDeque<Notification>,
    /// Number of oldest events discarded since the last drain.
    pub dropped: usize,
}

/// Notification with an optional label captured from the originating schema.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct DetailedNotification {
    pub event: Notification,
    pub state_label: Option<String>,
}

#[derive(Debug, Default)]
pub struct DetailedNotifications {
    pub events: VecDeque<DetailedNotification>,
    pub dropped: usize,
}

type StateLabelLookup = unsafe extern "C" fn(RimeSessionId, *const c_char, c_int) -> *const c_char;

#[derive(Debug, Default)]
pub(crate) struct NotificationState {
    state_label: Option<StateLabelLookup>,
    inner: Mutex<NotificationData>,
}

#[derive(Debug, Default)]
struct NotificationData {
    pending: DetailedNotifications,
    deploy_result: Option<DeployResult>,
}

impl NotificationState {
    pub(crate) const HANDLER: RimeNotificationHandler = Some(notification_handler);

    pub(crate) fn with_state_labels(state_label: Option<StateLabelLookup>) -> Self {
        Self {
            state_label,
            ..Self::default()
        }
    }

    pub(crate) fn take_detailed(&self) -> DetailedNotifications {
        let mut state = mutex_lock!(self.inner);
        std::mem::take(&mut state.pending)
    }

    pub(crate) fn take_pending(&self) -> Notifications {
        let detailed = self.take_detailed();
        Notifications {
            events: detailed
                .events
                .into_iter()
                .map(|detail| detail.event)
                .collect(),
            dropped: detailed.dropped,
        }
    }

    pub(crate) fn clear(&self) {
        *mutex_lock!(self.inner) = NotificationData::default();
    }

    pub(crate) fn reset_deploy_result(&self) {
        mutex_lock!(self.inner).deploy_result = None;
    }

    pub(crate) fn deploy_result(&self) -> Option<DeployResult> {
        mutex_lock!(self.inner).deploy_result
    }
}

extern "C" fn notification_handler(
    object: *mut c_void,
    session_id: RimeSessionId,
    message_type: *const c_char,
    message_value: *const c_char,
) {
    if object.is_null() {
        return;
    }
    // SAFETY: Engine keeps the Arc allocation alive until all maintenance work
    // has joined and librime has unregistered this callback. The native string
    // buffers are NUL-terminated and live until this call returns.
    let state = unsafe { &*object.cast::<NotificationState>() };
    // SAFETY: librime supplies both nullable C strings for the duration of this
    // callback. The strings are copied into owned data before returning.
    let (kind, value) = unsafe {
        (
            native_text(state, message_type),
            native_text(state, message_value),
        )
    };
    let (Some(kind), Some(value)) = (kind, value) else {
        return;
    };
    let deploy_result = if session_id == 0 && kind == "deploy" {
        match value.as_ref() {
            "success" => Some(DeployResult::Success),
            "failure" => Some(DeployResult::Failure),
            _ => None,
        }
    } else {
        None
    };
    let event = Notification {
        session_id: (session_id != 0).then_some(session_id),
        kind: kind.into_owned(),
        value: value.into_owned(),
    };
    // State labels can change with the schema. For an opt-in consumer,
    // copy the full label during this synchronous option notification.
    // Native option notifications originate on the session owner thread;
    // deployment notifications (session 0) never perform a session lookup.
    let state_label = if event.kind == "option" && session_id != 0 {
        state.state_label.and_then(|lookup| {
            let enabled = !event.value.starts_with('!');
            // SAFETY: message_value is a live C string from librime. Skip
            // precisely the optional leading !; the label is copied before
            // any subsequent native call or schema change.
            unsafe {
                let option = message_value.add(usize::from(!enabled));
                native_text(state, lookup(session_id, option, enabled.into()))
                    .map(|label| label.into_owned())
            }
        })
    } else {
        None
    };
    let detail = DetailedNotification { event, state_label };
    // No application code runs here: librime can still hold its own lock.
    let mut state = mutex_lock!(state.inner);
    if let Some(result) = deploy_result {
        state.deploy_result = Some(result);
    }
    if state.pending.events.len() == MAX_PENDING_NOTIFICATIONS {
        state.pending.events.pop_front();
        state.pending.dropped = state.pending.dropped.saturating_add(1);
    }
    state.pending.events.push_back(detail);
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;

    use super::*;

    #[test]
    fn macros_accept_inline_const_expressions() {
        assert_eq!(CString::new(const { "rime" }).unwrap().as_bytes(), b"rime");
        assert_eq!(*mutex_lock!(const { Mutex::new(7) }), 7);
    }

    #[test]
    fn mutex_lock_recovers_poisoned_value() {
        let lock = Mutex::new(7);
        let _ = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let mut value = mutex_lock!(lock);
                    *value += 1;
                    panic!("poison the mutex for this test");
                })
                .join()
        });
        assert!(lock.is_poisoned());
        assert_eq!(*mutex_lock!(lock), 8);
    }

    #[test]
    fn notifications_own_text_and_keep_session_ids() {
        let state = NotificationState::default();
        let ptr = std::ptr::from_ref(&state).cast_mut().cast();
        {
            let value = CString::new("ascii_mode").unwrap();
            notification_handler(ptr, 42, c"option".as_ptr(), value.as_ptr());
        }
        notification_handler(ptr, 0, c"deploy".as_ptr(), c"success".as_ptr());
        let state = mutex_lock!(state.inner);
        assert_eq!(state.deploy_result, Some(DeployResult::Success));
        assert_eq!(
            state.pending.events[0].event,
            Notification {
                session_id: Some(42),
                kind: "option".into(),
                value: "ascii_mode".into(),
            }
        );
        assert_eq!(state.pending.events[1].event.session_id, None);
    }

    #[test]
    fn notification_queue_is_bounded_without_losing_deploy_result() {
        let state = NotificationState::default();
        let ptr = std::ptr::from_ref(&state).cast_mut().cast();
        notification_handler(ptr, 0, c"deploy".as_ptr(), c"success".as_ptr());
        for id in 1..=MAX_PENDING_NOTIFICATIONS {
            notification_handler(ptr, id as RimeSessionId, c"option".as_ptr(), c"x".as_ptr());
        }
        let state = mutex_lock!(state.inner);
        assert_eq!(state.deploy_result, Some(DeployResult::Success));
        assert_eq!(state.pending.dropped, 1);
        assert_eq!(state.pending.events.len(), MAX_PENDING_NOTIFICATIONS);
        assert_eq!(state.pending.events[0].event.session_id, Some(1));
    }
}
