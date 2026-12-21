use std::borrow::Cow;
use std::os::raw::c_int;

use librime_sys::{RimeCommit, RimeContext, RimeStatus, rime_struct};
#[cfg(feature = "serde")]
use serde::Serialize;

use crate::errors::{Error, Result};
use crate::ffi::{native_cstr, native_text, rime_api_call};
use crate::{Engine, Session};

impl<'engine> Session<'engine> {
    pub fn context(&self) -> Option<Context<'engine>> {
        rime_struct!(context: RimeContext);
        // SAFETY: the live session writes into a fresh, size-initialized
        // output buffer. On success Context takes ownership of that snapshot.
        unsafe {
            if rime_api_call!(self.engine().api(), get_context, self.id(), &mut context) == 0 {
                return None;
            }
            Some(Context {
                inner: context,
                _engine: self.engine(),
            })
        }
    }

    /// Retrieves and clears the last committed text; does not commit composition.
    pub fn take_commit(&self) -> Option<Commit<'engine>> {
        rime_struct!(commit: RimeCommit);
        // SAFETY: the live session writes into a fresh, size-initialized buffer.
        // Commit owns the output only after a successful call.
        unsafe {
            if rime_api_call!(self.engine().api(), get_commit, self.id(), &mut commit) == 0 {
                return None;
            }
        }
        Some(Commit {
            inner: commit,
            _engine: self.engine(),
        })
    }

    pub fn status(&self) -> Result<Status<'engine>> {
        rime_struct!(status: RimeStatus);
        // SAFETY: the live session writes into a fresh, size-initialized buffer.
        // Status owns the output only after a successful call.
        unsafe {
            if rime_api_call!(self.engine().api(), get_status, self.id(), &mut status) == 0 {
                Err(Error::GetStatus)
            } else {
                Ok(Status::from_rime(status, self.engine()))
            }
        }
    }
}

/// A snapshot of a session, owned by this value and freed by the engine's API.
/// Its borrowed strings cannot outlive the snapshot.
#[derive(Debug)]
pub struct Context<'engine> {
    _engine: &'engine Engine,
    inner: RimeContext,
}

impl Context<'_> {
    /// Returns the rendered preedit and its byte offsets, not the raw input.
    /// If the native preedit is absent or invalid UTF-8, no preedit text is
    /// exposed so the offsets are never applied to lossy replacement text.
    pub fn composition(&self) -> Composition<'_> {
        let composition = self.inner.composition;
        Composition {
            length: count(composition.length),
            cursor_pos: count(composition.cursor_pos),
            sel_start: count(composition.sel_start),
            sel_end: count(composition.sel_end),
            // SAFETY: the snapshot owns this nullable NUL-terminated string.
            preedit: unsafe { native_cstr(self, composition.preedit) }
                .and_then(|text| text.to_str().ok()),
        }
    }

    /// Returns the displayed page. Its highlight and candidate indices are
    /// zero-based within that page. The strings borrow this snapshot when the
    /// native text is UTF-8, or use owned replacement text otherwise.
    pub fn menu(&self) -> Menu<'_> {
        let menu = self.inner.menu;

        let len = count(menu.num_candidates);
        let page_size = count(menu.page_size);
        let candidates = if len == 0 || len > page_size || menu.candidates.is_null() {
            Vec::new()
        } else {
            // SAFETY: a successful get_context owns an array of num_candidates
            // entries, and each entry owns its nullable NUL-terminated strings.
            unsafe { std::slice::from_raw_parts(menu.candidates, len) }
                .iter()
                .map(|candidate| {
                    // SAFETY: candidate strings belong to this snapshot, and
                    // we return borrows tied to that snapshot.
                    unsafe {
                        Candidate {
                            text: native_text(self, candidate.text).unwrap_or_default(),
                            comment: native_text(self, candidate.comment),
                        }
                    }
                })
                .collect()
        };
        Menu {
            page_size,
            page_no: count(menu.page_no),
            is_last_page: menu.is_last_page != 0,
            highlighted_candidate_index: count(menu.highlighted_candidate_index),
            num_candidates: candidates.len(),
            candidates,
            // SAFETY: the snapshot owns this nullable NUL-terminated string.
            select_keys: unsafe { native_text(self, menu.select_keys) },
        }
    }

    pub fn select_labels(&self) -> Option<Vec<Cow<'_, str>>> {
        let labels = self.inner.select_labels;
        if labels.is_null() {
            return None;
        }
        let len = count(self.inner.menu.num_candidates).min(count(self.inner.menu.page_size));
        if len == 0 {
            return Some(Vec::new());
        }
        // SAFETY: librime allocates page_size entries when labels is non-null;
        // expose only the labels for actual candidates on this page.
        let labels = unsafe { std::slice::from_raw_parts(labels, len) };
        Some(
            labels
                .iter()
                .map(|&label| {
                    // SAFETY: the snapshot owns every label string in the array.
                    unsafe { native_text(self, label).unwrap_or_default() }
                })
                .collect(),
        )
    }
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Composition<'a> {
    pub length: usize,
    pub cursor_pos: usize,
    pub sel_start: usize,
    pub sel_end: usize,
    pub preedit: Option<&'a str>,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Menu<'a> {
    pub page_size: usize,
    pub page_no: usize,
    pub is_last_page: bool,
    pub highlighted_candidate_index: usize,
    pub num_candidates: usize,
    pub candidates: Vec<Candidate<'a>>,
    pub select_keys: Option<Cow<'a, str>>,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Candidate<'a> {
    pub text: Cow<'a, str>,
    pub comment: Option<Cow<'a, str>>,
}

fn count(value: c_int) -> usize {
    usize::try_from(value).unwrap_or_default()
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // SAFETY: this snapshot is released exactly once with its matching
        // native free_context operation while its engine is still live.
        unsafe {
            rime_api_call!(self._engine.api(), free_context, &mut self.inner);
        }
    }
}

