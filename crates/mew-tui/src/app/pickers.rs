//! Picker methods for the App state.
//!
//! All command palette / picker construction and manipulation
//! methods, extracted from App for readability.

use super::*;

use fff_search::file_picker::{FFFMode, FilePicker, FilePickerOptions, FuzzySearchOptions};
use fff_search::{PaginationArgs, QueryParser};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn conversation_marker(permissions: u32, questions: u32, unread: bool, running: bool) -> char {
    if permissions > 0 {
        '!'
    } else if questions > 0 {
        '?'
    } else if unread {
        '●'
    } else if running {
        '▶'
    } else {
        '○'
    }
}

fn session_metadata(permissions: u32, questions: u32, last_message_at: Option<i64>) -> String {
    use std::fmt::Write as _;

    let mut metadata = String::new();
    if permissions > 0 {
        write!(
            metadata,
            "{permissions} {}",
            if permissions == 1 {
                "approval"
            } else {
                "approvals"
            }
        )
        .unwrap();
    }
    if questions > 0 {
        if !metadata.is_empty() {
            metadata.push_str(" · ");
        }
        write!(
            metadata,
            "{questions} {}",
            if questions == 1 {
                "question"
            } else {
                "questions"
            }
        )
        .unwrap();
    }
    if let Some(last) = last_message_at.and_then(chrono::DateTime::from_timestamp_millis) {
        if !metadata.is_empty() {
            metadata.push_str(" · ");
        }
        write!(metadata, "{}", last.format("%m-%d %H:%M")).unwrap();
    }
    metadata
}

impl App {
    fn model_picker_items(&self) -> Vec<PickerItem> {
        let mut items: Vec<PickerItem> = Vec::new();

        // Prepend a "Recent" section when there are recent models and no
        // filter is active yet. The items are deduplicated against the full
        // model list and capped at 6.
        if !self.recent_models.is_empty() {
            let all_ids: std::collections::HashSet<&str> =
                self.models.iter().map(|(id, _)| id.as_str()).collect();
            let recent: Vec<&String> = self
                .recent_models
                .iter()
                .filter(|m| all_ids.contains(m.as_str()))
                .take(6)
                .collect();
            if !recent.is_empty() {
                items.push(PickerItem {
                    label: "Recent".into(),
                    header: true,
                    ..Default::default()
                });
                for id in &recent {
                    let desc = self
                        .models
                        .iter()
                        .find(|(mid, _)| mid == *id)
                        .map(|(_, d)| d.as_str())
                        .unwrap_or("");
                    items.push(PickerItem {
                        id: id.to_string(),
                        label: id.to_string(),
                        description: desc.to_string(),
                        ..Default::default()
                    });
                }
                items.push(PickerItem {
                    label: "All Models".into(),
                    header: true,
                    ..Default::default()
                });
            }
        }

        items.extend(self.models.iter().map(|(id, desc)| PickerItem {
            id: id.clone(),
            label: id.clone(),
            description: desc.clone(),
            ..Default::default()
        }));

        items
    }

    pub fn refresh_model_picker(&mut self) {
        let Some(picker) = self.picker.as_ref().filter(|picker| picker.kind == "model") else {
            return;
        };
        let selected = picker.selected_item().map(|item| item.id.clone());
        let items = self.model_picker_items();
        let picker = self.picker.as_mut().unwrap();
        picker.items = items;
        let filtered = picker.filtered();
        picker.selected = selected
            .and_then(|id| filtered.iter().position(|item| item.id == id))
            .or_else(|| filtered.iter().position(|item| !item.header))
            .unwrap_or(0);
    }

