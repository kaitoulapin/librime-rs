use std::ffi::{CStr, CString};
use std::os::raw::c_int;

use librime_sys::{RimeKeyCode, RimeModifier, RimeSessionId};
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
    pub fn create_session(&self) -> Result<Session<'_>> {
        // SAFETY: self owns the initialized engine and a validated API table.
        let session_id = unsafe { rime_api_call!(self.api(), create_session) };
        if session_id == 0 {
            return Err(Error::CreateSession);
        }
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
    session_id: RimeSessionId,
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

    pub fn id(&self) -> RimeSessionId {
        self.session_id
    }

    /// Returns whether librime still recognizes this session.
    pub fn is_valid(&self) -> bool {
        // SAFETY: the engine is live, and librime checks this opaque session ID.
        unsafe { rime_api_call!(self.engine.api(), find_session, self.session_id) != 0 }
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
            crate::ffi::native_text(self, get(self.session_id, option.as_ptr(), enabled.into()))
                .map(|label| label.into_owned())
        })
    }

    pub fn select_schema(&self, id: &str) -> Result<()> {
        let s = CString::new(id)?;
        // SAFETY: the engine and session are live, and s remains a valid C
        // string for the duration of this call.
        unsafe {
            if rime_api_call!(
                self.engine.api(),
                select_schema,
                self.session_id,
                s.as_ptr()
            ) == 0
            {
                return Err(Error::SelectSchema);
            }
        }
        Ok(())
    }

    pub fn process_key(&self, key: KeyEvent) -> KeyStatus {
        // SAFETY: the engine and session are live; both arguments are C ints.
        let status = unsafe {
            rime_api_call!(
                self.engine.api(),
                process_key,
                self.session_id,
                key.key_code,
                key.modifiers
            )
        };
        if status != 0 {
            KeyStatus::Accept
        } else {
            KeyStatus::Pass
        }
    }

    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    fn close_inner(&mut self) -> Result<()> {
        let id = std::mem::take(&mut self.session_id);
        // SAFETY: this consumes the session ID once while the engine is live.
        if unsafe { rime_api_call!(self.engine.api(), destroy_session, id) } == 0 {
            Err(Error::CloseSession)
        } else {
            Ok(())
        }
    }

    /// Reads a per-session option. Unset options return `false`.
    /// Returns an error if the option name contains an interior NUL byte.
    pub fn option(&self, name: &str) -> Result<bool> {
        let name = CString::new(name)?;
        // SAFETY: the session is live, and the C string is valid for this call.
        Ok(unsafe {
            rime_api_call!(
                self.engine.api(),
                get_option,
                self.session_id,
                name.as_ptr()
            ) != 0
        })
    }

    /// Sets a per-session option such as `ascii_mode` or a custom scheme switch.
    /// Returns an error if the option name contains an interior NUL byte.
    pub fn set_option(&self, name: &str, enabled: bool) -> Result<()> {
        let name = CString::new(name)?;
        // SAFETY: the session is live and the native setter reads the C string
        // synchronously. Rust bool is translated to a C integer flag.
        unsafe {
            rime_api_call!(
                self.engine.api(),
                set_option,
                self.session_id,
                name.as_ptr(),
                c_int::from(enabled)
            );
        }
        Ok(())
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
            unsafe { rime_api_call!(self.engine.api(), get_caret_pos, self.session_id) };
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
        if unsafe { rime_api_call!(self.engine.api(), set_input, self.session_id, text.as_ptr()) }
            == 0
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
        unsafe { rime_api_call!(self.engine.api(), set_caret_pos, self.session_id, offset) };
        Ok(())
    }

    fn copy_raw_input(&self) -> Result<String> {
        // SAFETY: librime checks the session ID and returns either null or a
        // NUL-terminated pointer to the session's live input buffer. Decode and
        // copy it before any other native call; no borrowed reference escapes.
        unsafe {
            let ptr = rime_api_call!(self.engine.api(), get_input, self.session_id);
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
        // SAFETY: the session and engine remain live for the entire call.
        unsafe { rime_api_call!(self.engine.api(), clear_composition, self.session_id) };
    }

    /// Moves the candidate highlight in the requested page direction.
    ///
    /// Returns true if the highlight moved, even if the page number stayed
    /// the same. At a list boundary, movement may stop within the current page.
    pub fn move_highlight_by_page(&self, direction: PageDirection) -> bool {
        let backward = c_int::from(direction == PageDirection::Previous);
        // SAFETY: the session is live and backward is a C integer flag.
        unsafe { rime_api_call!(self.engine.api(), change_page, self.session_id, backward) != 0 }
    }

    /// Moves the highlight using a zero-based index on the displayed page,
    /// without selecting or committing a candidate. Returns whether it moved.
    pub fn highlight_candidate_on_current_page(&self, index: usize) -> bool {
        // SAFETY: the session is live; librime checks the page-relative index.
        unsafe {
            rime_api_call!(
                self.engine.api(),
                highlight_candidate_on_current_page,
                self.session_id,
                index
            ) != 0
        }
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
        unsafe { rime_api_call!(self.engine.api(), select_candidate, self.session_id, index) != 0 }
    }

    /// Select a zero-based candidate on the displayed page.
    pub fn select_candidate_on_current_page(&self, index: usize) -> bool {
        // SAFETY: the session is live, and librime handles the numeric index.
        unsafe {
            rime_api_call!(
                self.engine.api(),
                select_candidate_on_current_page,
                self.session_id,
                index
            ) != 0
        }
    }

    /// Request that librime commit the current composition.
    pub fn commit_composition(&self) -> bool {
        // SAFETY: the engine and session remain live for the entire call.
        unsafe { rime_api_call!(self.engine.api(), commit_composition, self.session_id) != 0 }
    }

    pub fn simulate_key_sequence(&self, key_sequence: &str) -> Result<()> {
        let key_sequence = CString::new(key_sequence)?;
        // SAFETY: the session is live and the C string remains valid throughout
        // the synchronous native call.
        unsafe {
            if rime_api_call!(
                self.engine.api(),
                simulate_key_sequence,
                self.session_id,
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
