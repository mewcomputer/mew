import { useEffect, useRef } from "react";
import type { PluginPanelInfo } from "@mew/web-client";
import {
  createWorkbenchTab,
  type WorkbenchTab,
  type WorkbenchTabsAction,
  type WorkbenchTabsState,
} from "../lib/workbench-tabs";
import { isSafeArtifactUrl } from "../components/artifact-frame";

const VALID_PANEL_STATUSES = new Set(["idle", "running", "attention", "error"]);

export interface UseWorkbenchWindowEventsOptions {
  sessionId: string | null;
  pluginPanels: PluginPanelInfo[];
  tabsState: WorkbenchTabsState;
  applyAction: (action: WorkbenchTabsAction) => void;
  onOpenChange: (open: boolean) => void;
  openChangedFile: (path: string, focus?: boolean) => void;
}

/**
 * Subscribes to `mew:*` window events (`open-file`, `open-panel`,
 * `panel-status`, `open-subagent`, `open-artifact`) and dispatches matching
 * tab operations into the right-rail workbench.
 */
export function useWorkbenchWindowEvents({
  sessionId,
  pluginPanels,
  tabsState,
  applyAction,
  onOpenChange,
  openChangedFile,
}: UseWorkbenchWindowEventsOptions): void {
  const openFileRef = useRef(openChangedFile);
  openFileRef.current = openChangedFile;
  const openChangeRef = useRef(onOpenChange);
  openChangeRef.current = onOpenChange;
  const pluginPanelsRef = useRef(pluginPanels);
  pluginPanelsRef.current = pluginPanels;
  const tabsStateRef = useRef(tabsState);
  tabsStateRef.current = tabsState;
  const applyActionRef = useRef(applyAction);
  applyActionRef.current = applyAction;

  useEffect(() => {
    const receive = (event: Event) => {
      const detail = (event as CustomEvent<{ sessionId?: string | null; path?: string }>).detail;
      if (!detail?.path || detail.sessionId !== sessionId) return;
      openChangeRef.current(true);
      openFileRef.current(detail.path, true);
    };
    window.addEventListener("mew:open-file", receive);
    return () => window.removeEventListener("mew:open-file", receive);
  }, [sessionId]);

  useEffect(() => {
    const receive = (event: Event) => {
      const detail = (event as CustomEvent<{
        extension?: string;
        panelId?: string;
        title?: string;
        sessionId?: string | null;
      }>).detail;
      if (!detail?.extension || !detail.panelId) return;
      if (detail.sessionId != null && detail.sessionId !== sessionId) return;
      openChangeRef.current(true);
      const existing = tabsStateRef.current.tabs.find(
        (tab) =>
          tab.kind === "plugin-panel" &&
          tab.payload?.extension === detail.extension &&
          tab.payload?.panelId === detail.panelId,
      );
      if (existing) {
        applyActionRef.current({ type: "select", id: existing.id });
        return;
      }
      const registered = pluginPanelsRef.current.find(
        (p) => p.extension === detail.extension && p.panel_id === detail.panelId,
      );
      applyActionRef.current({
        type: "add",
        tab: createWorkbenchTab("plugin-panel", {
          title: detail.title?.trim() || registered?.title || detail.panelId,
          sessionId: sessionId ?? undefined,
          payload: { extension: detail.extension, panelId: detail.panelId },
        }),
      });
    };
    window.addEventListener("mew:open-panel", receive);
    return () => window.removeEventListener("mew:open-panel", receive);
  }, [sessionId]);

  useEffect(() => {
    const receive = (event: Event) => {
      const detail = (event as CustomEvent<{
        extension?: string;
        panelId?: string;
        sessionId?: string | null;
        status?: string;
        badge?: string;
      }>).detail;
      if (!detail?.extension || !detail.panelId || !detail.status) return;
      if (detail.sessionId != null && detail.sessionId !== sessionId) return;
      if (!VALID_PANEL_STATUSES.has(detail.status)) return;
      const existing = tabsStateRef.current.tabs.find(
        (tab) =>
          tab.kind === "plugin-panel" &&
          tab.payload?.extension === detail.extension &&
          tab.payload?.panelId === detail.panelId,
      );
      if (!existing) return;
      const nextStatus = detail.status as WorkbenchTab["status"];
      const nextBadge = detail.badge?.trim().slice(0, 12) || undefined;
      if (existing.status === nextStatus && existing.payload?.badge === nextBadge) return;
      applyActionRef.current({
        type: "update",
        id: existing.id,
        patch: {
          status: nextStatus,
          payload: { ...existing.payload, badge: nextBadge },
        },
      });
    };
    window.addEventListener("mew:panel-status", receive);
    return () => window.removeEventListener("mew:panel-status", receive);
  }, [sessionId]);

  useEffect(() => {
    const receive = (event: Event) => {
      const detail = (event as CustomEvent<{
        parentSessionId?: string | null;
        childSessionId?: string;
        title?: string;
      }>).detail;
      const childSessionId = detail?.childSessionId;
      if (!childSessionId) return;
      if (detail.parentSessionId != null && detail.parentSessionId !== sessionId) return;
      openChangeRef.current(true);
      const existing = tabsStateRef.current.tabs.find(
        (tab) =>
          tab.kind === "subagent" &&
          tab.payload?.childSessionId === childSessionId,
      );
      if (existing) {
        const nextTitle = detail.title?.trim();
        if (nextTitle && nextTitle !== existing.title) {
          applyActionRef.current({
            type: "update",
            id: existing.id,
            patch: { title: nextTitle },
          });
        }
        applyActionRef.current({ type: "select", id: existing.id });
        return;
      }
      applyActionRef.current({
        type: "add",
        tab: createWorkbenchTab("subagent", {
          title: detail.title?.trim() || "Subagent",
          sessionId: sessionId ?? undefined,
          payload: {
            parentSessionId: detail.parentSessionId ?? sessionId ?? undefined,
            childSessionId,
          },
        }),
      });
    };
    window.addEventListener("mew:open-subagent", receive);
    return () => window.removeEventListener("mew:open-subagent", receive);
  }, [sessionId]);

  useEffect(() => {
    const receive = (event: Event) => {
      const detail = (event as CustomEvent<{
        sessionId?: string | null;
        title?: string;
        url?: string;
        sourcePath?: string;
        version?: number;
      }>).detail;
      if (!isSafeArtifactUrl(detail?.url)) return;
      if (detail.sessionId != null && detail.sessionId !== sessionId) return;
      openChangeRef.current(true);
      const existing = tabsStateRef.current.tabs.find(
        (tab) =>
          tab.kind === "artifact" &&
          ((detail.sourcePath && tab.payload?.sourcePath === detail.sourcePath) ||
            tab.payload?.url === detail.url),
      );
      if (existing) {
        applyActionRef.current({
          type: "update",
          id: existing.id,
          patch: {
            title: detail.title?.trim() || existing.title,
            payload: {
              ...existing.payload,
              url: detail.url,
              sourcePath: detail.sourcePath ?? existing.payload?.sourcePath,
              version: detail.version ?? existing.payload?.version,
            },
          },
        });
        applyActionRef.current({ type: "select", id: existing.id });
        return;
      }
      applyActionRef.current({
        type: "add",
        tab: createWorkbenchTab("artifact", {
          title: detail.title?.trim() || "Artifact",
          sessionId: sessionId ?? undefined,
          payload: {
            url: detail.url,
            sourcePath: detail.sourcePath,
            version: detail.version,
          },
        }),
      });
    };
    window.addEventListener("mew:open-artifact", receive);
    return () => window.removeEventListener("mew:open-artifact", receive);
  }, [sessionId]);
}
