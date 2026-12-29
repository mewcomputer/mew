import { useEffect, useState } from "react";
import { FileCode2, FileJson2, FileText, type LucideIcon } from "lucide-react";
import { Markdown, type IslandData } from "@pierre/words/react";
import { createHighlightsPlugin } from "@pierre/words/highlights";
import { createMermaidPlugin } from "@pierre/words/mermaid";
import * as pele from "pele";
import dark from "@pierre/highlights/themes/pierre-dark";
import light from "@pierre/highlights/themes/pierre-light";
import { useSessionStore } from "../stores/session";
import { fileExists } from "../lib/file-existence";
import { PanelIcon } from "./panel-icon";
import "@pierre/words/styles.css";

const plugins = {
  code: createHighlightsPlugin({
    themes: { light, dark },
    defaultColor: "light-dark()",
  }),
  mermaid: createMermaidPlugin(pele, { responsive: true }),
};

const controls = { code: { copy: true, download: false } };

function fileStyle(path: string): { icon: LucideIcon; color: string } {
  const extension = path.split(".").pop()?.toLowerCase();
  if (["json", "jsonl", "yml", "yaml", "toml"].includes(extension ?? "")) {
    return { icon: FileJson2, color: "var(--color-text-success)" };
  }
  if (["ts", "tsx", "js", "jsx", "mjs", "cjs"].includes(extension ?? "")) {
    return { icon: FileCode2, color: "var(--color-text-accent)" };
  }
  if (["rs", "go", "py", "rb", "java", "c", "cpp"].includes(extension ?? "")) {
    return { icon: FileCode2, color: "var(--color-text-warning)" };
  }
  return { icon: FileText, color: "var(--color-text-muted)" };
}

function FileChip({ path, label }: { path: string; label: string }) {
  const sessionId = useSessionStore((state) => state.sessionId);
  const { icon: Icon, color } = fileStyle(path);
  return (
    <button
      type="button"
      title={`Open ${path}`}
      aria-label={`Open ${path}`}
      onClick={() => window.dispatchEvent(new CustomEvent("mew:open-file", { detail: { sessionId, path } }))}
      className="mx-0.5 inline-flex max-w-full items-center gap-1 rounded px-1 py-0.5 align-[-2px] text-foreground hover:bg-muted focus-visible:bg-muted"
    >
      <Icon className="h-3.5 w-3.5 shrink-0" style={{ color }} aria-hidden="true" />
      <span className="truncate">{label}</span>
    </button>
  );
}

function FileRef({ path, label }: { path: string; label: string }) {
  const sessionId = useSessionStore((state) => state.sessionId);
  const connected = useSessionStore((state) => state.connectionState === "connected");
  const [exists, setExists] = useState(false);

  useEffect(() => {
    if (!connected || !sessionId) { setExists(false); return; }
    let active = true;
    void fileExists(sessionId, path).then((found) => { if (active) setExists(found); });
    return () => { active = false; };
  }, [connected, sessionId, path]);

  if (!exists) return <code>{label}</code>;
  return <FileChip path={path} label={label} />;
}

function PanelChip({ extension, panelId, label }: { extension: string; panelId: string; label: string }) {
  const sessionId = useSessionStore((state) => state.sessionId);
  const panelMeta = useSessionStore((state) =>
    state.pluginPanels.find((p) => p.extension === extension && p.panel_id === panelId),
  );
  return (
    <button
      type="button"
      title={`Open panel ${extension}/${panelId}`}
      aria-label={`Open panel ${label}`}
      onClick={() =>
        window.dispatchEvent(
          new CustomEvent("mew:open-panel", {
            detail: { sessionId, extension, panelId, title: panelMeta?.title ?? label },
          }),
        )
      }
      className="mx-0.5 inline-flex max-w-full items-center gap-1 rounded px-1 py-0.5 align-[-2px] text-foreground hover:bg-muted focus-visible:bg-muted"
    >
      <PanelIcon iconSvg={panelMeta?.icon_svg} color={panelMeta?.color} className="h-3.5 w-3.5" />
      <span className="truncate">{label}</span>
    </button>
  );
}

/**
 * Rewrite markdown links `[label](mew://panel/<extension>/<panel_id>)` into
 * inline `:panel` islands outside fenced code blocks and inline code spans so
 * custom panel links remain clickable even if the markdown renderer sanitizes
 * `mew://` URL schemes.
 */
function rewritePanelLinks(markdown: string): string {
  const segments = markdown.split(/(```[\s\S]*?```|`[^`\n]*`)/g);
  return segments
    .map((segment, index) => {
      if (index % 2 === 1) return segment;
      return segment.replace(
        /\[([^\]]+)\]\(mew:\/\/panel\/([A-Za-z0-9._-]+)\/([A-Za-z0-9._-]+)\)/g,
        (_match, label: string, extension: string, panelId: string) => {
          const safeLabel = label.replace(/[[\]]/g, "");
          return `:panel[${safeLabel}]{extension="${extension}" panel="${panelId}"}`;
        },
      );
    })
    .join("");
}

const islands = {
  file: {
    inline: true,
    render: (data: IslandData) => {
      const path = typeof data.path === "string" ? data.path : "";
      if (!path) return null;
      const label = typeof data.label === "string" ? data.label : path;
      return <FileRef path={path} label={label} />;
    },
  },
  panel: {
    inline: true,
    render: (data: IslandData) => {
      const extension = typeof data.extension === "string" ? data.extension : "";
      const panelId = typeof data.panel === "string" ? data.panel : "";
      if (!extension || !panelId) return null;
      const label = typeof data.label === "string" ? data.label : panelId;
      return <PanelChip extension={extension} panelId={panelId} label={label} />;
    },
  },
};

/** Render chat markdown. `highlight` is false while the text is still streaming. */
export function MarkdownBody({
  children,
  highlight = false,
}: {
  children: string;
  highlight?: boolean;
}) {
  return (
    <div className="min-w-0 max-w-full overflow-x-hidden break-words [overflow-wrap:anywhere]">
      <Markdown
        mode="streaming"
        isAnimating={!highlight}
        plugins={plugins}
        controls={controls}
        lineNumbers={false}
        islands={islands}
      >
        {rewritePanelLinks(children)}
      </Markdown>
    </div>
  );
}
