//! Byte ranges into the append-only session log. The latest revision keeps
//! the original message's position, so a cursor stays valid across appends.

use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{ensure, Context, Result};
use mew_message::{Message, MessageId, TurnManifest};
use serde::Deserialize;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, BufReader};
use tokio::sync::Mutex;

/// Buffer size for synchronous transcript scans inside `spawn_blocking`.
const HISTORY_SCAN_BUFFER_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy)]
struct Record {
    id: MessageId,
    offset: u64,
    len: usize,
    /// Byte span of the record carrying this message's manifest, if any.
    /// Preserved across revisions that omit `assistant.manifest`.
    manifest_span: Option<(u64, usize)>,
    /// Whether this message opens a turn, recorded during the scan so page
    /// selection can avoid splitting a turn without re-reading the log.
    starts_turn: bool,
}

#[derive(Deserialize)]
struct ManifestRecord {
    id: MessageId,
    #[serde(default)]
    assistant: Option<ManifestAssistant>,
}

#[derive(Deserialize)]
struct ManifestAssistant {
    #[serde(default)]
    manifest: Option<TurnManifest>,
}

/// Whether a message opens a turn. Mirrors the transcript fold clients do: a
/// prompt with something to render starts a turn, while tool results (user
/// messages whose parts clients drop) stay inside the turn that produced them.
fn starts_turn(message: &Message) -> bool {
    if message.role == mew_message::Role::Assistant {
        return false;
    }
    message.parts.iter().any(|part| match part {
        mew_message::Part::Text(text) => !text.text.trim().is_empty(),
        mew_message::Part::Reasoning(reasoning) => !reasoning.text.trim().is_empty(),
        mew_message::Part::ToolResult(_) => false,
        _ => true,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileVersion {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

impl FileVersion {
    fn new(meta: &Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            device: meta.dev(),
            #[cfg(unix)]
            inode: meta.ino(),
        }
    }

    fn can_extend(&self, previous: &Self) -> bool {
        #[cfg(unix)]
        if self.device != previous.device || self.inode != previous.inode {
            return false;
        }

        self.len > previous.len
    }
}

#[derive(Default)]
struct ByteCount(usize);

impl Write for ByteCount {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(crate) struct HistoryIndex {
    version: Option<FileVersion>,
    offset: u64,
    rows: Vec<Record>,
    positions: HashMap<MessageId, usize>,
}

impl HistoryIndex {
    pub(crate) async fn load(file: &mut File) -> Result<(Self, Vec<Message>, HashSet<String>)> {
        let metadata = file.metadata().await?;
        let version = FileVersion::new(&metadata);
        let std_file = file.try_clone().await?.into_std().await;
        tokio::task::spawn_blocking(move || {
            let mut index = Self::default();
            let mut messages: Vec<Message> = Vec::new();
            let mut retained_base = 0usize;
            let mut accepted_requests = HashSet::new();
            index.scan_sync(std_file, version, |position, mut stored| {
                if let Some(request_id) = stored.prompt_request_id {
                    accepted_requests.insert(request_id);
                }
                if let Some(manifest) = stored
                    .message
                    .assistant
                    .as_mut()
                    .and_then(|meta| meta.manifest.as_mut())
                {
                    mew_agent::manifest::compact_manifest(manifest);
                }
                if position < retained_base {
                    return;
                }
                let local_position = position - retained_base;
                if local_position == messages.len() {
                    messages.push(stored.message);
                } else {
                    mew_session::preserve_manifest(&messages[local_position], &mut stored.message);
                    messages[local_position] = stored.message;
                }
                // Discard messages strictly before the latest clear or compaction
                // boundary while keeping all disk byte offsets in `index.rows`.
                if mew_agent::is_context_cleared_marker(&messages[local_position]) {
                    messages.drain(..=local_position);
                    retained_base = position + 1;
                } else if let Some(tail_start_id) =
                    messages[local_position]
                        .parts
                        .iter()
                        .find_map(|part| match part {
                            mew_message::Part::Compaction(compaction) => {
                                Some(compaction.tail_start_id)
                            }
                            _ => None,
                        })
                {
                    let keep_local = tail_start_id
                        .and_then(|id| {
                            messages[..local_position]
                                .iter()
                                .position(|message| message.id == id)
                        })
                        .unwrap_or(local_position);
                    if keep_local > 0 {
                        messages.drain(..keep_local);
                        retained_base += keep_local;
                    }
                }
            })?;
            Ok((index, messages, accepted_requests))
        })
        .await
        .context("history scan task failed")?
    }

    pub(crate) async fn refresh(
        index: &mut Arc<Self>,
        file: &mut File,
        metadata: &Metadata,
    ) -> Result<()> {
        let version = FileVersion::new(metadata);
        if index.version.as_ref() == Some(&version) {
            return Ok(());
        }
        if !index
            .version
            .as_ref()
            .is_some_and(|previous| version.can_extend(previous))
        {
            *index = Arc::new(Self::default());
        }
        let std_file = file.try_clone().await?.into_std().await;
        let mut owned = std::mem::take(Arc::make_mut(index));
        let updated = tokio::task::spawn_blocking(move || {
            owned.scan_sync(std_file, version, |_, _| {})?;
            Ok::<_, anyhow::Error>(owned)
        })
        .await
        .context("history refresh task failed")??;
        *Arc::make_mut(index) = updated;
        Ok(())
    }

    fn scan_sync(
        &mut self,
        mut file: std::fs::File,
        version: FileVersion,
        mut on_record: impl FnMut(usize, mew_session::StoredMessage),
    ) -> Result<()> {
        file.seek(SeekFrom::Start(self.offset))?;
        let mut input = std::io::BufReader::with_capacity(
            HISTORY_SCAN_BUFFER_BYTES,
            file.take(version.len - self.offset),
        );
        let mut line = Vec::new();
        loop {
            line.clear();
            let len = input.read_until(b'\n', &mut line)?;
            if len == 0 {
                ensure!(
                    self.offset == version.len,
                    "session transcript was truncated"
                );
                break;
            }
            let complete = line.last() == Some(&b'\n');
            if !complete {
                if let Err(error) = std::str::from_utf8(&line) {
                    if error.error_len().is_none() {
                        break;
                    }
                    return Err(error.into());
                }
            }
            if !line.iter().all(|byte| byte.is_ascii_whitespace()) {
                let stored = match serde_json::from_slice::<mew_session::StoredMessage>(&line) {
                    Ok(stored) => stored,
                    Err(error) if !complete && error.is_eof() => break,
                    Err(error) => return Err(error.into()),
                };
                let id = stored.message.id;
                let has_manifest = stored
                    .message
                    .assistant
                    .as_ref()
                    .is_some_and(|meta| meta.manifest.is_some());
                let manifest_span = if has_manifest {
                    Some((self.offset, len))
                } else {
                    self.positions
                        .get(&id)
                        .and_then(|&pos| self.rows.get(pos))
                        .and_then(|prev| prev.manifest_span)
                };
                let record = Record {
                    id,
                    offset: self.offset,
                    len,
                    manifest_span,
                    starts_turn: starts_turn(&stored.message),
                };
                let position = *self.positions.entry(id).or_insert(self.rows.len());
                if position == self.rows.len() {
                    self.rows.push(record);
                } else {
                    self.rows[position] = record;
                }
                on_record(position, stored);
            }
            self.offset += len as u64;
        }
        self.version = Some(version);
        Ok(())
    }
}

/// A fixed index and open log descriptor for one attachment or history request.
/// Revisions from the live model context are resolved by ID before disk reads.
pub(crate) struct HistorySnapshot {
    file: Option<BufReader<File>>,
    offset: Option<u64>,
    index: Arc<HistoryIndex>,
    live: Arc<Mutex<Vec<Message>>>,
    live_positions: HashMap<MessageId, usize>,
    pending: Vec<Message>,
}

impl HistorySnapshot {
    pub(crate) async fn new(
        file: Option<File>,
        index: Arc<HistoryIndex>,
        live: Arc<Mutex<Vec<Message>>>,
    ) -> Self {
        let mut live_positions = HashMap::new();
        let mut pending = Vec::new();
        for (position, message) in live.lock().await.iter().enumerate() {
            if index.positions.contains_key(&message.id) {
                live_positions.insert(message.id, position);
            } else {
                pending.push(message.clone());
            }
        }
        Self {
            file: file.map(BufReader::new),
            offset: None,
            index,
            live,
            live_positions,
            pending,
        }
    }
    /// Where a page that ends at `end` should begin. A page that starts inside a
    /// turn splits a fold: the row the reader already sees is re-labeled when
    /// the turn's earlier messages page in, so extend back to the turn's first
    /// message. `floor` bounds the extension, keeping a pathological turn from
    /// making a page unbounded.
    fn page_start(&self, first: usize, end: usize, floor: usize) -> usize {
        let floor = end.saturating_sub(floor);
        let mut position = first;
        loop {
            if self.starts_turn_at(position) {
                return position;
            }
            // No turn boundary inside the bound: keep the requested window
            // rather than inventing a start the transcript does not have.
            if position == floor || position == 0 {
                return first;
            }
            position -= 1;
        }
    }

    fn starts_turn_at(&self, position: usize) -> bool {
        match self.index.rows.get(position) {
            Some(row) => row.starts_turn,
            None => self
                .pending
                .get(position.saturating_sub(self.index.rows.len()))
                .is_some_and(starts_turn),
        }
    }

    pub(crate) async fn page(
        &mut self,
        before: usize,
        limit: usize,
    ) -> Result<(Vec<Message>, Option<usize>)> {
        self.page_with_manifests(before, limit, true).await
    }

    pub(crate) async fn page_with_manifests(
        &mut self,
        before: usize,
        limit: usize,
        include_manifests: bool,
    ) -> Result<(Vec<Message>, Option<usize>)> {
        let end = before.min(self.index.rows.len() + self.pending.len());
        let limit = limit.max(1);
        let first_candidate = self.page_start(end.saturating_sub(limit), end, limit * 4);
        let mut selected = Vec::with_capacity(end - first_candidate);
        let mut bytes: usize = 0;
        {
            let live = self.live.lock().await;
            for position in (first_candidate..end).rev() {
                let row = self.index.rows.get(position).copied();
                let revision = match row {
                    Some(row) => self
                        .live_positions
                        .get(&row.id)
                        .and_then(|&position| live.get(position))
                        .filter(|message| message.id == row.id),
                    None => Some(&self.pending[position - self.index.rows.len()]),
                };
                let len = match revision {
                    Some(message) => {
                        let mut counter = ByteCount::default();
                        serde_json::to_writer(&mut counter, message)?;
                        counter.0
                    }
                    None => row.expect("missing disk row").len,
                };
                // The byte cap is the only thing that can still cut a turn, and
                // it sits far above any page a normal turn produces.
                if !selected.is_empty() && bytes.saturating_add(len) > crate::HISTORY_PAGE_MAX_BYTES
                {
                    break;
                }
                bytes = bytes.saturating_add(len);
                selected.push((row, revision.cloned()));
            }
        }

        let start = end - selected.len();
        let mut messages = Vec::with_capacity(selected.len());
        let mut buffer = Vec::new();
        for (row, revision) in selected.into_iter().rev() {
            if let Some(message) = revision {
                messages.push(message);
                continue;
            }
            let row = row.expect("selected disk row");
            let file = self.file.as_mut().context("session transcript not open")?;
            if self.offset != Some(row.offset) {
                file.seek(SeekFrom::Start(row.offset)).await?;
            }
            buffer.resize(row.len, 0);
            file.read_exact(&mut buffer).await?;
            self.offset = Some(row.offset + row.len as u64);
            let mut message: Message = serde_json::from_slice(&buffer)?;
            ensure!(
                message.id == row.id,
                "session transcript changed while reading a page"
            );
            if include_manifests {
                if let (Some(meta), Some((m_offset, m_len))) =
                    (message.assistant.as_mut(), row.manifest_span)
                {
                    if meta.manifest.is_none() && m_offset != row.offset {
                        if self.offset != Some(m_offset) {
                            file.seek(SeekFrom::Start(m_offset)).await?;
                        }
                        buffer.resize(m_len, 0);
                        file.read_exact(&mut buffer).await?;
                        self.offset = Some(m_offset + m_len as u64);
                        let record: ManifestRecord = serde_json::from_slice(&buffer)?;
                        ensure!(
                            record.id == row.id,
                            "session transcript changed while reading a manifest"
                        );
                        meta.manifest = record.assistant.and_then(|assistant| assistant.manifest);
                    }
                }
            }
            messages.push(message);
        }
        Ok((messages, (start > 0).then_some(start)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mew_message::{CompactionPart, Part, PartBase, Role, TextPart, Time};

    fn text_message(session_id: mew_message::SessionId, role: Role, text: &str) -> Message {
        let id = MessageId::new();
        Message {
            id,
            session_id,
            role,
            parts: vec![Part::Text(TextPart {
                base: PartBase {
                    id: mew_message::PartId::new(),
                    message_id: id,
                    session_id,
                },
                text: text.into(),
                synthetic: false,
            })],
            time: Time {
                created: 1,
                completed: Some(2),
            },
            assistant: None,
        }
    }

    #[tokio::test]
    async fn load_trims_pre_compaction_messages_and_compacts_manifests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let session_id = mew_message::SessionId::new();
        let old = text_message(session_id, Role::User, "old");
        let kept = text_message(session_id, Role::User, "kept");
        let marker_id = MessageId::new();
        let marker = Message {
            id: marker_id,
            session_id,
            role: Role::User,
            parts: vec![Part::Compaction(CompactionPart {
                base: PartBase {
                    id: mew_message::PartId::new(),
                    message_id: marker_id,
                    session_id,
                },
                auto: true,
                overflow: false,
                removed_count: Some(1),
                summary: Some("summary".into()),
                tail_start_id: Some(kept.id),
                preserved_context: vec![],
            })],
            time: Time {
                created: 3,
                completed: None,
            },
            assistant: None,
        };
        let mut after = text_message(session_id, Role::Assistant, "after");
        after.assistant = Some(mew_message::AssistantMeta {
            model_id: "m".into(),
            manifest: Some(mew_message::TurnManifest {
                model: "m".into(),
                context_window: 1000,
                input_tokens: Some(10),
                output_tokens: Some(2),
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
                segments: vec![mew_message::Segment {
                    label: "history (3 messages)".into(),
                    kind: mew_message::SegmentKind::Message,
                    source_id: None,
                    tokens: 10,
                    tokens_scaled: 10,
                    children: vec![mew_message::Segment {
                        label: "old".into(),
                        kind: mew_message::SegmentKind::Message,
                        source_id: Some(old.id),
                        tokens: 5,
                        tokens_scaled: 5,
                        children: vec![],
                    }],
                }],
            }),
            ..Default::default()
        });
        let mut content = String::new();
        for msg in [&old, &kept, &marker, &after] {
            content.push_str(&serde_json::to_string(msg).unwrap());
            content.push('\n');
        }
        std::fs::write(&path, content).unwrap();

        let mut file = File::open(&path).await.unwrap();
        let (index, messages, _) = HistoryIndex::load(&mut file).await.unwrap();
        assert_eq!(index.rows.len(), 4);
        assert_eq!(
            messages.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![kept.id, marker.id, after.id]
        );
        let manifest = messages[2]
            .assistant
            .as_ref()
            .unwrap()
            .manifest
            .as_ref()
            .unwrap();
        assert!(manifest.segments[0].children.is_empty());
    }

    #[test]
    fn byte_count_matches_serialized_len() {
        let session_id = mew_message::SessionId::new();
        let msg = text_message(session_id, Role::User, "hello world");
        let mut counter = ByteCount::default();
        serde_json::to_writer(&mut counter, &msg).unwrap();
        assert_eq!(counter.0, serde_json::to_vec(&msg).unwrap().len());
    }
}
