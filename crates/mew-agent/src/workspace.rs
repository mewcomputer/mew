use std::ffi::OsString;
use std::path::{Path, PathBuf};
use tokio::sync::{mpsc, oneshot};

use mew_hooks::PermissionDecision;

use super::{Agent, AgentEvent};

/// Canonicalize `path`, resolving symlinks and `..` even when the leaf does not
/// yet exist. Walks upward until an existing ancestor is found, canonicalizes
/// that ancestor, then appends normalized trailing components.
/// Returns `None` if trailing components contain `..` that escape above root.
pub(crate) fn canonicalize_with_ancestor(path: &Path) -> Option<PathBuf> {
    if let Ok(canon) = path.canonicalize() {
        return Some(canon);
    }
    let mut existing = path.to_path_buf();
    let mut tail: Vec<OsString> = Vec::new();
    while !existing.exists() {
        let name = existing.file_name()?.to_os_string();
        tail.push(name);
        if !existing.pop() {
            return None;
        }
    }
    let mut canon = existing.canonicalize().ok()?;
    for seg in tail.into_iter().rev() {
        if seg == "." {
            continue;
        } else if seg == ".." {
            if !canon.pop() {
                return None;
            }
        } else {
            canon.push(seg);
        }
    }
    Some(canon)
}

impl Agent {
    /// True if `path` (canonicalized, resolving symlinks and `..`) is within
    /// any workspace root or session allowance.
    async fn is_within_workspace(&self, path: &Path) -> bool {
        let Some(canon_path) = canonicalize_with_ancestor(path) else {
            return false;
        };
        if self.workspace_roots.iter().any(|root| {
            canonicalize_with_ancestor(root)
                .is_some_and(|canon_root| canon_path.starts_with(&canon_root))
        }) {
            return true;
        }
        let allowances = self.workspace_allowances.lock().await;
        allowances.iter().any(|a| {
            canonicalize_with_ancestor(a).is_some_and(|canon_a| canon_path.starts_with(&canon_a))
        })
    }

    /// Check workspace containment for a tool path. If outside all roots
    /// and session allowances, request user approval. Returns `Err` with an
    /// error message if denied.
    ///
    /// Dangerous mode bypasses this tier. Its only possible outcome is a
    /// prompt, and Dangerous means "never ask" — the permission engine's own
    /// tiers short-circuit the same way. Every other mode (including
    /// Permissive, which still honors the secret-file guard) asks.
    pub(crate) async fn ensure_workspace_path(
        &self,
        tool_name: &str,
        tool_path: &Path,
        ev_tx: &mpsc::Sender<AgentEvent>,
    ) -> Result<(), String> {
        if self.permission_mode() == mew_hooks::PermissionMode::Dangerous
            || self.is_within_workspace(tool_path).await
        {
            return Ok(());
        }
        if matches!(tool_name, "read" | "grep")
            && self
                .provider
                .allows_readonly_spill_path(self.session_id, tool_path)
                .await
        {
            return Ok(());
        }

        // Outside workspace — request permission for the containing directory.
        let dir = tool_path.parent().unwrap_or(tool_path).to_path_buf();

        let (tx, rx) = oneshot::channel();
        let _ = ev_tx
            .send(AgentEvent::WorkspacePermissionRequest {
                path: dir.clone(),
                tx,
            })
            .await;

        let decision = tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => return Err("cancelled".into()),
            result = rx => result,
        };
        match decision {
            Ok(PermissionDecision::AllowOnce) => Ok(()),
            Ok(PermissionDecision::AllowSession) => {
                if let Some(canon_dir) = canonicalize_with_ancestor(&dir) {
                    self.workspace_allowances.lock().await.insert(canon_dir);
                } else {
                    self.workspace_allowances.lock().await.insert(dir);
                }
                Ok(())
            }
            _ => Err("path outside workspace (permission denied)".into()),
        }
    }

    /// Extract all path arguments from tool input, if this tool operates on files.
    pub(crate) fn workspace_paths_for_tool(
        &self,
        tool_name: &str,
        input: &serde_json::Value,
    ) -> Vec<PathBuf> {
        match tool_name {
            "read" | "write" | "edit_str_replace" => input
                .get("path")
                .and_then(|v| v.as_str())
                .map(PathBuf::from)
                .into_iter()
                .collect(),
            "edit_hashline" => {
                let mut paths = Vec::new();
                if let Some(p) = input.get("path").and_then(|v| v.as_str()) {
                    paths.push(PathBuf::from(p));
                }
                if let Some(patch_text) = input.get("patch").and_then(|v| v.as_str()) {
                    if let Ok(patch) = mew_hashline::Patch::parse(patch_text) {
                        for section in patch.sections {
                            paths.push(PathBuf::from(section.path));
                            if let Some(mew_hashline::types::FileOp::Move { dest }) =
                                section.file_op
                            {
                                paths.push(PathBuf::from(dest));
                            }
                        }
                    } else {
                        // Fail closed when patch headers cannot be parsed: extract `[path...]` headers.
                        for line in patch_text.lines() {
                            let trimmed = line.trim();
                            if let Some(rest) = trimmed.strip_prefix('[') {
                                if let Some(inner) = rest.strip_suffix(']') {
                                    let p = inner.split('#').next().unwrap_or("").trim();
                                    if !p.is_empty() {
                                        paths.push(PathBuf::from(p));
                                    }
                                }
                            }
                        }
                    }
                }
                paths
            }
            "glob" | "grep" => {
                let s = input.get("path").and_then(|v| v.as_str()).unwrap_or(".");
                vec![PathBuf::from(s)]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalize_with_ancestor_resolves_traversal_and_missing_leaf() {
        let outside = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let canon_root = root.path().canonicalize().unwrap();
        let canon_outside = outside.path().canonicalize().unwrap();

        let escaped = root
            .path()
            .join("..")
            .join(outside.path().file_name().unwrap())
            .join("new_file.txt");
        let resolved = canonicalize_with_ancestor(&escaped).unwrap();
        assert!(resolved.starts_with(&canon_outside));
        assert!(!resolved.starts_with(&canon_root));

        #[cfg(unix)]
        {
            let link_dir = root.path().join("sym");
            std::os::unix::fs::symlink(outside.path(), &link_dir).unwrap();
            let through_link = link_dir.join("new_file.txt");
            let resolved_link = canonicalize_with_ancestor(&through_link).unwrap();
            assert!(resolved_link.starts_with(&canon_outside));
            assert!(!resolved_link.starts_with(&canon_root));
        }
    }
}
