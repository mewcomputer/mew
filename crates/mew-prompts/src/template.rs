//! Shared template context and rendering for personas, skills, and subagents.
//!
//! All three prompt sources (persona bodies, skill bodies, subagent bodies)
//! can opt into minijinja templating via `template: true` in their frontmatter.
//! This module provides the shared context struct and rendering function so
//! they all expose the same variables and use the same `transclude` function.
//!
//! ## Variables
//!
//! - `supports_vision` (bool) — whether the active model supports image input
//! - `persona_name` (str) — the active persona's name (empty for subagent/skill)
//! - `subagent_name` (str) — the subagent's name (empty for persona/skill)
//! - `skill_name` (str) — the skill's name (empty for persona/subagent)
//! - `model_id` (str) — the active model ID
//! - `provider_id` (str) — the active provider ID
//! - `model_variant` (str) — the active thinking variant (e.g. "high", empty if none)
//! - `session_id` (str) — the session ID
//! - `cwd` (str) — the current working directory
//! - `current_date` (str) — the current date in ISO 8601 (e.g. "2026-06-29")
//! - `tools` (list of str) — tool names available to the model this turn
//! - `denied_tools` (list of str) — tools removed by the denylist
//! - `skills` (list of str) — skill names available this turn (derived from `available_skills`)
//! - `available_skills` (list of objects) — skills with `name` and `description`
//! - `mcp_servers` (list of str) — connected MCP server names
//! - `available_subagents` (list of objects) — subagents with `name` and `description`
//! - `project_vars` (map of str→str) — project-local variables from `.mew/project_vars.yaml`
//!
//! ## Functions
//!
//! - `transclude("mew://path")` — inline a built-in VFS resource, rendered as
//!   a template with the current context. Also accepts bare paths without the
//!   `mew://` prefix.
//! - `has_tool(name)` — returns true if `name` is in the effective tool list.
//! - `has_skill(name)` — returns true if `name` is an available skill.
//! - `has_mcp(name)` — returns true if `name` is a connected MCP server.
//! - `is_model_variant(variant)` — returns true if the active provider matches
//!   a known variant name. Recognizes: "anthropic" (umans,
//!   minimax-coding-plan, minimax-cn-coding-plan), "openai" (opencode-zen,
//!   opencode-go, deepseek, z-ai, alibaba-token-plan, alibaba-token-plan-cn),
//!   "deepseek", "z-ai", "umans", "minimax" (any minimax-*), "opencode" (any
//!   opencode-*). Falls back to exact provider ID match.

use std::cell::RefCell;
use std::collections::HashSet;

use minijinja::context;
use minijinja::value::Value as MjValue;

thread_local! {
    /// Active transclusion trace. `Some` while `record_transclusions` runs on
    /// this thread; each `transclude` call appends the resource it inlines.
    static TRANSCLUDED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// Run `f`, recording every built-in VFS resource inlined through
/// `transclude` (nested transclusions included). Returns `f`'s value and the
/// resource paths in first-seen order, with `mew://` prefixes stripped.
///
/// The trace is thread-local, so `f`'s renders must run on the calling thread.
pub fn record_transclusions<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    /// Restores the previous trace state even if `f` panics.
    struct Restore(Option<Vec<String>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TRANSCLUDED.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }

    let previous = TRANSCLUDED.with(|slot| slot.borrow_mut().replace(Vec::new()));
    let _restore = Restore(previous);

    let value = f();
    let recorded = TRANSCLUDED
        .with(|slot| slot.borrow_mut().take())
        .unwrap_or_default();

    let mut seen = HashSet::new();
    let ordered = recorded
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .collect();
    (value, ordered)
}

/// Context for rendering prompt templates.
///
/// Carries everything a persona/skill/subagent body might need to adapt its
/// content. Fields are set by the agent before rendering; callers only set
/// the ones relevant to their prompt type (e.g. `persona_name` for personas,
/// `subagent_name` for subagents).
#[derive(Debug, Clone, Default)]
pub struct TemplateContext {
    pub supports_vision: bool,
    pub persona_name: String,
    pub subagent_name: String,
    pub skill_name: String,
    pub model_id: String,
    pub provider_id: String,
    pub model_variant: String,
    pub session_id: String,
    pub cwd: String,
    pub current_date: String,
    pub tools: Vec<String>,
    pub denied_tools: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub project_vars: std::collections::HashMap<String, String>,
    /// Subagent defs available to dispatch (name + description). Empty when
    /// no subagents are configured.
    pub available_subagents: Vec<SubagentInfo>,
    /// Skills available this turn (name + description). Empty when no
    /// skills are configured.
    pub available_skills: Vec<SkillInfo>,
}

