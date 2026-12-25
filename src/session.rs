use std::ffi::{CStr, CString};

use librime_sys::{RimeKeyCode, RimeModifier};

/// Pointer-sized opaque session identity. Zero is never a valid session.
/// Rust-owned runtimes issue non-reused logical IDs, not native addresses.
/// An adapter constructed from a foreign API table uses the host's native IDs.
pub type SessionId = librime_sys::RimeSessionId;
#[cfg(feature = "serde")]
use serde::Serialize;

use crate::Engine;
use crate::errors::{Error, Result};
use crate::ffi::rime_api_call;

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum KeyStatus {
    Accept,
    Pass,
}

impl Engine {
    /// Creates an input session. Returns [Error::MissingCoreModule] if the
    /// loaded modules omit core.
    pub fn create_session(&self) -> Result<Session<'_>> {
        let session_id = self.runtime_ref().create_session_id()?;
        Ok(Session {
            engine: self,
            session_id,
        })
    }
}

/// Direction of a candidate-page request.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PageDirection {
    Previous,
    Next,
}

/// An owned snapshot of a session's raw input, independent of the session.
#[derive(Debug, Clone, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct InputState {
    /// Raw input text, before rendering the preedit.
    pub text: String,
    /// Zero-based UTF-8 byte offset within the raw input.
    pub caret_byte_offset: usize,
}

fn validate_caret_offset(text: &str, offset: usize) -> Result<()> {
    if text.is_char_boundary(offset) {
        Ok(())
    } else {
        Err(Error::InvalidCaretOffset {
            offset,
            len: text.len(),
        })
    }
}

pub struct Session<'engine> {
    engine: &'engine Engine,
    session_id: SessionId,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if self.session_id != 0 {
            let _ = self.close_inner();
        }
    }
}

