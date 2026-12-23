use std::borrow::Cow;
use std::ffi::{CStr, c_char, c_int};
use std::{marker::PhantomData, ptr::NonNull};

use librime_sys::{RimeCommit, RimeContext, RimeStatus, rime_struct};
#[cfg(feature = "serde")]
use serde::Serialize;

use crate::errors::{Error, Result};
use crate::ffi::{native_cstr, native_text};
use crate::{RuntimeRef, Session, SessionId};

impl<'engine> Session<'engine> {
    pub fn context(&self) -> Option<Context<'engine>> {
        self.engine()
            .runtime_ref()
            .context(self.id())
            .ok()
            .flatten()
    }

    /// Retrieves and clears the last committed text; does not commit composition.
    pub fn take_commit(&self) -> Option<Commit<'engine>> {
        self.engine()
            .runtime_ref()
            .take_commit(self.id())
            .ok()
            .flatten()
    }

    pub fn status(&self) -> Result<Status<'engine>> {
        self.engine()
            .runtime_ref()
            .status(self.id())?
            .ok_or(Error::GetStatus)
    }
}

impl<'a> RuntimeRef<'a> {
    /// Reads an owned native context, released when the snapshot is dropped.
    /// Returns None when librime cannot supply a context for the session.
    #[inline]
    pub fn context(self, id: SessionId) -> Result<Option<Context<'a>>> {
        let get = self
            .api()
            .get_context
            .ok_or(Error::MissingApi("get_context"))?;
        let free = self
            .api()
            .free_context
            .ok_or(Error::MissingApi("free_context"))?;
        rime_struct!(context: RimeContext);
        // SAFETY: the borrowed runtime is live and the output is initialized.
        if unsafe { get(self.native_id(id), &mut context) } == 0 {
            return Ok(None);
        }
        Ok(Some(Context {
            inner: context,
            _runtime: self,
            free,
        }))
    }

    /// Retrieves and clears the last commit, if present.
    #[inline]
    pub fn take_commit(self, id: SessionId) -> Result<Option<Commit<'a>>> {
        let get = self
            .api()
            .get_commit
            .ok_or(Error::MissingApi("get_commit"))?;
        let free = self
            .api()
            .free_commit
            .ok_or(Error::MissingApi("free_commit"))?;
        rime_struct!(commit: RimeCommit);
        // SAFETY: the borrowed runtime is live and the output is initialized.
        if unsafe { get(self.native_id(id), &mut commit) } == 0 {
            return Ok(None);
        }
        Ok(Some(Commit {
            inner: commit,
            _runtime: self,
            free,
        }))
    }

    /// Reads an owned status snapshot, or None if librime cannot supply it.
    #[inline]
    pub fn status(self, id: SessionId) -> Result<Option<Status<'a>>> {
        let get = self
            .api()
            .get_status
            .ok_or(Error::MissingApi("get_status"))?;
        let free = self
            .api()
            .free_status
            .ok_or(Error::MissingApi("free_status"))?;
        rime_struct!(status: RimeStatus);
        // SAFETY: the borrowed runtime is live and the output is initialized.
        if unsafe { get(self.native_id(id), &mut status) } == 0 {
            return Ok(None);
        }
        Ok(Some(Status::from_rime(status, self, free)))
    }
}

/// A NUL-terminated string borrowed from an owned snapshot. Use
/// [Self::as_c_str] for the original bytes, or [Self::as_ptr] for synchronous
/// interoperability without scanning the string. It cannot outlive its snapshot.
#[derive(Clone, Copy, Debug)]
pub struct SnapshotText<'a> {
    ptr: NonNull<c_char>,
    _borrow: PhantomData<&'a CStr>,
}

impl<'a> SnapshotText<'a> {
    // SAFETY: the snapshot owner retains valid, NUL-terminated storage.
    unsafe fn from_ptr(_owner: &'a impl Sized, ptr: *const c_char) -> Option<Self> {
        NonNull::new(ptr.cast_mut()).map(|ptr| Self {
            ptr,
            _borrow: PhantomData,
        })
    }

    /// Reads the unmodified bytes, including potentially invalid UTF-8.
    #[inline]
    pub fn as_c_str(self) -> &'a CStr {
        // SAFETY: the constructor ties the live string to the owner's borrow.
        unsafe { CStr::from_ptr(self.ptr.as_ptr()) }
    }

    /// Pointer for synchronous foreign-language calls. It is read-only and
    /// must never be retained beyond the lifetime of the snapshot.
    #[inline]
    pub fn as_ptr(self) -> *const c_char {
        self.ptr.as_ptr()
    }
}

/// Zero-allocation composition view for applications forwarding native text.
/// Offsets are signed UTF-8 byte positions as reported by librime; negative
/// or invalid values must not be used as string indices.
#[derive(Debug)]
pub struct CompositionView<'a> {
    pub preedit: Option<SnapshotText<'a>>,
    pub length: i32,
    pub cursor_pos: i32,
    pub sel_start: i32,
    pub sel_end: i32,
}

/// Displayed page metadata without allocating a candidate vector.
/// Page and highlighted indices are zero-based native values.
#[derive(Debug, Clone, Copy)]
pub struct MenuInfo {
    pub num_candidates: usize,
    pub page_no: i32,
    pub highlighted: i32,
    pub is_last_page: bool,
}

/// One borrowed candidate. A schema may supply a text label or a selection
/// key byte. Hosts choose their own fallback when neither is present.
#[derive(Debug)]
pub struct CandidateView<'a> {
    pub text: Option<SnapshotText<'a>>,
    pub comment: Option<SnapshotText<'a>>,
    pub label: Option<SnapshotText<'a>>,
    pub selection_key: Option<u8>,
}

