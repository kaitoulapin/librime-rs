# Development guidelines

This repository owns the safe Rust API for librime. Keep raw bindings, native
SDK acquisition, and linking in `librime-sys-xbuild`; don't make API users
configure those details to use a safe wrapper.

## API and FFI

- Prioritize the maintained librime fork and its requirements. Upstream
  compatibility is best effort, not a primary design goal; document intentional
  divergences and any fork-only API/ABI requirements.
- Design for Rust callers rather than mirroring every C entry point. Before
  wrapping one, check ownership, invalidation, and the native return contract.
  Keep existing public behavior unless changing it is intentional and documented.
- Keep raw pointers and `unsafe` inside the implementation. Use RAII for native
  resources and tie borrows to their real owner. Copy data into Rust-owned values
  when native calls can invalidate it before the caller is done.
- Keep each `unsafe` block narrow and explain in a `SAFETY:` comment why its
  preconditions hold. Check ABI slot availability and validate inputs before
  crossing the FFI boundary. Don't run user callbacks while holding an internal lock.

## Documentation

- Keep the README focused on getting started. Put public API contracts in
  rustdoc: effects, units and index bases, lifetimes, and failure behavior.
  Use compilable examples where they clarify how APIs fit together.
- Use readable error messages that identify the operation and include useful
  context. Preserve underlying errors where available; don't invent a cause
  when librime only reports failure. Internal comments should explain why.

## Verification and commits

- Follow the checks in `.github/workflows/ci.yml`. For behavior changes, cover
  success and relevant edge cases, and test default and all features when
  applicable. For rustdoc changes, check links and doctests. Report which
  checks and platforms actually ran.
- Keep commits focused and use `type(scope): description`. Don't mix
  unrelated refactors into a behavior change.
