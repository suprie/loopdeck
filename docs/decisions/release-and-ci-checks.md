# ADR — Release smoke tests and CI gates

**Status** Accepted

## Context

The desktop alpha supports the macOS arm64 disk image. Linux and Windows
release builds expose packaging regressions. The [release pipeline](../release-pipeline.md)
and [distribution contract](../alpha-distribution.md) define artifact support
and the install, upgrade, reinstall, and rollback guarantees.

## Decision

- Keep macOS signing disabled for the private alpha. Omit the Apple signing
  variables while signing is disabled. GitHub Actions can interpolate a missing
  secret as an empty string, and the bundler treats an exported empty certificate
  as a certificate to import. The release pipeline documents the six settings
  needed to enable signing and notarization.
- Gate changes on macOS and Ubuntu so automated drafts receive the same checks
  and Linux-specific Tauri dependencies are exercised. Keep Clippy warnings
  fatal. Generate the TypeScript event contract from Rust before checking the
  committed bindings for drift. Run the export from `src-tauri` so its
  configured relative output path resolves to the checked-in bindings.
- Run release smoke tests entirely in a temporary directory. The hermetic mode
  uses distinct synthetic app builds to exercise replacement. Real-artifact
  mode validates the bundle and reuses it to exercise the same replacement
  steps. Both modes check user-state file contents and paths separately from the
  installed bundle. The token mode must stay owner-only, and registry recovery
  must restore the primary from the backup. Stop on the first broken invariant.
- Remove quarantine from the temporary app on macOS to model the supported
  install path. Keep the hermetic mode portable by skipping that step on other
  systems. Launch and recovery behavior still require manual GUI sign-off.