/// A snapshot of a session, owned by this value and freed by the engine's API.
/// Its borrowed strings cannot outlive the snapshot.
#[derive(Debug)]
pub struct Context<'engine> {
    _runtime: RuntimeRef<'engine>,
    inner: RimeContext,
    free: unsafe extern "C" fn(*mut RimeContext) -> c_int,
}

impl Context<'_> {
    /// Returns native preedit bytes and byte offsets without conversion or copying.
    #[inline]
    pub fn composition_view(&self) -> CompositionView<'_> {
        let c = &self.inner.composition;
        CompositionView {
            // SAFETY: this snapshot owns the optional NUL-terminated preedit.
            preedit: unsafe { SnapshotText::from_ptr(self, c.preedit) },
            length: c.length,
            cursor_pos: c.cursor_pos,
            sel_start: c.sel_start,
            sel_end: c.sel_end,
        }
    }

    /// Borrows the prospective committed text, if provided by the schema.
    #[inline]
    pub fn commit_preview(&self) -> Option<SnapshotText<'_>> {
        // SAFETY: this snapshot owns the optional NUL-terminated preview.
        unsafe { SnapshotText::from_ptr(self, self.inner.commit_text_preview) }
    }

    /// Returns metadata for the displayed page without allocating a vector.
    #[inline]
    pub fn menu_info(&self) -> MenuInfo {
        let menu = &self.inner.menu;
        let len = count(menu.num_candidates);
        let num_candidates = if menu.candidates.is_null() || len > count(menu.page_size) {
            0
        } else {
            len
        };
        MenuInfo {
            num_candidates,
            page_no: menu.page_no,
            highlighted: menu.highlighted_candidate_index,
            is_last_page: menu.is_last_page != 0,
        }
    }

    fn has_select_labels(&self) -> bool {
        let end = std::mem::offset_of!(RimeContext, select_labels) + size_of::<*const c_char>();
        let available = count(self.inner.data_size).saturating_add(size_of::<c_int>());
        available >= end && !self.inner.select_labels.is_null()
    }

    /// Returns a zero-based candidate on the displayed page, borrowing all
    /// text from this snapshot. Out-of-range indices return None.
    #[inline]
    pub fn candidate_at(&self, index: usize) -> Option<CandidateView<'_>> {
        if index >= self.menu_info().num_candidates {
            return None;
        }
        let raw = &self.inner;
        // SAFETY: the index is bounded by the native candidate allocation.
        let candidate = unsafe { &*raw.menu.candidates.add(index) };
        let label = if self.has_select_labels() {
            // SAFETY: labels have page_size entries and index is in range.
            unsafe { SnapshotText::from_ptr(self, *raw.select_labels.add(index)) }
        } else {
            None
        };
        let selection_key = if label.is_none() {
            // SAFETY: the optional selection key string belongs to this snapshot.
            unsafe { native_cstr(self, raw.menu.select_keys) }
                .and_then(|keys| keys.to_bytes().get(index).copied())
        } else {
            None
        };
        // SAFETY: candidate strings are owned by the native context snapshot.
        let (text, comment) = unsafe {
            (
                SnapshotText::from_ptr(self, candidate.text),
                SnapshotText::from_ptr(self, candidate.comment),
            )
        };
        Some(CandidateView {
            text,
            comment,
            label,
            selection_key,
        })
    }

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
        if !self.has_select_labels() {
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
            (self.free)(&mut self.inner);
        }
    }
}

#[derive(Debug)]
pub struct Commit<'engine> {
    _runtime: RuntimeRef<'engine>,
    inner: RimeCommit,
    free: unsafe extern "C" fn(*mut RimeCommit) -> c_int,
}

impl Commit<'_> {
    /// Borrows the original committed text without UTF-8 conversion.
    #[inline]
    pub fn text_view(&self) -> Option<SnapshotText<'_>> {
        // SAFETY: the commit owns the optional NUL-terminated text.
        unsafe { SnapshotText::from_ptr(self, self.inner.text) }
    }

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
            (self.free)(&mut self.inner);
        }
    }
}

#[cfg_attr(feature = "serde", derive(Serialize))]
pub struct Status<'engine> {
    #[cfg_attr(feature = "serde", serde(skip))]
    _runtime: RuntimeRef<'engine>,
    #[cfg_attr(feature = "serde", serde(skip))]
    inner: RimeStatus,
    #[cfg_attr(feature = "serde", serde(skip))]
    free: unsafe extern "C" fn(*mut RimeStatus) -> c_int,
    pub is_disabled: bool,
    pub is_composing: bool,
    pub is_ascii_mode: bool,
    pub is_full_shape: bool,
    pub is_simplified: bool,
    pub is_traditional: bool,
    pub is_ascii_punct: bool,
}

impl<'engine> Status<'engine> {
    fn from_rime(
        raw: RimeStatus,
        runtime: RuntimeRef<'engine>,
        free: unsafe extern "C" fn(*mut RimeStatus) -> c_int,
    ) -> Self {
        Status {
            _runtime: runtime,
            free,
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

    /// Borrows the original schema ID without UTF-8 conversion.
    #[inline]
    pub fn schema_id_view(&self) -> Option<SnapshotText<'_>> {
        // SAFETY: the status owns the optional NUL-terminated ID.
        unsafe { SnapshotText::from_ptr(self, self.inner.schema_id) }
    }

    /// Borrows the original schema name without UTF-8 conversion.
    #[inline]
    pub fn schema_name_view(&self) -> Option<SnapshotText<'_>> {
        // SAFETY: the status owns the optional NUL-terminated name.
        unsafe { SnapshotText::from_ptr(self, self.inner.schema_name) }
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
            let _ = (self.free)(&mut self.inner);
        }
    }
}
