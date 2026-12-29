import { LayoutPanelLeft } from "lucide-react";
import { cn } from "../lib/utils";

const PANEL_COLOR_MAP: Record<string, string> = {
  blue: "#3b82f6",
  emerald: "#10b981",
  amber: "#f59e0b",
  rose: "#f43f5e",
  violet: "#8b5cf6",
  cyan: "#06b6d4",
  orange: "#f97316",
  slate: "#64748b",
};

const HEX_COLOR_RE = /^#[0-9a-fA-F]{6}$/;

/** Resolve a semantic panel color token or `#RRGGBB` hex string to a CSS color. */
export function resolvePanelColor(color?: string): string | undefined {
  if (!color) return undefined;
  const trimmed = color.trim().toLowerCase();
  if (trimmed in PANEL_COLOR_MAP) return PANEL_COLOR_MAP[trimmed];
  if (HEX_COLOR_RE.test(trimmed)) return trimmed;
  return undefined;
}

export interface PanelIconProps {
  iconSvg?: string;
  color?: string;
  className?: string;
}

/**
 * Render an extension panel's optional lined SVG via CSS `mask-image` tinted
 * by `color` (or `currentColor`), falling back to `LayoutPanelLeft`.
 */
export function PanelIcon({ iconSvg, color, className }: PanelIconProps) {
  const resolvedColor = resolvePanelColor(color);
  const trimmed = iconSvg?.trim();
  if (trimmed && trimmed.toLowerCase().startsWith("<svg")) {
    const maskUrl = `url("data:image/svg+xml;utf8,${encodeURIComponent(trimmed)}")`;
    return (
      <span
        aria-hidden="true"
        data-panel-icon="svg"
        className={cn("inline-block shrink-0", className)}
        style={{
          backgroundColor: resolvedColor ?? "currentColor",
          maskImage: maskUrl,
          WebkitMaskImage: maskUrl,
          maskRepeat: "no-repeat",
          WebkitMaskRepeat: "no-repeat",
          maskPosition: "center",
          WebkitMaskPosition: "center",
          maskSize: "contain",
          WebkitMaskSize: "contain",
        }}
      />
    );
  }
  return (
    <LayoutPanelLeft
      aria-hidden="true"
      className={cn("shrink-0", !resolvedColor && "text-muted-foreground", className)}
      style={resolvedColor ? { color: resolvedColor } : undefined}
    />
  );
}
