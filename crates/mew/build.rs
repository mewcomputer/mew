//! Embeds the git revision of this checkout into the binary as
//! `MEW_GIT_HASH` (`<short-hash>-dirty` when the tree has uncommitted
//! changes, or `unknown` when git isn't available), and builds
//! `MEW_DISPLAY_VERSION` for `mew --version` (using `MEW_BUILD_VERSION` when
//! set by nightly/release builds, otherwise `CARGO_PKG_VERSION`).
//!
//! No `rerun-if-changed` directives are emitted for source files, so cargo
//! re-runs this script whenever any file in the package changes; the hash can
//! lag a bare `git commit` that touches nothing else until the next rebuild.

fn main() {
    println!("cargo:rerun-if-env-changed=MEW_BUILD_VERSION");
    let short = git(&["rev-parse", "--short", "HEAD"]);
    let dirty = git(&["status", "--porcelain"]).map(|s| !s.is_empty());
    let rev = match (short, dirty) {
        (Some(h), Some(true)) => format!("{h}-dirty"),
        (Some(h), _) => h,
        (None, _) => "unknown".to_string(),
    };
    let base = std::env::var("MEW_BUILD_VERSION")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let display = if rev == "unknown" {
        base
    } else {
        format!("{base} ({rev})")
    };
    println!("cargo:rustc-env=MEW_GIT_HASH={rev}");
    println!("cargo:rustc-env=MEW_DISPLAY_VERSION={display}");
}

fn git(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