#[derive(Debug)]
pub struct Commit<'engine> {
    _engine: &'engine Engine,
    inner: RimeCommit,
}

impl Commit<'_> {
    pub fn text(&self) -> Cow<'_, str> {
        // SAFETY: get_commit allocated this string for this owned snapshot.
        unsafe { native_text(self, self.inner.text) }.unwrap_or_default()
    }
}

impl Drop for Commit<'_> {
    fn drop(&mut self) {
        // SAFETY: this snapshot is released exactly once with its matching
        // native free_commit operation while its engine is still live.
        unsafe {
            rime_api_call!(self._engine.api(), free_commit, &mut self.inner);
        }
    }
}

#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Status<'engine> {
    #[cfg_attr(feature = "serde", serde(skip))]
    _engine: &'engine Engine,
    #[cfg_attr(feature = "serde", serde(skip))]
    inner: RimeStatus,
    pub is_disabled: bool,
    pub is_composing: bool,
    pub is_ascii_mode: bool,
    pub is_full_shape: bool,
    pub is_simplified: bool,
    pub is_traditional: bool,
    pub is_ascii_punct: bool,
}

impl<'engine> Status<'engine> {
    fn from_rime(raw: RimeStatus, engine: &'engine Engine) -> Self {
        Status {
            _engine: engine,
            inner: raw,
            is_disabled: raw.is_disabled != 0,
            is_composing: raw.is_composing != 0,
            is_ascii_mode: raw.is_ascii_mode != 0,
            is_full_shape: raw.is_full_shape != 0,
            is_simplified: raw.is_simplified != 0,
            is_traditional: raw.is_traditional != 0,
            is_ascii_punct: raw.is_ascii_punct != 0,
        }
    }

    pub fn schema_id(&self) -> Cow<'_, str> {
        // SAFETY: get_status allocated this string for this owned snapshot.
        unsafe { native_text(self, self.inner.schema_id) }.unwrap_or_default()
    }

    pub fn schema_name(&self) -> Cow<'_, str> {
        // SAFETY: get_status allocated this string for this owned snapshot.
        unsafe { native_text(self, self.inner.schema_name) }.unwrap_or_default()
    }
}

impl Drop for Status<'_> {
    fn drop(&mut self) {
        // SAFETY: this snapshot is released exactly once with its matching
        // native free_status operation while its engine is still live.
        unsafe {
            let _ = rime_api_call!(self._engine.api(), free_status, &mut self.inner);
        }
    }
}
