---
name: frontend-design
description: Design and build distinctive, high-craft websites, web apps, landing pages, and UI components. Load before writing HTML, CSS, or React UI code when no existing design system dictates the look.
---

# Frontend Design

Shape every interface around its actual subject and medium. Reject generic AI templates and treat typography, layout framing, color discipline, and interaction details as the craft.

## Hard Bans

- **No AI hero template**: never build `tracked uppercase monospace eyebrow + oversized serif title + melodramatic 2-sentence blurb + glowing primary CTA + ghost secondary CTA + 4-column 1px-bordered stat strip`.
- **No default dark-neon palette**: never default to `#0a0a0c` with glowing blue/purple buttons, ambient gradient blobs, or neon `box-shadow` halos.
- **No fake HUD or splash gating**: no non-functional status pills, `SFX ON` toggles, decorative right-margin dot timelines, or "Begin" splash screens hiding the real content. Every visible control must work, and real substance belongs above the fold.
- **No habitual `1px` card boxing**: do not wrap every fact, metric, or section in identical hairline-bordered cards or equal-width 3/4-column grids. Group information with typography, alignment, negative space, and structural rules.
- **No image captions or placeholder slop**: omit redundant captions under images, renders, or UI visuals; never leave `// TODO`, `Lorem ipsum`, or invented metrics; use structured icon sets (`lucide`) instead of emoji or arbitrary SVGs.
- **No melodramatic AI prose**: ban cliché hype ("Born in the neon fever...", "forged in silence...", "delve into", "tapestry"). Use concrete, direct copy.

## Concrete Rules

- **Typography & Google Fonts**: if the project already bundles or imports a sans typeface, use it unless the design deliberately calls for something else. Otherwise, import a deliberate pairing from Google Fonts (`https://fonts.googleapis.com/css2?...`) instead of falling back on generic system stacks or unstyled `Inter`/`Roboto`/`Arial`. Pair a characterful display face (tight tracking and compressed line-height `~0.95–1.05` on large headings) with readable body prose (`55–70ch`) and `tabular-nums` for aligned or live numbers.
- **Match medium to subject**: pick a specific visual reference before writing CSS (editorial print, archival dossier, hardware manual, studio tool, etc.). Restrict shaders/HUD motifs strictly to domains that genuinely call for them; use calm typography, flat surfaces, and real imagery for editorial, place, or profile pages. Follow existing repo design tokens when present.
- **Role-based color & accent restraint**: define semantic tokens (`--bg`, `--surface`, `--ink`, `--muted`, `--border`, `--accent`). Use tinted neutral grounds instead of stark `#fff`/`#000`, keep `--muted` at >= 4.5:1 contrast, and keep `--accent` under ~5% of the viewport surface area.
- **Framed layout & varied density**: maintain consistent left/right outer margins across desktop (`1440px`) and mobile viewports, give primary content dominant weight with quiet secondary metadata, and avoid sloppy sticky nav clutter or edge-to-edge bleed.
- **Motion with intent**:
  - Never animate high-frequency keyboard actions (command palettes, shortcuts).
  - Keep UI transitions under `300ms` with custom `ease-out` (`cubic-bezier(0.23, 1, 0.32, 1)`) for entries/exits and `ease-in-out` (`cubic-bezier(0.77, 0, 0.175, 1)`) for on-screen movement — never `ease-in`.
  - Specify exact properties (`transform, opacity`); never `transition: all`.
  - Enter from `scale(0.95); opacity: 0` (never `scale(0)`), anchor popovers to their trigger `transform-origin`, give buttons `:active` feedback (`transform: scale(0.97)`), and honor `prefers-reduced-motion`.

## Verification

- **Swappability check**: if swapping the title and proper nouns for an unrelated topic would leave the layout, palette, and copy cadence intact, scrap it and redesign for the actual subject.
- **Visual check**: when browser tools are available, inspect the rendered page at desktop and mobile viewports before finishing.