/// Minimal info about a subagent for template rendering.
#[derive(Debug, Clone, Default)]
pub struct SubagentInfo {
    pub name: String,
    pub description: String,
}

/// Minimal info about a skill for template rendering.
#[derive(Debug, Clone, Default)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
}

impl SkillInfo {
    /// Pair each discovered skill's name with its description.
    pub fn from_skills(skills: &[mew_skills::Skill]) -> Vec<SkillInfo> {
        skills
            .iter()
            .map(|s| SkillInfo {
                name: s.name.clone(),
                description: s.description.clone(),
            })
            .collect()
    }
}

impl TemplateContext {
    /// Compute the effective tool list from the full registry, allowlist, and
    /// denylist. This mirrors the logic the agent uses to build the actual
    /// tool set for the turn.
    pub fn compute_tools(
        all_tool_names: &[String],
        active_tool_names: &Option<HashSet<String>>,
        denied_tool_names: &HashSet<String>,
    ) -> (Vec<String>, Vec<String>) {
        let mut effective: Vec<String> = all_tool_names
            .iter()
            .filter(|name| {
                let allowed = active_tool_names
                    .as_ref()
                    .is_none_or(|set| set.contains(*name));
                allowed && !denied_tool_names.contains(*name)
            })
            .cloned()
            .collect();
        effective.sort_unstable();
        let mut denied: Vec<String> = denied_tool_names.iter().cloned().collect();
        denied.sort_unstable();
        (effective, denied)
    }

    /// Get today's date as an ISO 8601 string (e.g. "2026-06-29").
    pub fn today() -> String {
        chrono::Utc::now().format("%Y-%m-%d").to_string()
    }
}

