//! Persona switching helpers extracted from the main event loop.
//!
//! These functions handle persona display summaries and applying a
//! persona switch (state + provider/model swap + synthetic message).

/// Build a display-only summary of a persona for the confirm modal.
pub(crate) fn persona_summary(p: &mew_personas::Persona) -> mew_tui::app::PersonaSummary {
    mew_tui::app::PersonaSummary {
        name: p.name.clone(),
        description: p.description.clone(),
        model: p.config.model.clone(),
        tools: p.config.tools.clone(),
        tools_deny: p.config.tools_deny.clone(),
        skills: p.config.skills.clone(),
        color: p.config.color.clone(),
    }
}
