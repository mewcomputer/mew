use serde::{Deserialize, Serialize};

/// Longest prompt or reply snippet a [`TurnSummary`] carries, in characters.
pub const TURN_SUMMARY_TEXT_LIMIT: usize = 300;

/// One turn's preview text, numbered by position in the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSummary {
    /// Id of the turn's first message. Stable across pages, so a frontend can
    /// use it to key ticks, bookmarks, and scroll targets.
    pub id: String,
    /// Zero-based ordinal of the turn within the session.
    pub index: usize,
    /// Messages in the turn, so a minimap can space ticks by turn size.
    pub message_count: usize,
    /// Opening text of the user message.
    pub prompt: String,
    /// Opening text of the turn's assistant messages, joined in order.
    pub reply: String,
}

/// Runtime choices persisted independently of history and usage metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPolicy {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub persona: Option<String>,
    pub thinking_variant: Option<String>,
    pub permission_mode: String,
}

/// Cumulative token usage and cost accumulated over a session's lifetime.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost: f64,
    pub turns: u32,
}

impl SessionUsage {
    /// Add a single message's usage delta.
    pub fn add_message(
        &mut self,
        input: u64,
        output: u64,
        cache_read: u64,
        cache_write: u64,
        cost: f64,
    ) {
        self.input_tokens += input;
        self.output_tokens += output;
        self.cache_read_tokens += cache_read;
        self.cache_write_tokens += cache_write;
        self.cost += cost;
    }

    /// Increment the turn counter (called once per completed turn).
    pub fn add_turn(&mut self) {
        self.turns += 1;
    }
}

/// Cumulative diff stats accumulated over a session's lifetime.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChangeStats {
    /// Total lines added across all file writes/edits.
    pub added: u64,
    /// Total lines removed across all file writes/edits.
    pub removed: u64,
    /// Distinct file paths that were modified.
    #[serde(default)]
    pub files: Vec<String>,
}

impl ChangeStats {
    /// Merge a single file delta into the cumulative stats.
    pub fn apply_delta(&mut self, path: &str, added: u64, removed: u64) {
        self.added += added;
        self.removed += removed;
        if !self.files.iter().any(|f| f == path) {
            self.files.push(path.to_string());
        }
    }
}
