import { ChevronRight, FileDiff } from "lucide-react";
import { selectSessionRunning, useSessionStore } from "../stores/session";
import { useOptionalWorkspaceFrame } from "./workspace-frame";

function basename(path: string): string {
  const parts = path.split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** Compact end-of-turn diff summary bar rendered above the composer when the
 *  active workspace has uncommitted changes and no turn is currently running. */
export function ChangesBar() {
  const sessionId = useSessionStore((s) => s.sessionId);
  const running = useSessionStore(selectSessionRunning);
  const gitStatus = useSessionStore((s) => s.gitStatus);
  const changeStats = useSessionStore(
    (s) => s.availableSessions.find((session) => session.session_id === sessionId)?.change_stats,
  );
  const frame = useOptionalWorkspaceFrame();

  if (running || gitStatus.length === 0) return null;

  const visibleFiles = gitStatus.slice(0, 3);
  const extraCount = gitStatus.length - visibleFiles.length;

  return (
    <div
      role="region"
      aria-label="Workspace changes"
      className="mx-auto mb-2 flex w-full max-w-full flex-wrap items-center justify-between gap-2 rounded-xl border border-border bg-card/90 px-3 py-1.5 text-xs shadow-sm backdrop-blur"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        <FileDiff className="h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
        <span className="font-medium text-foreground tabular-nums">
          {gitStatus.length} {gitStatus.length === 1 ? "file" : "files"} changed
        </span>
        {changeStats && (changeStats.added > 0 || changeStats.removed > 0) && (
          <span className="flex items-center gap-1 font-mono text-[11px] tabular-nums">
            <span className="text-text-success">+{changeStats.added.toLocaleString()}</span>
            <span className="text-text-error">-{changeStats.removed.toLocaleString()}</span>
          </span>
        )}
        <div className="hidden min-w-0 items-center gap-1 sm:flex">
          {visibleFiles.map((entry) => (
            <button
              key={entry.path}
              type="button"
              onClick={() => frame?.openWorkbenchFile(entry.path)}
              title={entry.path}
              className="max-w-[140px] truncate rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              {basename(entry.path)}
            </button>
          ))}
          {extraCount > 0 && (
            <span className="text-[11px] text-muted-foreground tabular-nums">+{extraCount}</span>
          )}
        </div>
      </div>
      <button
        type="button"
        onClick={() => frame?.openWorkbenchSurface("changes")}
        className="motion-pressable inline-flex shrink-0 items-center gap-0.5 rounded-md px-2 py-1 font-medium text-text-accent hover:bg-accent"
      >
        <span>Review</span>
        <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
      </button>
    </div>
  );
}
