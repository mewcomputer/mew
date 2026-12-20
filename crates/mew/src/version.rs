//! Build-time version identity.
//!
//! `build.rs` stamps `MEW_GIT_HASH` and `MEW_DISPLAY_VERSION` into the binary
//! so `mew --version` and daemon diagnostics identify the exact build (including
//! nightly pre-release versions passed via `MEW_BUILD_VERSION`).

/// Short git revision of this build: `3f2a1b9`, `3f2a1b9-dirty` when the
/// tree had uncommitted changes at build time, or `unknown` when git
/// wasn't available.
pub fn git_rev() -> &'static str {
    env!("MEW_GIT_HASH")
}

/// Display version shown by `mew --version`.
pub fn display() -> &'static str {
    env!("MEW_DISPLAY_VERSION")
}