    pub fn open_model_picker(&mut self) {
        let items = self.model_picker_items();
        let selected = items.iter().position(|item| !item.header).unwrap_or(0);

        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: "model".into(),
            items,
            filter: String::new(),
            selected,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: Some("→ thinking variants".into()),
            budget: None,
        });
    }

    pub fn session_attention_count(&self) -> usize {
        let (needed, results) = self.notification_counts();
        needed + results
    }

    fn unlisted_attention_ids(&self) -> std::collections::BTreeSet<&str> {
        self.session_attention
            .iter()
            .filter(|(_, (permissions, questions))| *permissions > 0 || *questions > 0)
            .map(|(id, _)| id.as_str())
            .chain(self.unread_completions.iter().map(String::as_str))
            .chain(
                self.session_turn_outcomes
                    .keys()
                    .map(String::as_str)
                    .filter(|id| self.conversation_failed(id)),
            )
            .filter(|id| {
                self.conversation_is_open(id)
                    && !self
                        .daemon_sessions
                        .iter()
                        .any(|session| session.session_id == *id)
            })
            .collect()
    }

    fn session_needs_attention(&self, session: &mew_protocol::SessionInfo) -> bool {
        if !self.conversation_is_open(&session.session_id) {
            return false;
        }
        self.conversation_needs_input(&session.session_id)
            || self.unread_completions.contains(&session.session_id)
    }

    pub(crate) fn session_label(&self, session: &mew_protocol::SessionInfo) -> String {
        let id = &session.session_id;
        let title = self
            .session_titles
            .get(id)
            .map(String::as_str)
            .or(session.title.as_deref())
            .or(session.first_message.as_deref());
        let (permissions, questions) = self
            .session_attention
            .get(id)
            .copied()
            .unwrap_or((session.pending_permissions, session.pending_questions));
        let marker = if self.conversation_is_open(id)
            && self.conversation_failed(id)
            && permissions == 0
            && questions == 0
        {
            '×'
        } else {
            conversation_marker(
                permissions,
                questions,
                self.unread_completions.contains(id),
                session.state == mew_protocol::SessionState::Running,
            )
        };
        match title {
            Some(title) => format!("{marker} {title}"),
            None => format!("{marker} {id:.8}"),
        }
    }

    pub(crate) fn session_context(&self, session: &mew_protocol::SessionInfo) -> PickerContext {
        let (permissions, questions) = self
            .session_attention
            .get(&session.session_id)
            .copied()
            .unwrap_or((session.pending_permissions, session.pending_questions));
        PickerContext {
            path: session
                .cwd
                .as_deref()
                .filter(|cwd| !cwd.is_empty())
                .map(|cwd| format_cwd(Path::new(cwd)))
                .unwrap_or_else(|| "Project unavailable".into()),
            metadata: session_metadata(permissions, questions, session.last_message_at),
        }
    }

    pub(crate) fn session_picker_item(&self, session: &mew_protocol::SessionInfo) -> PickerItem {
        let id = &session.session_id;
        let mut description = String::new();
        for (present, label) in [
            (session.archived, "Archived"),
            (session.pinned, "Pinned"),
            (id == &self.status.session_id, "current"),
        ] {
            if present {
                if !description.is_empty() {
                    description.push_str(" · ");
                }
                description.push_str(label);
            }
        }
        let failure = match self.session_turn_outcomes.get(id) {
            Some(mew_client_core::TurnOutcome::Failed { detail }) => Some(
                detail
                    .as_deref()
                    .filter(|text| !text.is_empty())
                    .unwrap_or("Last turn failed"),
            ),
            None if session.last_turn_failed => Some("Last turn failed"),
            _ => None,
        };
        if let Some(detail) = failure {
            if !description.is_empty() {
                description.push('\n');
            }
            description.push_str(detail);
        }
        PickerItem {
            id: id.clone(),
            label: self.session_label(session),
            description,
            context: Some(self.session_context(session)),
            ..Default::default()
        }
    }

    fn session_picker_items(&self, kind: &str) -> Vec<PickerItem> {
        let mut items: Vec<_> = self
            .daemon_sessions
            .iter()
            .filter(|session| match kind {
                "session_open" => self.conversation_is_open(&session.session_id),
                "session_attention" => self.session_needs_attention(session),
                "session_archived" => session.archived,
                _ => !session.archived,
            })
            .map(|session| self.session_picker_item(session))
            .collect();
        if matches!(kind, "session_attention" | "session_open") {
            let unlisted = if kind == "session_attention" {
                self.unlisted_attention_ids()
            } else {
                self.open_sessions
                    .iter()
                    .map(String::as_str)
                    .filter(|id| {
                        !self
                            .daemon_sessions
                            .iter()
                            .any(|session| session.session_id == *id)
                    })
                    .collect()
            };
            items.extend(unlisted.into_iter().map(|id| {
                let title = self
                    .session_titles
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| id.chars().take(12).collect());
                let (permissions, questions) =
                    self.session_attention.get(id).copied().unwrap_or_default();
                let marker = if self.conversation_failed(id) && permissions == 0 && questions == 0 {
                    '×'
                } else {
                    conversation_marker(
                        permissions,
                        questions,
                        self.unread_completions.contains(id),
                        false,
                    )
                };
                PickerItem {
                    id: id.into(),
                    label: format!("{marker} {title}"),
                    context: Some(PickerContext {
                        path: "Project unavailable".into(),
                        metadata: session_metadata(permissions, questions, None),
                    }),
                    ..Default::default()
                }
            }));
        }
        items
    }

    pub fn open_session_picker(&mut self) {
        self.open_session_picker_kind("session");
    }

    pub fn open_window_picker(&mut self) {
        self.open_session_picker_kind("session_open");
    }

    pub fn open_attention_picker(&mut self) {
        self.open_session_picker_kind("session_attention");
    }

    fn open_session_picker_kind(&mut self, kind: &str) {
        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: kind.into(),
            items: self.session_picker_items(kind),
            filter: String::new(),
            selected: 0,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: Some(
                match kind {
                    "session_open" => "Tab all conversations · Ctrl+Alt+W close here",
                    "session_attention" => {
                        "Tab all conversations · Ctrl+Alt+W close here · Ctrl+Alt+A archive/restore"
                    }
                    "session_archived" => "Tab recent · Ctrl+Alt+A restore · Ctrl+Alt+P pin",
                    _ => {
                        "Tab archived · Ctrl+Alt+O open here · Ctrl+Alt+A archive · Ctrl+Alt+P pin"
                    }
                }
                .into(),
            ),
            budget: None,
        });
    }

    pub fn toggle_session_picker_archive(&mut self) {
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        let kind = if picker.kind == "session" {
            "session_archived"
        } else {
            "session"
        };
        self.open_session_picker_kind(kind);
    }

    pub fn refresh_session_picker(&mut self) {
        let Some(picker) = self.picker.as_ref().filter(|picker| {
            matches!(
                picker.kind.as_str(),
                "session" | "session_open" | "session_attention" | "session_archived"
            )
        }) else {
            return;
        };
        let selected = picker.selected_item().map(|item| item.id.clone());
        let items = self.session_picker_items(&picker.kind);
        let picker = self.picker.as_mut().unwrap();
        picker.items = items;
        picker.selected = selected
            .and_then(|id| picker.filtered().iter().position(|item| item.id == id))
            .unwrap_or(0);
    }

    fn project_picker_items(&self) -> Vec<PickerItem> {
        self.projects
            .iter()
            .map(|p| {
                let last = p
                    .last_used_at
                    .and_then(chrono::DateTime::from_timestamp_millis)
                    .map(|dt| dt.format("%m-%d %H:%M").to_string())
                    .unwrap_or_else(|| "—".to_string());
                PickerItem {
                    id: p.path.clone(),
                    label: p.display_name.clone(),
                    description: format!(
                        "{}  ·  {} sessions  ·  last: {}",
                        format_cwd(Path::new(&p.path)),
                        p.session_count,
                        last
                    ),
                    ..Default::default()
                }
            })
            .collect()
    }

    pub fn refresh_project_picker(&mut self) {
        let Some(picker) = self
            .picker
            .as_ref()
            .filter(|picker| picker.kind == "project")
        else {
            return;
        };
        let selected = picker.selected_item().map(|item| item.id.clone());
        let items = self.project_picker_items();
        let picker = self.picker.as_mut().unwrap();
        picker.items = items;
        picker.selected = selected
            .and_then(|id| picker.filtered().iter().position(|item| item.id == id))
            .unwrap_or(0);
    }

    pub fn open_project_picker(&mut self) {
        let items = self.project_picker_items();
        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: "project".into(),
            items,
            filter: String::new(),
            selected: 0,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: None,
            budget: None,
        });
    }

    pub fn open_permission_mode_picker(&mut self) {
        let active = self.permission_mode;
        let marker = |m: mew_hooks::PermissionMode| -> &'static str {
            if m == active {
                " ● active"
            } else {
                ""
            }
        };
        let items = vec![
            PickerItem {
                id: mew_hooks::PermissionMode::Standard.id().into(),
                label: format!("Standard{}", marker(mew_hooks::PermissionMode::Standard)),
                description: "Prompts for Mutating/Dangerous tools. Default.".into(),
                ..Default::default()
            },
            PickerItem {
                id: mew_hooks::PermissionMode::Permissive.id().into(),
                label: format!(
                    "Permissive{}",
                    marker(mew_hooks::PermissionMode::Permissive)
                ),
                description: "Auto-allows Mutating tools (write/edit/etc.). \
                              Still prompts for bash and respects your deny rules, \
                              ask rules, and secret-file guard."
                    .into(),
                ..Default::default()
            },
            PickerItem {
                id: mew_hooks::PermissionMode::Auto.id().into(),
                label: format!("Auto{}", marker(mew_hooks::PermissionMode::Auto)),
                description: "Routes every tool call through a small/cheap LLM \
                              classifier. Classifier returns allow/deny/escalate; \
                              escalate falls back to the user modal. Skip the \
                              prompts — let the model decide. Requires a \
                              classifier provider to be configured."
                    .into(),
                ..Default::default()
            },
            PickerItem {
                id: mew_hooks::PermissionMode::AutoPlus.id().into(),
                label: format!("Auto+{}", marker(mew_hooks::PermissionMode::AutoPlus)),
                description: "Like Auto, but the classifier CANNOT escalate. \
                              Escalate or any classifier failure → Deny (fail \
                              closed). Hands-off but uncertainty means no. \
                              Use when you trust the model more than your \
                              own attention but don't want a provider outage \
                              to silently run destructive tools."
                    .into(),
                ..Default::default()
            },
            PickerItem {
                id: mew_hooks::PermissionMode::Dangerous.id().into(),
                label: format!("Dangerous!{}", marker(mew_hooks::PermissionMode::Dangerous)),
                description: "Every tool auto-runs. Overrides deny rules, ask rules, \
                              secret-file guard, bash decomposition. Pure bypass — \
                              you've said \"don't ask me anything, even the things I \
                              said don't do.\" Output redaction still applies."
                    .into(),
                ..Default::default()
            },
        ];
        // Pre-select the active mode so Enter on an unchanged picker is a no-op.
        let pre_selected = match active {
            mew_hooks::PermissionMode::Standard => 0,
            mew_hooks::PermissionMode::Permissive => 1,
            mew_hooks::PermissionMode::Auto => 2,
            mew_hooks::PermissionMode::AutoPlus => 3,
            mew_hooks::PermissionMode::Dangerous => 4,
        };
        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: "permission_mode".into(),
            items,
            filter: String::new(),
            selected: pre_selected,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: None,
            budget: None,
        });
    }

    pub fn close_picker(&mut self) {
        self.picker = None;
        self.mode = Mode::Normal;
        // Cancel any queued/debounced file search for a closed @ picker so we
        // don't do background work for a query the user already dismissed.
        self.pending_file_query = None;
        self.file_query_deadline = None;
    }

    pub fn open_thinking_variant_picker(&mut self) {
        self.open_thinking_variant_picker_for(None);
    }

    /// Returns true when the given model (or active model when `None`) cannot
    /// turn thinking off.
    pub fn model_thinking_always_on(&self, model: Option<&str>) -> bool {
        let active_id = format!("{}/{}", self.status.provider, self.status.model);
        let model_id = model.unwrap_or(&active_id);
        let bare_model = model_id
            .split_once('/')
            .map(|(_, model)| model)
            .unwrap_or(model_id);
        self.thinking_always_on.contains(model_id) || self.thinking_always_on.contains(bare_model)
    }

    /// Open the thinking variant picker for a specific model, or the active model.
    pub fn open_thinking_variant_picker_for(&mut self, model: Option<&str>) {
        let active_id = format!("{}/{}", self.status.provider, self.status.model);
        let model_id = model.unwrap_or(&active_id);
        let bare_model = model_id
            .split_once('/')
            .map(|(_, model)| model)
            .unwrap_or(model_id);
        let always_on = self.model_thinking_always_on(model);
        let mut items = Vec::new();
        if !always_on {
            items.push(PickerItem {
                id: "off".into(),
                label: "Off".into(),
                description: "Disable thinking/reasoning".into(),
                ..Default::default()
            });
        }
        // Variant names come from the catalog (populated into
        // `thinking_variants` at startup), keyed by provider and model. This holds the
        // model's actual levels — e.g. codex models expose
        // low/medium/high/xhigh/max/ultra — rather than a hardcoded list.
        let variant_names = self
            .thinking_variants
            .get(model_id)
            .or_else(|| self.thinking_variants.get(bare_model))
            .cloned()
            .unwrap_or_default();
        for name in variant_names {
            if name == "none" || name == "off" {
                continue;
            }
            items.push(PickerItem {
                id: name.clone(),
                label: name.clone(),
                description: format!("{} reasoning effort", name),
                ..Default::default()
            });
        }
        // Models that accept a numeric token budget get a budget row after
        // the effort rows. The draft is seeded from the active budget
        // variant if set, else the effort mapping of the active effort,
        // else the metadata default.
        let budget = self
            .thinking_budget
            .get(model_id)
            .or_else(|| self.thinking_budget.get(bare_model))
            .cloned();
        let picker_budget = budget.map(|info| {
            let seed = self.active_budget_seed(&info);
            crate::app::PickerBudget {
                draft: seed.clone(),
                seed,
                info,
                track_rect: None,
                dragging: false,
            }
        });
        if picker_budget.is_some() {
            items.push(PickerItem {
                id: "budget".into(),
                label: "token budget".into(),
                description: String::new(),
                ..Default::default()
            });
        }
        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: "thinking_variant".into(),
            items,
            filter: String::new(),
            selected: 0,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: None,
            budget: picker_budget,
        });
    }

    /// Seed the budget draft for a picker: the active `budget:<n>` variant
    /// if one is set, else the mapped budget of the active effort level,
    /// else the metadata default.
    fn active_budget_seed(&self, budget: &mew_protocol::ThinkingBudgetInfo) -> String {
        let active = self.active_thinking_variant.as_deref();
        if let Some(n) = active.and_then(|v| v.strip_prefix("budget:")) {
            return n.to_string();
        }
        if let Some((_, n)) = budget
            .by_effort
            .iter()
            .find(|(effort, _)| active == Some(effort.as_str()))
        {
            return n.to_string();
        }
        budget.default.to_string()
    }

    pub fn open_theme_picker(&mut self) {
        let names = crate::theme::Theme::list_available();
        let current = &self.theme.name;
        let items: Vec<PickerItem> = names
            .iter()
            .map(|n| PickerItem {
                id: n.clone(),
                label: if n == current {
                    format!("{n} (active)")
                } else {
                    n.clone()
                },
                description: format!("Switch to {} theme", n),
                ..Default::default()
            })
            .collect();
        let pre_selected = names.iter().position(|n| n == current).unwrap_or(0);
        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: "theme".into(),
            items,
            filter: String::new(),
            selected: pre_selected,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: None,
            budget: None,
        });
    }

    pub fn open_persona_picker(&mut self) {
        let items: Vec<PickerItem> = self
            .personas
            .iter()
            .map(|(name, desc)| {
                let active = self.active_persona.as_deref() == Some(name.as_str());
                PickerItem {
                    id: name.clone(),
                    label: if active {
                        format!("● {} (active)", name)
                    } else {
                        name.clone()
                    },
                    description: desc.clone(),
                    ..Default::default()
                }
            })
            .collect();
        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: "persona".into(),
            items,
            filter: String::new(),
            selected: 0,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: None,
            budget: None,
        });
    }

    pub fn open_rewind_picker(&mut self) {
        let total = self.messages.len();
        let start = total.saturating_sub(15);
        let items: Vec<PickerItem> = self
            .messages
            .iter()
            .enumerate()
            .filter(|(i, _)| *i >= start)
            .map(|(i, msg)| {
                let role = match msg.role {
                    mew_message::Role::User => "user",
                    mew_message::Role::Assistant => "asst",
                    mew_message::Role::System => "sys",
                };
                let snippet: String = msg
                    .parts
                    .iter()
                    .find_map(|p| match p {
                        mew_message::Part::Text(tp) => Some(tp.text.as_str()),
                        _ => None,
                    })
                    .unwrap_or("(no text)")
                    .chars()
                    .take(60)
                    .collect();
                PickerItem {
                    id: i.to_string(),
                    label: format!("[{}] {}: {}", i, role, snippet),
                    description: format!("Keep messages 0..={}", i),
                    ..Default::default()
                }
            })
            .collect();
        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: "rewind".into(),
            items,
            filter: String::new(),
            selected: 0,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: None,
            budget: None,
        });
    }

    pub fn picker_insert(&mut self, c: char) {
        if let Some(ref mut p) = self.picker {
            editor::insert(&mut p.filter, &mut p.cursor, c);
            p.selected = 0;
        }
    }

    pub fn picker_backspace(&mut self) {
        if let Some(ref mut p) = self.picker {
            let before = p.filter.len();
            editor::backspace(&mut p.filter, &mut p.cursor);
            if p.filter.len() != before {
                p.selected = p.selected.min(p.filtered().len().saturating_sub(1));
            }
        }
    }

    pub fn picker_down(&mut self) {
        if let Some(ref mut p) = self.picker {
            p.move_selection(1);
        }
    }

    pub fn picker_up(&mut self) {
        if let Some(ref mut p) = self.picker {
            p.move_selection(-1);
        }
    }

    pub fn picker_cursor_left(&mut self) {
        if let Some(ref mut p) = self.picker {
            editor::cursor_left(&p.filter, &mut p.cursor);
        }
    }

    pub fn picker_cursor_right(&mut self) {
        if let Some(ref mut p) = self.picker {
            editor::cursor_right(&p.filter, &mut p.cursor);
        }
    }

    /// Open the inline `@` mention picker with every referenceable item in one
    /// flat list: files (most recently modified first), models, skills, and
    /// subagents. Candidates are recomputed on each keystroke by
    /// [`App::sync_at_picker`]; files are fuzzy-searched with fff once the
    /// background index is ready.
    pub fn open_at_picker(&mut self) {
        self.at_file_items = file_mention_items(&self.project_cwd());
        self.at_reference_items = self.build_reference_items();
        self.fff_file_results = None;
        self.pending_file_query = None;
        self.file_query_deadline = None;

        let items = self.empty_at_candidates();
        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: "at".into(),
            items,
            filter: String::new(),
            selected: 0,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: None,
            budget: None,
        });

        self.schedule_file_index_build();
    }

    fn build_reference_items(&self) -> Vec<PickerItem> {
        let mut items = Vec::new();
        items.extend(self.models.iter().map(|(id, desc)| PickerItem {
            id: id.clone(),
            label: format!("@model:{id}"),
            description: desc.clone(),
            namespace: Some("model"),
            ..Default::default()
        }));
        items.extend(self.skill_catalog.iter().map(|s| PickerItem {
            id: s.name.clone(),
            label: format!("@skill:{}", s.name),
            description: s.description.clone(),
            namespace: Some("skill"),
            ..Default::default()
        }));
        items.extend(self.subagent_catalog.iter().map(|s| PickerItem {
            id: s.name.clone(),
            label: format!("@subagent:{}", s.name),
            description: s.description.clone(),
            namespace: Some("subagent"),
            ..Default::default()
        }));
        items.sort_by_key(|i| i.label.to_lowercase());
        items
    }

    fn empty_at_candidates(&self) -> Vec<PickerItem> {
        let mut items = self.at_file_items.clone();
        items.extend(self.at_reference_items.iter().cloned());
        items
    }

    /// Re-derive the inline `@` picker candidates from the chat input. The
    /// active token runs from the last `@` at or before the cursor to the
    /// cursor; its text after the `@` is the query (either a namespace
    /// reference like `skill:clarify` or a plain file prefix). When the token
    /// is gone (the `@` was deleted), the picker closes.
    pub fn sync_at_picker(&mut self) {
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        if !picker.is_at_picker() {
            return;
        }

        let before = &self.input[..self.cursor];
        let Some(at) = before.rfind('@') else {
            self.close_picker();
            return;
        };
        let query = before[at + 1..].to_string();

        let candidates = self.compute_at_candidates(&query);
        if self.needs_file_search(&query) {
            self.pending_file_query = Some(query.clone());
            self.file_query_deadline = Some(Instant::now() + FILE_SEARCH_DEBOUNCE);
        } else if !is_plain_file_query(&query) {
            self.pending_file_query = None;
            self.file_query_deadline = None;
        }

        if let Some(p) = self.picker.as_mut() {
            p.items = candidates;
            p.cursor = query.len();
            p.filter = query;
            p.selected = 0;
        }
    }

    fn compute_at_candidates(&self, query: &str) -> Vec<PickerItem> {
        if query.is_empty() {
            return self.empty_at_candidates();
        }

        if let Some((kind, rest)) = namespace_query(query) {
            let rest = rest.to_lowercase();
            return self
                .at_reference_items
                .iter()
                .filter(|i| {
                    i.namespace == Some(kind)
                        && (rest.is_empty()
                            || i.label.to_lowercase().contains(&rest)
                            || i.description.to_lowercase().contains(&rest))
                })
                .cloned()
                .collect();
        }

        // Plain query: substring-matched references + file candidates (fff
        // results when available, otherwise a substring pass over the walk).
        let q = query.to_lowercase();
        let mut items: Vec<PickerItem> = self
            .at_reference_items
            .iter()
            .filter(|i| {
                i.label.to_lowercase().contains(&q) || i.description.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();

        let files = match &self.fff_file_results {
            Some((cached_q, files)) if cached_q == query => files.clone(),
            _ => self.substring_file_candidates(&q),
        };
        items.extend(files);
        items
    }

    fn substring_file_candidates(&self, q: &str) -> Vec<PickerItem> {
        self.at_file_items
            .iter()
            .filter(|i| i.label.to_lowercase().contains(q))
            .cloned()
            .collect()
    }

    fn needs_file_search(&self, query: &str) -> bool {
        if !is_plain_file_query(query) {
            return false;
        }
        !self
            .fff_file_results
            .as_ref()
            .map(|(q, _)| q == query)
            .unwrap_or(false)
    }

    pub(super) fn invalidate_file_catalog(&mut self) {
        self.file_search_gen = self.file_search_gen.wrapping_add(1);
        self.file_index = None;
        self.file_index_building = false;
        self.fff_file_results = None;
        self.pending_file_query = None;
        self.file_query_deadline = None;
        self.at_file_items.clear();
    }

    fn schedule_file_index_build(&mut self) {
        if self.file_index.is_some() || self.file_index_building {
            return;
        }
        // Headless tests/harness have no tokio runtime; keep the walk fallback.
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        self.file_index_building = true;
        let tx = self.file_search_tx.clone();
        let cwd = self.project_cwd();
        let generation = self.file_search_gen;
        tokio::task::spawn_blocking(move || {
            let result = build_file_index(&cwd);
            let _ = tx.blocking_send(FileSearchEvent::IndexReady { generation, result });
        });
    }

    fn schedule_file_search(&mut self, query: String) {
        let Some(index) = self.file_index.clone() else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        self.file_search_gen = self.file_search_gen.wrapping_add(1);
        let generation = self.file_search_gen;
        let tx = self.file_search_tx.clone();
        tokio::task::spawn_blocking(move || {
            let files = fff_file_search(&index, &query, 50);
            let _ = tx.blocking_send(FileSearchEvent::Results {
                generation,
                query,
                files,
            });
        });
    }

    /// Drain background file-search events and fire debounced searches. Called
    /// from [`App::tick`] so it runs on the main-loop cadence.
    pub fn poll_file_search(&mut self) {
        while let Ok(event) = self.file_search_rx.try_recv() {
            match event {
                FileSearchEvent::IndexReady { generation, result } => {
                    if generation != self.file_search_gen {
                        continue;
                    }
                    self.file_index_building = false;
                    let Ok(index) = result else {
                        continue;
                    };
                    self.file_index = Some(index);
                    if let Some(q) = self.pending_file_query.clone() {
                        self.pending_file_query = None;
                        self.file_query_deadline = None;
                        self.schedule_file_search(q);
                    }
                }
                FileSearchEvent::Results {
                    generation,
                    query,
                    files,
                } => {
                    if generation != self.file_search_gen {
                        continue;
                    }
                    self.fff_file_results = Some((query.clone(), files));
                    self.sync_at_picker();
                }
            }
        }

        if let Some(q) = self.pending_file_query.clone() {
            let due = self
                .file_query_deadline
                .map(|d| Instant::now() >= d)
                .unwrap_or(true);
            if due && self.file_index.is_some() {
                self.pending_file_query = None;
                self.file_query_deadline = None;
                self.schedule_file_search(q);
            }
        }
    }

    /// Open the command palette with a list of commands.
    /// Includes all built-in slash commands plus the original palette items.
    pub fn open_command_palette(&mut self) {
        let mut items = vec![
            PickerItem {
                id: "switch-model".into(),
                label: "Switch Model".into(),
                description: "Change the active LLM".into(),
                ..Default::default()
            },
            PickerItem {
                id: "thinking-variant".into(),
                label: "Thinking Variant".into(),
                description: "Set reasoning effort (high, max, off)".into(),
                ..Default::default()
            },
            PickerItem {
                id: "settings".into(),
                label: "Settings".into(),
                description: "Configure mew (providers, plugins)".into(),
                ..Default::default()
            },
            PickerItem {
                id: "clear".into(),
                label: "Clear Chat".into(),
                description: "Remove all messages from the current session".into(),
                ..Default::default()
            },
            PickerItem {
                id: "quit".into(),
                label: "Quit".into(),
                description: "Exit mew".into(),
                ..Default::default()
            },
        ];
        // Add all built-in slash commands as palette items. Selecting one
        // dispatches Action::SlashCommand, which re-enters handle_slash.
        for cmd in Self::builtin_slash_commands() {
            // Skip commands already represented by the hardcoded items above
            // (clear, quit, model, thinking) and /help (the palette IS help).
            if matches!(
                cmd.name.as_str(),
                "/clear" | "/quit" | "/model" | "/thinking" | "/help"
            ) {
                continue;
            }
            items.push(PickerItem {
                id: cmd.name.clone(),
                label: cmd.name,
                description: cmd.description,
                ..Default::default()
            });
        }
        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: "command".into(),
            items,
            filter: String::new(),
            selected: 0,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: None,
            budget: None,
        });
    }
}