/// Render a template body through minijinja using the given context.
/// Returns the raw body if rendering fails (with a `tracing::warn!`).
pub fn render(body: &str, ctx: &TemplateContext) -> String {
    let tools_val: Vec<MjValue> = ctx
        .tools
        .iter()
        .map(|s| MjValue::from(s.as_str()))
        .collect();
    let denied_val: Vec<MjValue> = ctx
        .denied_tools
        .iter()
        .map(|s| MjValue::from(s.as_str()))
        .collect();
    let skills_val: Vec<MjValue> = ctx
        .available_skills
        .iter()
        .map(|s| MjValue::from(s.name.as_str()))
        .collect();
    let mcp_val: Vec<MjValue> = ctx
        .mcp_servers
        .iter()
        .map(|s| MjValue::from(s.as_str()))
        .collect();

    let subagents_val: Vec<MjValue> = ctx
        .available_subagents
        .iter()
        .map(|s| {
            let ctx = minijinja::context! {
                name => s.name.as_str(),
                description => s.description.as_str(),
            };
            ctx
        })
        .collect();

    let skills_objects_val: Vec<MjValue> = ctx
        .available_skills
        .iter()
        .map(|s| {
            minijinja::context! {
                name => s.name.as_str(),
                description => s.description.as_str(),
            }
        })
        .collect();

    let env_ctx = context! {
        supports_vision => ctx.supports_vision,
        persona_name => &ctx.persona_name,
        subagent_name => &ctx.subagent_name,
        skill_name => &ctx.skill_name,
        model_id => &ctx.model_id,
        provider_id => &ctx.provider_id,
        model_variant => &ctx.model_variant,
        session_id => &ctx.session_id,
        cwd => &ctx.cwd,
        current_date => &ctx.current_date,
        tools => tools_val,
        available_skills => skills_objects_val,
        denied_tools => denied_val,
        skills => skills_val,
        mcp_servers => mcp_val,
        project_vars => &ctx.project_vars,
        available_subagents => subagents_val,
    };

    let mut env = minijinja::Environment::new();
    // Keep prompt boolean spelling stable without changing predicate values.
    env.set_formatter(|out, state, value| {
        if value.kind() == minijinja::value::ValueKind::Bool {
            let literal = if value.is_true() { "true" } else { "false" };
            out.write_str(literal).map_err(Into::into)
        } else {
            minijinja::escape_formatter(out, state, value)
        }
    });

    // transclude: inline a built-in VFS resource, rendering any nested Jinja
    // directives in the included content against the same context.
    // {{ transclude("mew://system_prompts/base") }} or {{ transclude("system_prompts/base") }}
    let transclude_ctx = env_ctx.clone();
    env.add_function(
        "transclude",
        move |state: &minijinja::State, path: String| -> String {
            let stripped = path.strip_prefix("mew://").unwrap_or(&path);
            let content = crate::vfs::read_builtin(stripped).unwrap_or("");
            if content.is_empty() {
                return String::new();
            }
            TRANSCLUDED.with(|slot| {
                if let Some(record) = slot.borrow_mut().as_mut() {
                    record.push(stripped.to_string());
                }
            });
            state
                .env()
                .render_str(content, transclude_ctx.clone())
                .unwrap_or_else(|e| {
                    tracing::warn!(
                        error = %e,
                        path = %stripped,
                        "transclude render failed, returning raw content"
                    );
                    content.to_string()
                })
        },
    );

    // has_tool: check if a tool is in the effective list.
    // {% if has_tool("bash") %}You can run commands.{% endif %}
    let tools_set: HashSet<String> = ctx.tools.iter().cloned().collect();
    env.add_function("has_tool", move |name: String| -> bool {
        tools_set.contains(&name)
    });

    // has_skill: check if a skill is available.
    // {% if has_skill("release-checklist") %}...{% endif %}
    let skills_set: HashSet<String> = ctx
        .available_skills
        .iter()
        .map(|s| s.name.clone())
        .collect();
    env.add_function("has_skill", move |name: String| -> bool {
        skills_set.contains(&name)
    });

    // has_mcp: check if an MCP server is connected.
    // {% if has_mcp("filesystem") %}...{% endif %}
    let mcp_set: HashSet<String> = ctx.mcp_servers.iter().cloned().collect();
    env.add_function("has_mcp", move |name: String| -> bool {
        mcp_set.contains(&name)
    });

    // is_model_variant: check if the active provider matches a known name.
    // {% if is_model_variant("anthropic") %}...{% endif %}
    // Recognizes: "anthropic", "openai", "deepseek", "z-ai", "umans", "opencode"
    let provider_id = ctx.provider_id.clone();
    env.add_function("is_model_variant", move |variant: String| -> bool {
        let v = variant.to_lowercase();
        let p = provider_id.to_lowercase();
        match v.as_str() {
            "anthropic" => matches!(
                p.as_str(),
                "umans" | "minimax-coding-plan" | "minimax-cn-coding-plan"
            ),
            "openai" => matches!(
                p.as_str(),
                "opencode-zen"
                    | "opencode-go"
                    | "deepseek"
                    | "z-ai"
                    | "alibaba-token-plan"
                    | "alibaba-token-plan-cn"
            ),
            "deepseek" => p == "deepseek",
            "z-ai" => p == "z-ai",
            "umans" => p == "umans",
            "minimax" => p.starts_with("minimax"),
            "opencode" => p.starts_with("opencode"),
            _ => p == v,
        }
    });

    env.render_str(body, env_ctx).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "template render failed, falling back to raw body");
        body.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> TemplateContext {
        TemplateContext {
            persona_name: "researcher".into(),
            model_id: "deepseek-v4-flash".into(),
            provider_id: "deepseek".into(),
            session_id: "01JXK4M3PQ".into(),
            cwd: "/home/user/project".into(),
            current_date: "2026-06-29".into(),
            tools: vec!["read".into(), "grep".into(), "glob".into()],
            ..Default::default()
        }
    }

    #[test]
    fn test_render_verbatim_body() {
        let body = "You are a helpful assistant.";
        let result = render(body, &ctx());
        assert_eq!(result, body);
    }

    #[test]
    fn test_render_renders_vars() {
        let body = "Model: {{ model_id }}. Provider: {{ provider_id }}. Session: {{ session_id }}. CWD: {{ cwd }}. Date: {{ current_date }}.";
        let result = render(body, &ctx());
        assert!(result.contains("Model: deepseek-v4-flash."));
        assert!(result.contains("Provider: deepseek."));
        assert!(result.contains("Session: 01JXK4M3PQ."));
        assert!(result.contains("CWD: /home/user/project."));
        assert!(result.contains("Date: 2026-06-29."));
    }

    #[test]
    fn boolean_output_stays_lowercase_without_changing_predicates() {
        let body = "vision={{ supports_vision }}; {% if supports_vision %}images{% else %}text{% endif %}; model={{ model_id }}; tools={{ tools|length }}";
        for (supports_vision, expected) in [(false, "false; text"), (true, "true; images")] {
            let context = TemplateContext {
                supports_vision,
                ..ctx()
            };
            assert_eq!(
                render(body, &context),
                format!("vision={expected}; model=deepseek-v4-flash; tools=3")
            );
        }
    }

    #[test]
    fn authored_json_booleans_remain_valid_json() {
        for supports_vision in [false, true] {
            let context = TemplateContext {
                supports_vision,
                ..ctx()
            };
            let rendered = render("{\"vision\": {{ supports_vision }}}", &context);
            let parsed: serde_json::Value = serde_json::from_str(&rendered).unwrap();
            assert_eq!(parsed["vision"], supports_vision);
        }
    }

    #[test]
    fn boolean_formatter_preserves_strings_numbers_and_explicit_escaping() {
        let context = TemplateContext {
            model_id: "model<beta>&".into(),
            ..ctx()
        };
        assert_eq!(
            render(
                "{{ model_id }}; {{ model_id|escape }}; {{ tools|length }}",
                &context
            ),
            "model<beta>&; model&lt;beta&gt;&amp;; 3"
        );
    }

    #[test]
    fn test_render_persona_name() {
        let body = "You are {{ persona_name }}.";
        let result = render(body, &ctx());
        assert_eq!(result, "You are researcher.");
    }

    #[test]
    fn test_render_tools_list() {
        let body = "Tools: {{ tools | join(', ') }}.";
        let result = render(body, &ctx());
        assert_eq!(result, "Tools: read, grep, glob.");
    }

    #[test]
    fn test_compute_tools_sorts_effective_and_denied_names() {
        let all = vec!["write".into(), "read".into(), "bash".into()];
        let denied = ["read".to_string()].into_iter().collect();

        let (effective, denied) = TemplateContext::compute_tools(&all, &None, &denied);

        assert_eq!(effective, vec!["bash", "write"]);
        assert_eq!(denied, vec!["read"]);
    }

    #[test]
    fn test_render_has_tool() {
        let body = "{% if has_tool(\"read\") %}has read{% endif %}{% if has_tool(\"bash\") %}has bash{% endif %}";
        let result = render(body, &ctx());
        assert_eq!(result, "has read");
    }

    #[test]
    fn test_render_falls_back_on_error() {
        let body = "unclosed {{ brace";
        let result = render(body, &ctx());
        assert_eq!(result, body, "render failure must fall back to raw body");
    }

    #[test]
    fn test_render_transclude() {
        let body = "{{ transclude(\"mew://system_prompts/base\") }}";
        let result = render(body, &ctx());
        assert!(
            result.contains("Treat the current prompt context as authoritative"),
            "transclude must inline the base prompt; got: {result}"
        );
    }

    #[test]
    fn test_render_transclude_without_scheme() {
        let body = "{{ transclude(\"system_prompts/base\") }}";
        let result = render(body, &ctx());
        assert!(!result.is_empty());
    }

    #[test]
    fn base_prompt_is_independent_of_runtime_capabilities() {
        let mut first = ctx();
        first.tools = vec!["read".into(), "skill".into()];
        first.available_skills = vec![SkillInfo {
            name: "release-checklist".into(),
            description: "release checklist".into(),
        }];
        first.mcp_servers = vec!["filesystem".into()];
        first.available_subagents = vec![SubagentInfo {
            name: "researcher".into(),
            description: "researches a bounded question".into(),
        }];

        let mut second = first.clone();
        second.available_skills = vec![
            SkillInfo {
                name: "code-review".into(),
                description: "code review".into(),
            },
            SkillInfo {
                name: "release-checklist".into(),
                description: "release checklist".into(),
            },
        ];
        second.mcp_servers = vec!["github".into(), "filesystem".into()];

        let base = crate::vfs::read_builtin("system_prompts/base").unwrap();
        assert_eq!(render(base, &first), render(base, &second));
    }

    #[test]
    fn test_render_subagent_name() {
        let c = TemplateContext {
            subagent_name: "researcher".into(),
            ..Default::default()
        };
        let body = "You are subagent {{ subagent_name }}.";
        let result = render(body, &c);
        assert_eq!(result, "You are subagent researcher.");
    }

    #[test]
    fn test_render_skill_name() {
        let c = TemplateContext {
            skill_name: "release-checklist".into(),
            ..Default::default()
        };
        let body = "Loading skill: {{ skill_name }}";
        let result = render(body, &c);
        assert_eq!(result, "Loading skill: release-checklist");
    }

    #[test]
    fn test_render_available_skills_objects() {
        let c = TemplateContext {
            available_skills: vec![
                SkillInfo {
                    name: "alpha".into(),
                    description: "the first one".into(),
                },
                SkillInfo {
                    name: "beta".into(),
                    description: "the second one".into(),
                },
            ],
            ..Default::default()
        };
        let body =
            "Skills:{%- for s in available_skills %}\n- {{ s.name }}: {{ s.description }}{% endfor %}";
        assert_eq!(
            render(body, &c),
            "Skills:\n- alpha: the first one\n- beta: the second one"
        );
    }

    #[test]
    fn test_skills_names_derive_from_available_skills() {
        let c = TemplateContext {
            available_skills: vec![
                SkillInfo {
                    name: "alpha".into(),
                    description: String::new(),
                },
                SkillInfo {
                    name: "beta".into(),
                    description: String::new(),
                },
            ],
            ..Default::default()
        };
        assert_eq!(render("{{ skills | join(', ') }}", &c), "alpha, beta");
    }

    #[test]
    fn test_render_has_skill() {
        let c = TemplateContext {
            available_skills: vec![
                SkillInfo {
                    name: "release-checklist".into(),
                    description: String::new(),
                },
                SkillInfo {
                    name: "code-review".into(),
                    description: String::new(),
                },
            ],
            ..Default::default()
        };
        let body = "{% if has_skill(\"release-checklist\") %}has{% else %}missing{% endif %}";
        assert_eq!(render(body, &c), "has");
        let body = "{% if has_skill(\"nonexistent\") %}has{% else %}missing{% endif %}";
        assert_eq!(render(body, &c), "missing");
    }

    #[test]
    fn test_render_has_mcp() {
        let c = TemplateContext {
            mcp_servers: vec!["filesystem".into()],
            ..Default::default()
        };
        let body = "{% if has_mcp(\"filesystem\") %}has{% else %}missing{% endif %}";
        assert_eq!(render(body, &c), "has");
        let body = "{% if has_mcp(\"github\") %}has{% else %}missing{% endif %}";
        assert_eq!(render(body, &c), "missing");
    }

    #[test]
    fn test_render_is_model_variant() {
        let c = TemplateContext {
            provider_id: "deepseek".into(),
            ..Default::default()
        };
        assert_eq!(
            render("{% if is_model_variant(\"deepseek\") %}yes{% endif %}", &c),
            "yes"
        );
        assert_eq!(
            render("{% if is_model_variant(\"openai\") %}yes{% endif %}", &c),
            "yes"
        );
        assert_eq!(
            render("{% if is_model_variant(\"anthropic\") %}yes{% endif %}", &c),
            ""
        );
    }

    #[test]
    fn test_render_is_model_variant_openai_family_alibaba() {
        for provider_id in ["alibaba-token-plan", "alibaba-token-plan-cn"] {
            let c = TemplateContext {
                provider_id: provider_id.into(),
                ..Default::default()
            };
            assert_eq!(
                render("{% if is_model_variant(\"openai\") %}yes{% endif %}", &c),
                "yes",
                "{} should be recognized as openai-shaped",
                provider_id
            );
            assert_eq!(
                render("{% if is_model_variant(\"anthropic\") %}yes{% endif %}", &c),
                "",
                "{} should not be anthropic",
                provider_id
            );
            // Exact provider id match still works via the fallback arm.
            assert_eq!(
                render(
                    &format!(
                        "{{% if is_model_variant(\"{}\") %}}yes{{% endif %}}",
                        provider_id
                    ),
                    &c
                ),
                "yes"
            );
        }
    }

    #[test]
    fn test_render_is_model_variant_anthropic_family_minimax() {
        for provider_id in ["minimax-coding-plan", "minimax-cn-coding-plan"] {
            let c = TemplateContext {
                provider_id: provider_id.into(),
                ..Default::default()
            };
            assert_eq!(
                render("{% if is_model_variant(\"anthropic\") %}yes{% endif %}", &c),
                "yes",
                "{} should be recognized as anthropic-shaped",
                provider_id
            );
            assert_eq!(
                render("{% if is_model_variant(\"minimax\") %}yes{% endif %}", &c),
                "yes",
                "{} should match minimax family",
                provider_id
            );
            assert_eq!(
                render("{% if is_model_variant(\"openai\") %}yes{% endif %}", &c),
                "",
                "{} should not be openai",
                provider_id
            );
            assert_eq!(
                render(
                    &format!(
                        "{{% if is_model_variant(\"{}\") %}}yes{{% endif %}}",
                        provider_id
                    ),
                    &c
                ),
                "yes"
            );
        }
    }

    #[test]
    fn test_render_is_model_variant_anthropic() {
        let c = TemplateContext {
            provider_id: "umans".into(),
            ..Default::default()
        };
        assert_eq!(
            render("{% if is_model_variant(\"anthropic\") %}yes{% endif %}", &c),
            "yes"
        );
        assert_eq!(
            render("{% if is_model_variant(\"umans\") %}yes{% endif %}", &c),
            "yes"
        );
    }

    #[test]
    fn test_render_project_vars() {
        let mut vars = std::collections::HashMap::new();
        vars.insert("team".into(), "platform".into());
        vars.insert("channel".into(), "#eng-platform".into());
        let c = TemplateContext {
            project_vars: vars,
            ..Default::default()
        };
        let body = "Team: {{ project_vars.team }}. Channel: {{ project_vars.channel }}.";
        let result = render(body, &c);
        assert_eq!(result, "Team: platform. Channel: #eng-platform.");
    }

    #[test]
    fn test_record_transclusions_captures_resolved_vfs_paths() {
        let body = crate::vfs::read_builtin("system_prompts/base").unwrap();
        let (rendered, paths) = record_transclusions(|| render(body, &ctx()));

        assert!(!rendered.is_empty());
        // Only the conditional branch actually taken (openai, for the deepseek
        // ctx) is recorded; the untaken variants are not.
        assert_eq!(
            paths.first().map(String::as_str),
            Some("system_prompts/base_openai")
        );
        assert_eq!(
            paths,
            vec![
                "system_prompts/base_openai".to_string(),
                "system_prompts/_builtin_file_tool_preference".to_string(),
                "system_prompts/_shell_file_edit_mandate".to_string(),
                "system_prompts/_shell_monitor_preference".to_string(),
                "system_prompts/_tool_library".to_string(),
                "system_prompts/_file_reference_guidance".to_string(),
            ]
        );
    }

    #[test]
    fn test_record_transclusions_dedupes_repeats() {
        let body = "{{ transclude(\"mew://system_prompts/_tool_library\") }}{{ transclude(\"system_prompts/_tool_library\") }}";
        let (_rendered, paths) = record_transclusions(|| render(body, &ctx()));
        assert_eq!(
            paths,
            vec!["system_prompts/_tool_library".to_string()],
            "repeated transcludes of one resource record once"
        );
    }

    #[test]
    fn test_record_transclusions_ignores_missing_paths() {
        let body = "[{{ transclude(\"mew://nope/missing\") }}]";
        let (rendered, paths) = record_transclusions(|| render(body, &ctx()));
        assert_eq!(rendered, "[]");
        assert!(paths.is_empty(), "unresolved paths are not recorded");
    }
}
