import { useEffect } from "react";
import { ShieldCheck, ShieldX, ShieldAlert } from "lucide-react";
import { useSessionStore } from "../stores/session";

export function PermissionToast({
  onResolve,
}: {
  onResolve: (requestId: string, decision: "allow_once" | "allow_session" | "deny") => void;
}) {
  const pending = useSessionStore((s) => s.pendingPermissions);
  const latest = pending.length > 0 ? pending[pending.length - 1] : undefined;

  useEffect(() => {
    if (!latest) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.repeat || event.metaKey || event.ctrlKey || event.altKey) return;
      const target = event.target instanceof HTMLElement ? event.target : null;
      const inInteractiveOrTerminal = Boolean(
        target && (
          target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable ||
          target.closest(
            'button, a, select, [role="button"], [role="menuitem"], [role="dialog"], [role="textbox"], [data-terminal-surface], [data-testid="terminal-viewport"], canvas',
          )
        ),
      );
      if (inInteractiveOrTerminal) return;

      if (event.key === "Enter") {
        event.preventDefault();
        onResolve(latest.requestId, "allow_once");
      } else if (event.key.toLowerCase() === "a") {
        event.preventDefault();
        onResolve(latest.requestId, "allow_session");
      } else if (event.key === "Escape") {
        event.preventDefault();
        onResolve(latest.requestId, "deny");
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [latest, onResolve]);

  if (!latest) return null;

  return (
    <div
      role="alertdialog"
      aria-label={`Permission requested for ${latest.toolName}`}
      className="motion-enter mb-2 w-full rounded-xl border border-text-warning/50 bg-popover p-3 text-popover-foreground shadow-sm"
    >
      <div className="flex items-start gap-3">
        <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0 text-text-warning" aria-hidden="true" />
        <div className="min-w-0 flex-1">
          <div className="flex items-center justify-between gap-2">
            <p className="text-xs font-medium sm:text-sm">
              Permission requested: <span className="font-mono">{latest.toolName}</span>
            </p>
            {pending.length > 1 && (
              <span className="shrink-0 rounded-full bg-muted px-2 py-0.5 text-[11px] font-medium text-muted-foreground tabular-nums">
                {pending.length} pending
              </span>
            )}
          </div>
          <pre className="mt-2 max-h-28 overflow-auto rounded bg-muted p-2 text-xs">
            {JSON.stringify(latest.input, null, 2)}
          </pre>
          <div className="mt-2.5 flex flex-wrap gap-2">
            <button
              type="button"
              onClick={() => onResolve(latest.requestId, "allow_once")}
              className="motion-pressable flex items-center gap-1.5 rounded-md border border-text-success/40 bg-surface-success px-3 py-1 text-xs font-medium text-text-success hover:opacity-90"
            >
              <ShieldCheck className="h-3 w-3" aria-hidden="true" />
              Allow Once
              <kbd className="rounded bg-background/60 px-1 text-[10px] text-muted-foreground">↵</kbd>
            </button>
            <button
              type="button"
              onClick={() => onResolve(latest.requestId, "allow_session")}
              className="motion-pressable flex items-center gap-1.5 rounded-md border border-border bg-secondary px-3 py-1 text-xs font-medium text-secondary-foreground hover:bg-secondary/80"
            >
              Allow Session
              <kbd className="rounded bg-background/60 px-1 text-[10px] text-muted-foreground">A</kbd>
            </button>
            <button
              type="button"
              onClick={() => onResolve(latest.requestId, "deny")}
              className="motion-pressable flex items-center gap-1.5 rounded-md border border-text-error/40 bg-surface-error px-3 py-1 text-xs font-medium text-text-error hover:opacity-90"
            >
              <ShieldX className="h-3 w-3" aria-hidden="true" />
              Deny
              <kbd className="rounded bg-background/60 px-1 text-[10px] text-muted-foreground">Esc</kbd>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
