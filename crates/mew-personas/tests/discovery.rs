//! Persona discovery + frontmatter parsing tests.
//!
//! Write `PERSONA.md` files into a tempdir, point a `Loader` at it, and
//! assert the persona list, frontmatter fields, and body text come back
//! intact. Catches breakage in YAML parsing, the search-order rules, or
//! the persona-name regex.

use mew_personas::Loader;
use std::fs;
use tempfile::TempDir;

fn write_persona(root: &std::path::Path, name: &str, body: &str) {
    let dir = root.join(".mew").join("personas").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("PERSONA.md"), body).unwrap();
}

#[test]
fn persona_body_preserves_markdown_fences() {
    // The body must come through verbatim — including triple-backtick fences
    // and indented code — so the system prompt doesn't lose formatting.
    let tmp = TempDir::new().unwrap();
    let body = "---\nname: docs\ndescription: writes docs\n---\n# Heading\n\n```rust\nfn main() {}\n```\n\nSome prose.\n";
    write_persona(tmp.path(), "docs", body);

    let personas = Loader::new(tmp.path()).without_builtins().load().unwrap();
    assert_eq!(personas.len(), 1);
    let loaded = &personas[0].body;
    assert!(loaded.contains("# Heading"));
    assert!(loaded.contains("```rust"));
    assert!(loaded.contains("fn main() {}"));
    assert!(loaded.contains("Some prose."));
}

#[test]
fn persona_with_invalid_name_is_skipped_or_errors() {
    // The name regex is `^[a-z0-9]+(-[a-z0-9]+)*$` — uppercase / spaces
    // / underscores must not produce a loadable persona.
    let tmp = TempDir::new().unwrap();
    write_persona(
        tmp.path(),
        "Bad-Name",
        "---\nname: Bad-Name\ndescription: nope\n---\nbody\n",
    );

    let result = Loader::new(tmp.path()).without_builtins().load();
    // Either the load returns an error OR the bad-named persona is filtered
    // out and no personas are returned. Either is acceptable; what matters
    // is no persona with that bad name leaks through.
    match result {
        Ok(personas) => {
            assert!(
                !personas.iter().any(|p| p.name == "Bad-Name"),
                "invalid name must not be loaded"
            );
        }
        Err(_) => { /* error is also acceptable */ }
    }
}

#[test]
fn persona_with_template_true_is_parsed() {
    let tmp = TempDir::new().unwrap();
    write_persona(
        tmp.path(),
        "templated",
        "---\nname: templated\ndescription: uses templates\nmew:\n  template: true\n---\n{{ persona_name }} says hi\n",
    );

    let personas = Loader::new(tmp.path()).without_builtins().load().unwrap();
    assert_eq!(personas.len(), 1);
    assert_eq!(personas[0].config.template, Some(true));
}
