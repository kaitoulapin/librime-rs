# rime-api-xbuild

Safe Rust bindings for the maintainer's
[librime fork](https://github.com/kaitoulapin/librime). Native SDK setup is handled by
[`librime-sys-xbuild`](https://docs.rs/librime-sys-xbuild); no vendored bindings
are needed in the application.

> **Default SDK and compatibility policy:** This crate uses the maintainer's
> fork SDK through `librime-sys-xbuild`, not the official upstream distribution.
> It includes patches that have not been submitted to upstream, and behavior
> may differ from upstream librime. Development prioritizes the fork's
> requirements; upstream compatibility is not a primary goal or a guarantee.
> [Using an official upstream SDK](#use-an-official-upstream-sdk) is an explicit,
> best-effort choice.

```sh
cargo add rime-api-xbuild
```

Import it as `rime_api`. Migrating from upstream `rime-api` 0.12.2?
See the [0.13.0 release notes](https://github.com/rime-rs/librime-rs/releases/tag/v0.13.0).

## Use an official upstream SDK

Applications do not need to depend on the raw sys crate directly. Obtain the SDK
from [official librime releases](https://github.com/rime/librime/releases) or build
[upstream librime](https://github.com/rime/librime) yourself. Use the matching
shared SDK for Cargo's target, containing native headers, link library and runtime
libraries. Configure the sys crate through the environment before building your
application.

PowerShell:

```powershell
Remove-Item Env:LIBRIME_SYS_SOURCE_REF -ErrorAction SilentlyContinue
Remove-Item Env:LIBRIME_VERSION -ErrorAction SilentlyContinue
$env:LIBRIME_SYS_LINK = "shared"
$env:LIBRIME_SYS_SDK_DIR = "C:\path\to\upstream-librime\dist"
cargo build --target-dir target/upstream
```

Unix:

```sh
unset LIBRIME_SYS_SOURCE_REF LIBRIME_VERSION
LIBRIME_SYS_LINK=shared LIBRIME_SYS_SDK_DIR=/path/to/upstream-librime \
    cargo build --target-dir target/upstream
```

Alternatively, configure `LIBRIME_INCLUDE_DIR` and `LIBRIME_LIB_DIR` for a
system installation. See the
[sys crate's SDK selection guide](https://github.com/rime-rs/librime-sys#use-an-official-upstream-sdk)
for precedence, layouts, runtime requirements and how to restore the default SDK.
Setting only `LIBRIME_SYS_MODE=source` or `LIBRIME_SYS_SOURCE_REF` still builds
the fork. Its `upstream-sync` branch is not the official upstream distribution.

The supplied SDK must provide the API/ABI required by this crate. Future versions
may depend on fork-only functionality; successful compilation alone does not
guarantee identical engine behavior. Keep the native SDK and its corresponding
runtime libraries together. The safe Rust API remains the recommended application
interface regardless of SDK selection.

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
