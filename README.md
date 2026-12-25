# rime-api-xbuild

Safe Rust bindings for librime. Native SDK setup is handled by
[`librime-sys-xbuild`](https://docs.rs/librime-sys-xbuild); no vendored bindings
are needed in the application.

```sh
cargo add rime-api-xbuild
```

Import it as `rime_api`. Migrating from upstream `rime-api` 0.12.2?
See the [0.13.0 release notes](https://github.com/rime-rs/librime-rs/releases/tag/v0.13.0).

## Try the demo

From this repository, provide an existing Rime shared-data directory, a separate
writable user-data directory, and a schema ID available in that data:

```sh
cargo run --locked --example demo -- <shared-data-dir> <user-data-dir> <schema-id>
```

Type a key sequence to see the preedit and candidate page. Try `:select 2`
to select the second candidate on that page, or `print candidate list` to
inspect the full list. Type `:help` for all commands.

For a candidate panel, read the [current page] with `context.menu()`.
Use [range reads] instead when the UI needs to scroll or prefetch across pages.
See the [Rust API reference] for a session example and method contracts.
The [API coverage guide](docs/api-coverage.md) maps native functions to Rust
methods and lists the remaining gaps.

## Test

```sh
cargo test --locked --all-features
cargo clippy --locked --all-targets --all-features -- -D warnings
```

## Package the demo

On Windows, a fresh build stages matching runtime DLLs next to the example.
Include those DLLs if you distribute the executable separately.

On Unix, use a matching locally installed SDK:

```sh
sh scripts/package-demo.sh /path/to/rime/dist ./demo-dist
```

The package contains the real versioned library, not a cache symlink. The
executable searches its own directory for it. Schemas and system libraries
are not bundled.

[Rust API reference]: https://docs.rs/rime-api-xbuild/latest/rime_api/
[current page]: https://docs.rs/rime-api-xbuild/latest/rime_api/struct.Context.html#method.menu
[range reads]: https://docs.rs/rime-api-xbuild/latest/rime_api/struct.Session.html#method.candidates

## Acknowledgements

This project is derived from [librime-rs](https://github.com/bczhc/librime-rs), originally written by [Zhai Can (bczhc)](https://github.com/bczhc).
Thanks to the original author and all upstream contributors.
The original MIT/Apache-2.0 licensing and copyright notices are retained.
