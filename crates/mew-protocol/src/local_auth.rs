//! Shared helpers for local TCP bearer-token auth, private file writes,
//! and constant-time secret comparison.

use std::io::Write;
use std::path::{Path, PathBuf};

/// Compare two byte slices without short-circuiting on content differences.
/// Length differences still branch after comparing lengths (secret tokens in
/// this codebase are fixed-length hex or digests).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Generate a 256-bit CSPRNG token encoded as 64 lowercase hex characters.
pub fn generate_hex_token_256() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut urandom = std::fs::File::open("/dev/urandom")?;
        urandom.read_exact(&mut bytes)?;
    }
    #[cfg(not(unix))]
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "CSPRNG token generation requires Unix /dev/urandom",
        ));
    }
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(hex_nibble(byte >> 4));
        out.push(hex_nibble(byte & 0x0f));
    }
    Ok(out)
}

fn hex_nibble(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'a' + (n - 10)) as char,
        _ => unreachable!(),
    }
}

/// Resolve the data directory without pulling in `mew-config`/`etcetera`.
/// Mirrors `mew_config::paths::data_dir()` on Unix/Windows.
fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("MEW_DATA_DIR") {
        return PathBuf::from(p);
    }
    #[cfg(unix)]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("mew");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home).join(".local").join("share").join("mew");
        }
    }
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(appdata).join("mew");
        }
    }
    PathBuf::from(".").join("data").join("mew")
}

/// Path to the `0o600` bearer-token file for a loopback TCP daemon listener.
pub fn local_tcp_token_path(port: u16) -> PathBuf {
    data_dir().join(format!("daemon-tcp-{port}.token"))
}

/// Read the trimmed local TCP bearer token for `port`, if present.
pub fn read_local_tcp_token(port: u16) -> Option<String> {
    let raw = std::fs::read_to_string(local_tcp_token_path(port)).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Extract the TCP port if `url` points to a loopback `ws://`/`wss://` host.
pub fn loopback_port(url: &str) -> Option<u16> {
    let rest = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("wss://"))?;
    let authority = rest.split('/').next()?;
    if authority.starts_with('[') {
        let (host, after) = authority.split_once(']')?;
        if host != "[::1" {
            return None;
        }
        after.strip_prefix(':')?.parse::<u16>().ok()
    } else {
        let (host, port_str) = authority.rsplit_once(':')?;
        if host != "127.0.0.1" && !host.eq_ignore_ascii_case("localhost") {
            return None;
        }
        port_str.parse::<u16>().ok()
    }
}

/// Atomically write `bytes` to `path` via a sibling temp file created with
/// `0o600` permissions on Unix before any secret bytes are written.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_name = format!(
        ".{}.tmp.{pid}.{nanos}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
    );
    let tmp = path.with_file_name(tmp_name);
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_checks_equality_and_length() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreu"));
        assert!(!constant_time_eq(b"secret", b"secret!"));
    }

    #[test]
    fn loopback_port_matches_only_loopback_hosts() {
        assert_eq!(loopback_port("ws://127.0.0.1:25566"), Some(25566));
        assert_eq!(loopback_port("ws://localhost:8080/ws"), Some(8080));
        assert_eq!(loopback_port("ws://[::1]:9000/"), Some(9000));
        assert_eq!(loopback_port("ws://example.com:25566"), None);
        assert_eq!(loopback_port("ws://192.168.1.1:25566"), None);
        assert_eq!(loopback_port("ws://unix:/tmp/mew.sock"), None);
    }

    #[cfg(unix)]
    #[test]
    fn write_private_file_creates_with_0600() {
        use std::os::unix::fs::PermissionsExt;
        let nonce = generate_hex_token_256().unwrap();
        assert_eq!(nonce.len(), 64);
        let dir = std::env::temp_dir().join(format!("mew-local-auth-test-{nonce}"));
        let path = dir.join("secret.token");
        write_private_file(&path, nonce.as_bytes()).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), nonce);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
