use std::os::raw::c_int;

use librime_sys::RimeCandidateListIterator;

use crate::Session;
use crate::errors::{Error, Result};
use crate::ffi::{native_text, rime_api_call};

/// A candidate whose text can be kept after the input changes or the session closes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct OwnedCandidate {
    /// Candidate text.
    pub text: String,
    /// Optional annotation from the schema.
    pub comment: Option<String>,
}

impl Session<'_> {
    /// Copies up to `limit` candidates starting at the zero-based index `start`
    /// in the full candidate list, independently of the visible page.
    ///
    /// Returns fewer candidates at the end, or an empty vector if there is no
    /// menu, the start is past the end, or the limit is zero. Does not select
    /// or highlight a candidate. Invalid UTF-8 is replaced for display.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid session, a range outside librime's
    /// signed index space, or a native candidate missing its text.
    pub fn candidates(&self, start: usize, limit: usize) -> Result<Vec<OwnedCandidate>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let invalid_range = || Error::InvalidCandidateRange { start, limit };
        let start_index = c_int::try_from(start).map_err(|_| invalid_range())?;
        start
            .checked_add(limit - 1)
            .and_then(|last| c_int::try_from(last).ok())
            .ok_or_else(invalid_range)?;
        if !self.is_valid() {
            return Err(Error::SessionNotExists);
        }
        let Some(mut iter) = NativeCandidates::start(self, start_index) else {
            return Ok(Vec::new());
        };
        let mut candidates = Vec::new();
        for _ in 0..limit {
            let Some(candidate) = iter.next_owned()? else {
                break;
            };
            candidates.push(candidate);
        }
        Ok(candidates)
    }
}

// Librime borrows its live menu here. The guard never escapes the synchronous
// read, and we do not run application callbacks while walking the menu.
struct NativeCandidates<'s, 'engine> {
    session: &'s Session<'engine>,
    raw: RimeCandidateListIterator,
}

impl<'s, 'engine> NativeCandidates<'s, 'engine> {
    fn start(session: &'s Session<'engine>, index: c_int) -> Option<Self> {
        let mut raw = RimeCandidateListIterator::default();
        // SAFETY: the session is live, the index is nonnegative, and raw
        // is a writable iterator. A false return leaves nothing to release.
        let started = unsafe {
            rime_api_call!(
                session.engine().api(),
                candidate_list_from_index,
                session.native_id(),
                &mut raw,
                index
            )
        };
        (started != 0).then(|| Self { session, raw })
    }

    fn next_owned(&mut self) -> Result<Option<OwnedCandidate>> {
        // SAFETY: initialization succeeded. No session mutation or user
        // callback can run between iterator steps; the range bounds the index.
        if unsafe {
            rime_api_call!(
                self.session.engine().api(),
                candidate_list_next,
                &mut self.raw
            )
        } == 0
        {
            return Ok(None);
        }
        // SAFETY: a successful step owns these C strings until the next
        // step or drop. Copy both before advancing; no borrow escapes.
        let candidate = unsafe {
            let raw = &self.raw.candidate;
            OwnedCandidate {
                text: native_text(raw, raw.text)
                    .ok_or(Error::MissingCandidateText)?
                    .into_owned(),
                comment: native_text(raw, raw.comment).map(std::borrow::Cow::into_owned),
            }
        };
        Ok(Some(candidate))
    }
}

impl Drop for NativeCandidates<'_, '_> {
    fn drop(&mut self) {
        // SAFETY: only a successfully initialized guard reaches Drop, once.
        unsafe {
            rime_api_call!(
                self.session.engine().api(),
                candidate_list_end,
                &mut self.raw
            );
        }
    }
}
