use crate::cli::ThemeCommands;
use anyhow::{Context, Result};

pub(crate) fn theme_cmd(command: ThemeCommands) -> Result<()> {
    match command {
        ThemeCommands::List => {
            let names = mew_tui::theme::Theme::list_available();
            let state = mew_config::load_state().unwrap_or_default();
            let cfg = mew_config::load().unwrap_or_default();
            let active = if !state.theme.is_empty() {
                &state.theme
            } else {
                &cfg.tui.theme
            };
            let active = if active.is_empty() { "dark" } else { active };
            for name in &names {
                if name == active {
                    println!("  * {name} (active)");
                } else {
                    println!("    {name}");
                }
            }
            Ok(())
        }
        ThemeCommands::Current => {
            let state = mew_config::load_state().unwrap_or_default();
            let cfg = mew_config::load().unwrap_or_default();
            let active = if !state.theme.is_empty() {
                &state.theme
            } else {
                &cfg.tui.theme
            };
            let active = if active.is_empty() { "dark" } else { active };
            println!("{active}");
            Ok(())
        }
        ThemeCommands::Install { path } => {
            let themes_dir = mew_tui::theme::Theme::themes_dir()
                .context("could not determine themes directory")?;
            let (name, dest) = install_theme_to(&path, &themes_dir)?;
            println!("installed theme '{name}' to {}", dest.display());
            Ok(())
        }
        ThemeCommands::ExportCss { name } => {
            let theme = mew_tui::theme::Theme::load(&name);
            println!(
                "[data-theme=\"{}\"] {{
{}}}",
                theme.name,
                theme.css_variables()
            );
            Ok(())
        }
    }
}

fn install_theme_to(
    path: &std::path::Path,
    themes_dir: &std::path::Path,
) -> Result<(String, std::path::PathBuf)> {
    let theme = mew_tui::theme::Theme::from_json(path).context("failed to parse theme file")?;
    std::fs::create_dir_all(themes_dir).context("failed to create themes directory")?;
    let dest = themes_dir.join(format!("{}.json", theme.name));
    std::fs::copy(path, &dest).with_context(|| format!("failed to copy to {}", dest.display()))?;
    Ok((theme.name, dest))
}

#[cfg(test)]
mod tests {
    use super::install_theme_to;

    #[test]
    fn theme_install_rejects_unknown_token() {
        let src_dir = tempfile::tempdir().unwrap();
        let themes_dir = tempfile::tempdir().unwrap();
        let bad = src_dir.path().join("bad.json");
        std::fs::write(
            &bad,
            br##"{"name": "bad", "tokens": {"not.a.real.token": "#ff0000"}}"##,
        )
        .unwrap();

        let err = install_theme_to(&bad, themes_dir.path()).unwrap_err();
        let message = format!("{err:#}");
        assert!(
            message.contains("not.a.real.token"),
            "error should name the bad token: {message}"
        );
        assert!(!themes_dir.path().join("bad.json").exists());
    }

    #[test]
    fn theme_installs_valid_file_into_themes_dir() {
        let src_dir = tempfile::tempdir().unwrap();
        let themes_dir = tempfile::tempdir().unwrap();
        let src = src_dir.path().join("warm.json");
        std::fs::write(
            &src,
            br##"{"name": "warm", "tokens": {"background": "#2a1f1a"}}"##,
        )
        .unwrap();

        let (name, dest) = install_theme_to(&src, themes_dir.path()).unwrap();
        assert_eq!(name, "warm");
        assert_eq!(dest, themes_dir.path().join("warm.json"));
        let contents = std::fs::read_to_string(&dest).unwrap();
        assert!(contents.contains("#2a1f1a"));
    }
}