/// Build the file portion of the `@` mention catalog.
///
/// This is a fresh, bounded directory walk on every open, not an indexed or
/// fuzzy finder. It uses `ignore::WalkBuilder` (the same walker ripgrep and
/// `fd` use), so it is `.gitignore`-aware and skips hidden entries for free.
/// Depth is capped at 4 and files over 1 MiB are skipped, then the result is
/// truncated to 50 entries sorted by modification time (newest first), with
/// shortest path breaking ties. The fff index, when ready, supersedes this
/// walk for non-empty plain queries.
fn file_mention_items(cwd: &Path) -> Vec<PickerItem> {
    let mut entries: Vec<(PickerItem, std::time::SystemTime)> = Vec::new();

    let walker = ignore::WalkBuilder::new(cwd)
        .max_depth(Some(4))
        .hidden(false)
        .git_ignore(true)
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() > 1_048_576 {
            continue;
        }
        let rel = path
            .strip_prefix(cwd)
            .unwrap_or(path)
            .to_string_lossy()
            .to_string();
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        entries.push((
            PickerItem {
                id: rel.clone(),
                label: format!("@{rel}"),
                description: format_file_size(meta.len()),
                ..Default::default()
            },
            modified,
        ));
    }

    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.id.len().cmp(&b.0.id.len())));
    entries.truncate(50);
    entries.into_iter().map(|(item, _)| item).collect()
}

