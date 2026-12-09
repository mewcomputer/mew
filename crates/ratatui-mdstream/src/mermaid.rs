//! Lightweight Unicode box-drawing renderer for common Mermaid diagrams.

use crate::{LineMetadata, RenderedLines, Theme};
use ratatui::text::{Line, Span};
use std::collections::{HashMap, HashSet, VecDeque};
use unicode_width::UnicodeWidthStr;

/// Render a closed Mermaid fence into Unicode box-drawing lines, or return
/// `None` to fall back to the syntax-highlighted code fence.
pub(crate) fn render_mermaid(source: &str, width: u16, theme: &Theme) -> Option<RenderedLines> {
    let lines: Vec<&str> = source
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("%%"))
        .collect();
    let header = *lines.first()?;
    let body = &lines[1..];
    if header.starts_with("flowchart") || header.starts_with("graph") {
        let dir = header.split_whitespace().nth(1).unwrap_or("TD");
        render_flowchart(dir, body, width, theme)
    } else if header.starts_with("sequenceDiagram") {
        render_sequence(body, width, theme)
    } else {
        None
    }
}

fn push_rendered_rows(rows: Vec<String>, width: u16, theme: &Theme) -> Option<RenderedLines> {
    if rows.is_empty() {
        return None;
    }
    let max_w = rows.iter().map(|r| r.width()).max().unwrap_or(0);
    if max_w > width as usize {
        return None;
    }
    let mut out = RenderedLines::default();
    for row in rows {
        let len = row.len();
        out.lines
            .push(Line::from(Span::styled(row, theme.code_fence_border)));
        out.metadata.push(LineMetadata {
            content: 0..len,
            continues_previous: false,
        });
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Flowchart / Graph
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct FlowEdge {
    from: String,
    to: String,
    label: Option<String>,
}

fn parse_node_token(raw: &str) -> (String, String) {
    let s = raw.trim();
    for (open, close) in [
        ("([", "])"),
        ("((", "))"),
        ("[[", "]]"),
        ("[", "]"),
        ("(", ")"),
        ("{", "}"),
    ] {
        if let Some(idx) = s.find(open) {
            let id = s[..idx].trim();
            if let Some(end) = s[idx + open.len()..].rfind(close) {
                let label = s[idx + open.len()..idx + open.len() + end]
                    .trim()
                    .trim_matches('"')
                    .to_string();
                if !id.is_empty() {
                    return (
                        id.to_string(),
                        if label.is_empty() {
                            id.to_string()
                        } else {
                            label
                        },
                    );
                }
            }
        }
    }
    (s.to_string(), s.to_string())
}

fn split_flow_edge(line: &str) -> Option<(&str, &str, Option<String>)> {
    // Handle `A -->|label| B`
    for op in ["-->", "-.->", "==>", "---"] {
        if let Some(pos) = line.find(op) {
            let lhs = line[..pos].trim();
            let rest = line[pos + op.len()..].trim();
            if let Some(after_bar) = rest.strip_prefix('|') {
                if let Some(end_bar) = after_bar.find('|') {
                    let label = after_bar[..end_bar].trim();
                    let rhs = after_bar[end_bar + 1..].trim();
                    if !lhs.is_empty() && !rhs.is_empty() {
                        return Some((lhs, rhs, (!label.is_empty()).then(|| label.to_string())));
                    }
                }
            }
            if !lhs.is_empty() && !rest.is_empty() {
                return Some((lhs, rest, None));
            }
        }
    }
    // Handle `A -- label --> B`
    if let Some(start) = line.find("-- ") {
        if let Some(end) = line[start + 3..].find(" -->") {
            let lhs = line[..start].trim();
            let label = line[start + 3..start + 3 + end].trim();
            let rhs = line[start + 3 + end + 4..].trim();
            if !lhs.is_empty() && !rhs.is_empty() {
                return Some((lhs, rhs, (!label.is_empty()).then(|| label.to_string())));
            }
        }
    }
    None
}

fn render_flowchart(dir: &str, body: &[&str], width: u16, theme: &Theme) -> Option<RenderedLines> {
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut edges: Vec<FlowEdge> = Vec::new();

    let mut register = |id: &str, label: String| {
        if !labels.contains_key(id) {
            order.push(id.to_string());
            labels.insert(id.to_string(), label);
        } else if labels.get(id).is_some_and(|cur| cur == id) && label != id {
            labels.insert(id.to_string(), label);
        }
    };

    for &line in body {
        if line.starts_with("subgraph")
            || line == "end"
            || line.starts_with("classDef")
            || line.starts_with("style ")
            || line.starts_with("linkStyle")
        {
            continue;
        }
        if let Some((lhs, rhs, edge_label)) = split_flow_edge(line) {
            let (from_id, from_lbl) = parse_node_token(lhs);
            let (to_id, to_lbl) = parse_node_token(rhs);
            register(&from_id, from_lbl);
            register(&to_id, to_lbl);
            edges.push(FlowEdge {
                from: from_id,
                to: to_id,
                label: edge_label,
            });
        } else {
            let (id, lbl) = parse_node_token(line);
            if !id.is_empty() && !id.contains(' ') {
                register(&id, lbl);
            }
        }
    }

    if order.is_empty() {
        return None;
    }

    // Assign topological layers (longest-path BFS, cycle-safe).
    let mut incoming: HashMap<&str, usize> = order.iter().map(|id| (id.as_str(), 0)).collect();
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in &edges {
        if e.from != e.to {
            *incoming.entry(e.to.as_str()).or_insert(0) += 1;
            adj.entry(e.from.as_str()).or_default().push(e.to.as_str());
        }
    }
    let mut layer: HashMap<String, usize> = HashMap::new();
    let mut queue: VecDeque<String> = order
        .iter()
        .filter(|id| incoming.get(id.as_str()).copied().unwrap_or(0) == 0)
        .cloned()
        .collect();
    if queue.is_empty() {
        queue.push_back(order[0].clone());
    }
    let mut visited = HashSet::new();
    while let Some(cur) = queue.pop_front() {
        if !visited.insert(cur.clone()) {
            continue;
        }
        let cur_l = *layer.get(&cur).unwrap_or(&0);
        if let Some(nexts) = adj.get(cur.as_str()) {
            for &nxt in nexts {
                let entry = layer.entry(nxt.to_string()).or_insert(0);
                if *entry <= cur_l {
                    *entry = cur_l + 1;
                }
                queue.push_back(nxt.to_string());
            }
        }
    }
    for id in &order {
        layer.entry(id.clone()).or_insert(0);
    }

    let max_layer = layer.values().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<String>> = vec![Vec::new(); max_layer + 1];
    for id in &order {
        layers[layer[id]].push(id.clone());
    }
    if dir.eq_ignore_ascii_case("RL") || dir.eq_ignore_ascii_case("BT") {
        layers.reverse();
    }

    let horizontal = dir.eq_ignore_ascii_case("LR") || dir.eq_ignore_ascii_case("RL");
    if horizontal {
        if let Some(rows) =
            layout_flowchart_lr(&layers, &labels, &edges, dir.eq_ignore_ascii_case("RL"))
        {
            if let Some(rendered) = push_rendered_rows(rows, width, theme) {
                return Some(rendered);
            }
        }
    }
    let rows = layout_flowchart_td(&layers, &labels, &edges);
    push_rendered_rows(rows, width, theme)
}

fn box_lines(label: &str, box_w: usize) -> [String; 3] {
    let inner = box_w.saturating_sub(2);
    let pad = inner.saturating_sub(label.width());
    let left_pad = pad / 2;
    let right_pad = pad - left_pad;
    [
        format!("┌{}┐", "─".repeat(inner)),
        format!(
            "│{}{}{}│",
            " ".repeat(left_pad),
            label,
            " ".repeat(right_pad)
        ),
        format!("└{}┘", "─".repeat(inner)),
    ]
}

fn layout_flowchart_lr(
    layers: &[Vec<String>],
    labels: &HashMap<String, String>,
    edges: &[FlowEdge],
    reversed: bool,
) -> Option<Vec<String>> {
    let max_rows = layers.iter().map(Vec::len).max().unwrap_or(0);
    if max_rows == 0 {
        return None;
    }
    let col_widths: Vec<usize> = layers
        .iter()
        .map(|col| {
            col.iter()
                .map(|id| labels[id].width() + 4)
                .max()
                .unwrap_or(4)
        })
        .collect();
    let conn_labels: Vec<Option<String>> = (0..layers.len().saturating_sub(1))
        .map(|idx| {
            let a = &layers[idx];
            let b = &layers[idx + 1];
            edges.iter().find_map(|e| {
                let direct = a.contains(&e.from) && b.contains(&e.to);
                let rev = a.contains(&e.to) && b.contains(&e.from);
                if direct || rev {
                    e.label.clone()
                } else {
                    None
                }
            })
        })
        .collect();

    let mut out = Vec::with_capacity(max_rows * 3);
    for r in 0..max_rows {
        let mut row_lines = [String::new(), String::new(), String::new()];
        for (c, col) in layers.iter().enumerate() {
            let cw = col_widths[c];
            if let Some(id) = col.get(r) {
                let b = box_lines(&labels[id], cw);
                row_lines[0].push_str(&b[0]);
                row_lines[1].push_str(&b[1]);
                row_lines[2].push_str(&b[2]);
            } else {
                let blank = " ".repeat(cw);
                row_lines[0].push_str(&blank);
                row_lines[1].push_str(&blank);
                row_lines[2].push_str(&blank);
            }
            if c + 1 < layers.len() {
                let lbl = conn_labels[c].as_deref();
                let conn_mid = match lbl {
                    Some(l) if !reversed => format!(" ─{l}─▶ "),
                    Some(l) => format!(" ◀─{l}─ "),
                    None if !reversed => " ──▶ ".to_string(),
                    None => " ◀── ".to_string(),
                };
                let conn_w = conn_mid.width();
                let conn_blank = " ".repeat(conn_w);
                let has_edge = col.get(r).is_some() && layers[c + 1].get(r).is_some();
                row_lines[0].push_str(&conn_blank);
                row_lines[1].push_str(if has_edge { &conn_mid } else { &conn_blank });
                row_lines[2].push_str(&conn_blank);
            }
        }
        out.extend(row_lines);
    }
    Some(out)
}

fn layout_flowchart_td(
    layers: &[Vec<String>],
    labels: &HashMap<String, String>,
    edges: &[FlowEdge],
) -> Vec<String> {
    let mut out = Vec::new();
    for (idx, layer) in layers.iter().enumerate() {
        let boxes: Vec<[String; 3]> = layer
            .iter()
            .map(|id| {
                let lbl = &labels[id];
                box_lines(lbl, lbl.width() + 4)
            })
            .collect();
        for row in 0..3 {
            let joined = boxes
                .iter()
                .map(|b| b[row].as_str())
                .collect::<Vec<_>>()
                .join("  ");
            out.push(joined);
        }
        if idx + 1 < layers.len() {
            let next = &layers[idx + 1];
            let lbl = edges.iter().find_map(|e| {
                if layer.contains(&e.from) && next.contains(&e.to) {
                    e.label.clone()
                } else {
                    None
                }
            });
            let first_w = layer.first().map(|id| labels[id].width() + 4).unwrap_or(6);
            let indent = " ".repeat(first_w / 2);
            if let Some(l) = lbl {
                out.push(format!("{indent}│ {l}"));
            } else {
                out.push(format!("{indent}│"));
            }
            out.push(format!("{indent}▼"));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Sequence Diagram
// ---------------------------------------------------------------------------

struct SeqMessage {
    from: String,
    to: String,
    label: String,
    dashed: bool,
}

fn ensure_participant(
    participants: &mut Vec<String>,
    aliases: &mut HashMap<String, String>,
    id: &str,
    alias: Option<&str>,
) {
    if !aliases.contains_key(id) {
        participants.push(id.to_string());
    }
    match alias {
        Some(a) if !a.is_empty() => {
            aliases.insert(id.to_string(), a.to_string());
        }
        _ => {
            aliases
                .entry(id.to_string())
                .or_insert_with(|| id.to_string());
        }
    }
}

fn render_sequence(body: &[&str], width: u16, theme: &Theme) -> Option<RenderedLines> {
    let mut participants: Vec<String> = Vec::new();
    let mut aliases: HashMap<String, String> = HashMap::new();
    let mut messages: Vec<SeqMessage> = Vec::new();

    for &line in body {
        if let Some(rest) = line.strip_prefix("participant ") {
            if let Some((id, alias)) = rest.split_once(" as ") {
                ensure_participant(
                    &mut participants,
                    &mut aliases,
                    id.trim(),
                    Some(alias.trim()),
                );
            } else {
                ensure_participant(&mut participants, &mut aliases, rest.trim(), None);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("actor ") {
            ensure_participant(&mut participants, &mut aliases, rest.trim(), None);
            continue;
        }
        for (op, dashed) in [("-->>", true), ("->>", false), ("-->", true), ("->", false)] {
            if let Some(pos) = line.find(op) {
                let from = line[..pos].trim();
                let after = line[pos + op.len()..].trim();
                let (to, label) = match after.split_once(':') {
                    Some((t, l)) => (t.trim(), l.trim().to_string()),
                    None => (after, String::new()),
                };
                if !from.is_empty() && !to.is_empty() {
                    ensure_participant(&mut participants, &mut aliases, from, None);
                    ensure_participant(&mut participants, &mut aliases, to, None);
                    messages.push(SeqMessage {
                        from: from.to_string(),
                        to: to.to_string(),
                        label,
                        dashed,
                    });
                }
                break;
            }
        }
    }

    if participants.is_empty() || messages.is_empty() {
        return None;
    }

    let box_widths: Vec<usize> = participants
        .iter()
        .map(|id| aliases[id].width() + 4)
        .collect();
    let min_gap = 6usize;
    let mut centers: Vec<usize> = Vec::with_capacity(participants.len());
    let mut cursor = 0usize;
    for (idx, bw) in box_widths.iter().enumerate() {
        centers.push(cursor + bw / 2);
        cursor += bw;
        if idx + 1 < box_widths.len() {
            cursor += min_gap;
        }
    }
    let total_w = cursor;
    if total_w > width as usize {
        return None;
    }

    let mut out = Vec::new();
    // Header boxes
    let mut hdr = [String::new(), String::new(), String::new()];
    for (idx, id) in participants.iter().enumerate() {
        let b = box_lines(&aliases[id], box_widths[idx]);
        hdr[0].push_str(&b[0]);
        hdr[1].push_str(&b[1]);
        hdr[2].push_str(&b[2]);
        if idx + 1 < participants.len() {
            let gap = " ".repeat(min_gap);
            hdr[0].push_str(&gap);
            hdr[1].push_str(&gap);
            hdr[2].push_str(&gap);
        }
    }
    out.extend(hdr);

    let lifeline_row = |total: usize, centers: &[usize]| -> Vec<char> {
        let mut chars = vec![' '; total];
        for &c in centers {
            if c < total {
                chars[c] = '│';
            }
        }
        chars
    };

    for msg in &messages {
        let Some(from_idx) = participants.iter().position(|p| p == &msg.from) else {
            continue;
        };
        let Some(to_idx) = participants.iter().position(|p| p == &msg.to) else {
            continue;
        };
        if from_idx == to_idx {
            continue;
        }
        let c1 = centers[from_idx];
        let c2 = centers[to_idx];
        let (left, right) = if c1 < c2 { (c1, c2) } else { (c2, c1) };

        if !msg.label.is_empty() {
            let mut lchars = lifeline_row(total_w, &centers);
            let avail = right.saturating_sub(left + 2);
            let lbl: String = msg.label.chars().take(avail).collect();
            let start = left + 2;
            for (i, ch) in lbl.chars().enumerate() {
                if start + i < right {
                    lchars[start + i] = ch;
                }
            }
            out.push(lchars.into_iter().collect());
        }

        let mut achars = lifeline_row(total_w, &centers);
        let fill = if msg.dashed { '╌' } else { '─' };
        for ch in achars.iter_mut().take(right).skip(left + 1) {
            *ch = fill;
        }
        if c1 < c2 {
            if right > left + 1 {
                achars[right - 1] = '▶';
            }
        } else if left + 1 < right {
            achars[left + 1] = '◀';
        }
        out.push(achars.into_iter().collect());
    }

    out.push(lifeline_row(total_w, &centers).into_iter().collect());
    push_rendered_rows(out, width, theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_flowchart_lr_and_falls_back_to_td_on_narrow_width() {
        let src = "flowchart LR\n  A[Client] --> B[Daemon]\n  B --> C[Agent]";
        let theme = Theme::default();

        let wide = render_mermaid(src, 80, &theme).expect("wide LR diagram");
        let wide_text: String = wide
            .lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(wide_text.contains("Client"));
        assert!(wide_text.contains("──▶"));

        let narrow = render_mermaid(src, 20, &theme).expect("narrow TD fallback");
        let narrow_text: String = narrow
            .lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(narrow_text.contains("▼"));
    }

    #[test]
    fn renders_sequence_diagram_and_returns_none_for_unsupported_types() {
        let seq = "sequenceDiagram\n  participant U as User\n  participant A as Agent\n  U->>A: prompt\n  A-->>U: reply";
        let theme = Theme::default();
        let rendered = render_mermaid(seq, 80, &theme).expect("sequence diagram");
        let text: String = rendered
            .lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("User"));
        assert!(text.contains("prompt"));
        assert!(text.contains("▶"));
        assert!(text.contains("◀"));

        assert!(render_mermaid("pie title Pets\n  \"Cats\" : 10", 80, &theme).is_none());
    }
}
