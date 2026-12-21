# rime-api: Xmake SDK edition

A Rust wrapper around librime's C API, using the published
`librime-sys-xbuild` 0.5.0-xbuild.2 crate for native SDK provisioning. The application does
not need a vendored copy of the bindings.

```sh
cargo test --locked --all-features
cargo run --locked --example demo -- <shared-data-dir> <user-data-dir> <schema-id>
```

Supply Rime schema data separately. The demo uses an explicit writable user
directory; it does not touch the defaults of an installed input method.
Type a key sequence, then `:select` to select the first candidate, or
`:commit` to commit the current composition.

`Engine` owns process-wide initialization and finalization. Sessions borrow
the engine and release their native handles on drop; objects returned by Rime
also retain that borrow. Create at most one engine at a time. Notification
callbacks can run on Rime's maintenance thread; keep the callbacks short and
do not call back into the engine from them.

On Windows, a fresh build stages the SDK DLLs next to the example executable.
If distributing the executable separately, include its matching runtime DLLs.

To package the Unix example with a matching locally installed SDK:

```sh
sh scripts/package-demo.sh /path/to/rime/dist ./demo-dist
```

The package contains the executable and the real versioned library file, not
a build-cache symlink. The executable searches its own directory at runtime.
This is a native build and does not bundle schemas or system libraries.
