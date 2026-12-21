# rime-api-xbuild

A Rust wrapper around librime's C API, using the published
`librime-sys-xbuild` 0.5.0-xbuild.3 crate for native SDK provisioning. The application does
not need a vendored copy of the bindings.

Install from crates.io with `cargo add rime-api-xbuild`. The Rust import path
remains `rime_api`. This fork is not a drop-in replacement for upstream
`rime-api` 0.12.2; see the changes in the [0.13.0 release notes](https://github.com/kaitoulapin/librime-rs/releases/tag/v0.13.0).

```sh
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features
cargo run --locked --example demo -- <shared-data-dir> <user-data-dir> <schema-id>
```

Supply Rime schema data separately. The demo uses an explicit writable user
directory; it does not touch the defaults of an installed input method.
Type a key sequence, then `:select` to select the first candidate, or
`:commit` to commit the current composition.

`Engine` owns process-wide initialization and finalization. Sessions borrow
the engine and release their native handles on drop; objects returned by Rime
also retain that borrow. Create at most one engine at a time, and do not mix
its lifecycle with calls into the raw sys crate. `Session::take_commit()`
reads and clears previously committed text; `commit_composition()` requests
an actual commit.

Call `Engine::take_notifications()` after native operations or from the event
loop. Notifications contain owned strings and an optional session ID. No
application callback runs while librime holds its lock. The queue retains the
latest 256 events and reports how many older ones were discarded.

Leave `Traits::set_modules` unset to load the native defaults. Calling it
replaces, rather than extends, the list; explicit lists normally include the
`default` module group. Unknown names are reported at engine initialization.
String setters return an error for interior NUL bytes. Text returned by the
native engine is borrowed for valid UTF-8 and decoded with replacement for
invalid bytes; preedit instead returns no text if the bytes cannot be decoded,
so its byte offsets are never applied to a lossy replacement string.

The frontend API provides `Engine::schemas()` (owned schema IDs and names)
and per-session `option()`, `set_option()`, `clear_composition()`,
`move_highlight_by_page(PageDirection::Next/Previous)`, and
`highlight_candidate_on_current_page()`. Candidate indices are zero-based
within the displayed page. Highlighting does not commit a candidate.
Use `Session::candidates(start, limit)` to read owned candidates by
full-list index, without moving the displayed page or the highlight.
Use `Session::select_candidate(index)` to select by that same full-list index.

Use `Session::input_state()` to read an owned raw-input snapshot, distinct
from the rendered preedit. `set_input()` moves the caret to the end;
`set_caret_byte_offset()` accepts UTF-8 byte boundaries in the current input.

On Windows, a fresh build stages the SDK DLLs next to the example executable.
If distributing the executable separately, include its matching runtime DLLs.

To package the Unix example with a matching locally installed SDK:

```sh
sh scripts/package-demo.sh /path/to/rime/dist ./demo-dist
```

The package contains the executable and the real versioned library file, not
a build-cache symlink. The executable searches its own directory at runtime.
This is a native build and does not bundle schemas or system libraries.