fn format_file_size(size: u64) -> String {
    if size > 1024 {
        format!("{} KB", size / 1024)
    } else {
        format!("{} B", size)
    }
}

const FILE_SEARCH_DEBOUNCE: Duration = Duration::from_millis(60);

/// True when a query is a plain file query (not a namespace reference like
/// `model:` or `skill:`), so it should drive an fff fuzzy file search.
fn is_plain_file_query(query: &str) -> bool {
    !query.is_empty()
        && !NAMESPACE_PREFIXES
            .iter()
            .any(|(_, prefix)| query.starts_with(prefix))
}

/// Split a namespace reference query into `(kind, rest)`, e.g.
/// `"skill:clarify"` -> `("skill", "clarify")`.
fn namespace_query(query: &str) -> Option<(&'static str, &str)> {
    NAMESPACE_PREFIXES
        .iter()
        .find_map(|(kind, prefix)| query.strip_prefix(*prefix).map(|rest| (*kind, rest)))
}

/// Build a fff file index for `cwd` (synchronous; run on a blocking thread).
fn build_file_index(cwd: &Path) -> Result<Arc<Mutex<FilePicker>>, String> {
    let mut picker = FilePicker::new(FilePickerOptions {
        base_path: cwd.to_string_lossy().to_string(),
        enable_mmap_cache: false,
        mode: FFFMode::Ai,
        watch: false,
        ..Default::default()
    })
    .map_err(|e| e.to_string())?;
    picker.collect_files().map_err(|e| e.to_string())?;
    Ok(Arc::new(Mutex::new(picker)))
}