impl<'engine> Session<'engine> {
    pub(crate) fn engine(&self) -> &'engine Engine {
        self.engine
    }

    /// Returns the opaque identity for this session and its notifications.
    pub fn id(&self) -> SessionId {
        self.session_id
    }

    pub(crate) fn native_id(&self) -> SessionId {
        self.engine.runtime_ref().native_id(self.session_id)
    }

    /// Returns whether librime still recognizes this session.
    pub fn is_valid(&self) -> bool {
        self.engine
            .runtime_ref()
            .find_session(self.session_id)
            .unwrap_or(false)
    }

    /// Retrieves the full nonempty property, or None if absent or empty.
    pub fn property(&self, name: &str) -> Result<Option<String>> {
        self.engine.runtime_ref().property(self.session_id, name)
    }

    /// Sets a property on the session's context. Invalid session IDs are
    /// ignored by librime; the native operation has no status return.
    pub fn set_property(&self, name: &str, value: &str) -> Result<()> {
        let name = CString::new(name)?;
        let value = CString::new(value)?;
        self.engine
            .runtime_ref()
            .set_property(self.session_id, &name, &value)
    }

    /// Copies the full state label from the active schema. Returns None if the
    /// session or label is absent. The result is independent of later schema
    /// changes.
    ///
    /// Use scalar values for every entry in a switch's `states` list.
    /// The bundled SDK treats non-scalar labels as missing. Older SDKs can
    /// dereference a null pointer when a label is a map, list or null.
    pub fn state_label(&self, option: &str, enabled: bool) -> Result<Option<String>> {
        let option = CString::new(option)?;
        let get = self
            .engine
            .api()
            .get_state_label
            .ok_or(Error::MissingApi("get_state_label"))?;
        // SAFETY: the label is borrowed from the active schema and copied
        // immediately, before any further native call or schema mutation.
        Ok(unsafe {
            crate::ffi::native_text(self, get(self.native_id(), option.as_ptr(), enabled.into()))
                .map(|label| label.into_owned())
        })
    }

    /// Copies the active schema ID without fetching a full [crate::Status].
    /// The returned ID remains valid after a schema change or session close.
    ///
    /// Returns an error if the session or schema is unavailable, the native
    /// function is missing, the ID is invalid UTF-8, or the ID including its
    /// terminator exceeds 16 MiB.
    pub fn current_schema_id(&self) -> Result<String> {
        self.engine
            .runtime_ref()
            .current_schema_id(self.session_id)?
            .ok_or(Error::GetCurrentSchema)
    }

    pub fn select_schema(&self, id: &str) -> Result<()> {
        self.engine
            .runtime_ref()
            .select_schema_cstr(self.session_id, &CString::new(id)?)
    }

    pub fn process_key(&self, key: KeyEvent) -> KeyStatus {
        self.engine
            .runtime_ref()
            .process_key(self.session_id, key)
            .expect("validated librime API")
    }

    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    fn close_inner(&mut self) -> Result<()> {
        let id = std::mem::take(&mut self.session_id);
        if self.engine.runtime_ref().destroy_session(id)? {
            Ok(())
        } else {
            Err(Error::CloseSession)
        }
    }

    /// Reads a per-session option. Unset options return `false`.
    /// Returns an error if the option name contains an interior NUL byte.
    pub fn option(&self, name: &str) -> Result<bool> {
        self.engine
            .runtime_ref()
            .option_cstr(self.session_id, &CString::new(name)?)
    }

    /// Sets a per-session option such as `ascii_mode` or a custom scheme switch.
    /// Returns an error if the option name contains an interior NUL byte.
    pub fn set_option(&self, name: &str, enabled: bool) -> Result<()> {
        self.engine
            .runtime_ref()
            .set_option_cstr(self.session_id, &CString::new(name)?, enabled)
    }

    /// Copies the raw input and its UTF-8 byte caret position.
    ///
    /// The snapshot remains valid after the session changes or closes. This is
    /// the input buffer, not the rendered preedit text from the context.
    ///
    /// # Errors
    ///
    /// Returns an error if the session cannot supply input, the native text is
    /// not UTF-8, or the native caret is not on a valid byte boundary.
    pub fn input_state(&self) -> Result<InputState> {
        let text = self.copy_raw_input()?;
        // SAFETY: the engine remains live, and librime checks the session ID.
        let caret_byte_offset =
            unsafe { rime_api_call!(self.engine.api(), get_caret_pos, self.native_id()) };
        validate_caret_offset(&text, caret_byte_offset)?;
        Ok(InputState {
            text,
            caret_byte_offset,
        })
    }

    /// Replaces the raw input and moves the caret to the end of the buffer.
    ///
    /// # Errors
    ///
    /// Returns an error for interior NUL bytes or if librime cannot set the input.
    pub fn set_input(&self, text: &str) -> Result<()> {
        let text = CString::new(text)?;
        // SAFETY: the engine remains live. Librime copies the C string during
        // the call, while the CString is still owned here.
        if unsafe {
            rime_api_call!(
                self.engine.api(),
                set_input,
                self.native_id(),
                text.as_ptr()
            )
        } == 0
        {
            return Err(Error::SetInput);
        }
        Ok(())
    }

    /// Moves the caret to a UTF-8 byte boundary in the current raw input.
    ///
    /// # Errors
    ///
    /// Rejects out-of-range offsets, offsets inside a UTF-8 code point, and
    /// invalid native input without modifying the caret.
    pub fn set_caret_byte_offset(&self, offset: usize) -> Result<()> {
        let text = self.copy_raw_input()?;
        validate_caret_offset(&text, offset)?;
        // SAFETY: the engine remains live, and the offset was checked against
        // this session's current input. No native call intervenes after the read.
        unsafe { rime_api_call!(self.engine.api(), set_caret_pos, self.native_id(), offset) };
        Ok(())
    }

    fn copy_raw_input(&self) -> Result<String> {
        // SAFETY: librime checks the session ID and returns either null or a
        // NUL-terminated pointer to the session's live input buffer. Decode and
        // copy it before any other native call; no borrowed reference escapes.
        unsafe {
            let ptr = rime_api_call!(self.engine.api(), get_input, self.native_id());
            if ptr.is_null() {
                return Err(Error::GetInput);
            }
            CStr::from_ptr(ptr)
                .to_str()
                .map(str::to_owned)
                .map_err(Error::InvalidInputUtf8)
        }
    }

    /// Discards the pending composition without committing it.
    pub fn clear_composition(&self) {
        self.engine
            .runtime_ref()
            .clear_composition(self.session_id)
            .expect("validated librime API")
    }

    /// Moves the candidate highlight in the requested page direction.
    ///
    /// Returns true if the highlight moved, even if the page number stayed
    /// the same. At a list boundary, movement may stop within the current page.
    pub fn move_highlight_by_page(&self, direction: PageDirection) -> bool {
        self.engine
            .runtime_ref()
            .move_highlight_by_page(self.session_id, direction)
            .unwrap_or(false)
    }

    /// Moves the highlight using a zero-based index on the displayed page,
    /// without selecting or committing a candidate. Returns whether it moved.
    ///
    /// The bundled SDK returns false for unused slots on the last page.
    /// Older SDKs may move to the last candidate. Check the index against
    /// [crate::MenuInfo::num_candidates] from the displayed snapshot first.
    /// [Self::highlight_candidate] checks the exact full-list index.
    pub fn highlight_candidate_on_current_page(&self, index: usize) -> bool {
        self.engine
            .runtime_ref()
            .highlight_candidate_on_current_page(self.session_id, index)
            .unwrap_or(false)
    }

    /// Selects a candidate by its zero-based index in the full candidate list.
    ///
    /// The index is relative to the current list, not the visible page. If
    /// input changes after reading candidates, refresh the list before using
    /// its indices. Returns whether librime accepted the selection; use
    /// [`Self::take_commit`] to check for committed text separately.
    pub fn select_candidate(&self, index: usize) -> bool {
        // SAFETY: the engine remains live, and librime validates the opaque
        // session ID and candidate index. The native slot accepts size_t.
        unsafe { rime_api_call!(self.engine.api(), select_candidate, self.native_id(), index) != 0 }
    }

    /// Select a zero-based candidate on the displayed page.
    pub fn select_candidate_on_current_page(&self, index: usize) -> bool {
        self.engine
            .runtime_ref()
            .select_candidate_on_current_page(self.session_id, index)
            .unwrap_or(false)
    }

    /// Request that librime commit the current composition.
    pub fn commit_composition(&self) -> bool {
        self.engine
            .runtime_ref()
            .commit_composition(self.session_id)
            .unwrap_or(false)
    }

    pub fn simulate_key_sequence(&self, key_sequence: &str) -> Result<()> {
        let key_sequence = CString::new(key_sequence)?;
        // SAFETY: the session is live and the C string remains valid throughout
        // the synchronous native call.
        unsafe {
            if rime_api_call!(
                self.engine.api(),
                simulate_key_sequence,
                self.native_id(),
                key_sequence.as_ptr()
            ) != 0
            {
                Ok(())
            } else {
                Err(Error::SimulateKeySequence)
            }
        }
    }
}

#[derive(Copy, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct KeyEvent {
    pub key_code: i32,
    pub modifiers: i32,
}

impl KeyEvent {
    pub fn new(key_code: RimeKeyCode, modifiers: RimeModifier) -> Self {
        Self {
            // bindgen can use signed or unsigned C enum aliases depending on
            // the target. Preserve their bits for process_key's signed C ints.
            key_code: i32::from_ne_bytes(key_code.to_ne_bytes()),
            modifiers: i32::from_ne_bytes(modifiers.to_ne_bytes()),
        }
    }
}
