//! Built-in prompt templates for context checkpoint compaction.

/// System prompt sent to the model when summarizing compacted conversation
/// history into a handoff checkpoint.
pub fn prompt() -> &'static str {
    crate::vfs::read_builtin("compact/prompt")
        .expect("resources/compact/prompt.md must be embedded")
        .trim()
}

/// Prefix prepended when re-injecting a compacted handoff summary into the
/// model-facing conversation history.
pub fn summary_prefix() -> &'static str {
    crate::vfs::read_builtin("compact/summary_prefix")
        .expect("resources/compact/summary_prefix.md must be embedded")
        .trim()
}