/// Run a fuzzy filename search against a cached fff index and convert the
/// ranked results into `@`-picker items.
fn fff_file_search(index: &Arc<Mutex<FilePicker>>, query: &str, limit: usize) -> Vec<PickerItem> {
    let picker = index.lock().unwrap();
    let parser = QueryParser::default();
    let query = parser.parse(query);
    let options = FuzzySearchOptions {
        pagination: PaginationArgs { offset: 0, limit },
        ..Default::default()
    };
    let result = picker.fuzzy_search(&query, None, options);
    result
        .items
        .iter()
        .take(limit)
        .map(|item| {
            let rel = item.relative_path(&*picker);
            PickerItem {
                id: rel.clone(),
                label: format!("@{rel}"),
                description: format_file_size(item.size),
                ..Default::default()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_file_size() {
        assert_eq!(format_file_size(0), "0 B");
        assert_eq!(format_file_size(1024), "1024 B");
        assert_eq!(format_file_size(2048), "2 KB");
    }

    #[test]
    fn test_namespace_query() {
        assert_eq!(namespace_query("skill:clarify"), Some(("skill", "clarify")));
        assert_eq!(
            namespace_query("model:openai/gpt-4o"),
            Some(("model", "openai/gpt-4o"))
        );
        assert_eq!(
            namespace_query("subagent:researcher"),
            Some(("subagent", "researcher"))
        );
        assert_eq!(namespace_query("src/main.rs"), None);
        assert_eq!(namespace_query("skill"), None);
    }

    #[test]
    fn test_is_plain_file_query() {
        assert!(!is_plain_file_query(""));
        assert!(is_plain_file_query("src/main.rs"));
        assert!(!is_plain_file_query("skill:clarify"));
        assert!(!is_plain_file_query("model:gpt"));
    }

    #[test]
    fn test_fff_file_search_returns_ranked_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn lib() {}").unwrap();
        std::fs::write(dir.path().join("README.md"), "# readme").unwrap();

        let index = build_file_index(dir.path()).expect("build index");
        let results = fff_file_search(&index, "main", 10);

        assert!(
            results.iter().any(|i| i.label == "@src/main.rs"),
            "expected src/main.rs in results: {results:?}"
        );
        assert!(
            !results.iter().any(|i| i.label == "@README.md"),
            "README should not rank for `main`: {results:?}"
        );
    }
}
