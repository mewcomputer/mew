import { useEffect, useRef, useState } from "react";
import { getClient } from "../lib/client-ref";
import { navigateToSession } from "../lib/router-ref";
import { useSessionStore } from "../stores/session";
import { collectThemePayload } from "./artifact-frame";

export const PLUGIN_PANEL_SANDBOX = "allow-scripts allow-forms";

const PANEL_SDK_SCRIPT = `<script>
(() => {
  if (window.mew) return;
  let seq = 1;
  let initData = null;
  let readySent = false;
  const pending = new Map();
  const eventListeners = new Set();
  const initListeners = new Set();
  const sessionListeners = new Map();

  function post(msg) {
    window.parent.postMessage(msg, "*");
  }

  function applyTheme(data) {
    const root = document.documentElement;
    if (data.vars && typeof data.vars === "object") {
      for (const [k, v] of Object.entries(data.vars)) {
        root.style.setProperty(k, v);
      }
    }
    root.style.colorScheme = data.isDark ? "dark" : "light";
  }

  window.addEventListener("message", (event) => {
    const data = event.data;
    if (!data || typeof data.type !== "string") return;
    if (data.type === "mew:theme") {
      applyTheme(data);
    } else if (data.type === "mew:panel:init") {
      initData = data;
      for (const fn of initListeners) fn(data);
    } else if (data.type === "mew:panel:action-result") {
      const entry = pending.get(data.requestId);
      if (!entry) return;
      pending.delete(data.requestId);
      if (data.error) entry.reject(new Error(data.error));
      else entry.resolve(data.result);
    } else if (data.type === "mew:panel:event") {
      for (const fn of eventListeners) fn(data.payload || {}, data);
    } else if (data.type === "mew:panel:session-stream") {
      const listeners = sessionListeners.get(data.childSessionId);
      if (!listeners) return;
      for (const fn of listeners) fn(data.event, data.childSessionId);
    }
  });

  function ready() {
    if (readySent) return;
    readySent = true;
    post({ type: "mew:panel:ready" });
  }

  window.mew = {
    action(payload) {
      const requestId = "mew_" + (seq++);
      return new Promise((resolve, reject) => {
        pending.set(requestId, { resolve, reject });
        post({ type: "mew:panel:action", requestId, payload });
      });
    },
    onEvent(fn) {
      eventListeners.add(fn);
      return () => eventListeners.delete(fn);
    },
    onInit(fn) {
      initListeners.add(fn);
      if (initData) fn(initData);
      return () => initListeners.delete(fn);
    },
    openSession(sessionId, opts) {
      post({
        type: "mew:host:open-session",
        sessionId,
        ...(opts && typeof opts === "object" ? opts : {}),
      });
    },
    notify(message) {
      post({ type: "mew:host:notify", message });
    },
    setStatus(status, badge) {
      post({
        type: "mew:panel:status",
        status,
        badge: badge == null ? undefined : String(badge),
      });
    },
    subscribeSession(childSessionId, fn) {
      if (!childSessionId || typeof fn !== "function") return () => {};
      let listeners = sessionListeners.get(childSessionId);
      if (!listeners) {
        listeners = new Set();
        sessionListeners.set(childSessionId, listeners);
        post({ type: "mew:panel:subscribe-session", childSessionId });
      }
      listeners.add(fn);
      return () => {
        const current = sessionListeners.get(childSessionId);
        if (!current) return;
        current.delete(fn);
        if (current.size === 0) {
          sessionListeners.delete(childSessionId);
          post({ type: "mew:panel:unsubscribe-session", childSessionId });
        }
      };
    },
    ready,
  };

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", ready, { once: true });
  } else {
    queueMicrotask(ready);
  }
})();
</script>`;

export function injectPanelSdk(html: string): string {
  const headOpen = html.match(/<head(?:\s[^>]*)?>/i);
  if (headOpen && headOpen.index !== undefined) {
    const insertAt = headOpen.index + headOpen[0].length;
    return html.slice(0, insertAt) + "\n" + PANEL_SDK_SCRIPT + "\n" + html.slice(insertAt);
  }
  return PANEL_SDK_SCRIPT + "\n" + html;
}

function isSafeSessionId(id: string): boolean {
  return id.length > 0 && !/[\s/?#]/.test(id) && !id.includes("..");
}

export interface PluginPanelFrameProps {
  extension: string;
  panelId: string;
  sessionId: string | null;
  title?: string;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

/**
 * Renders an extension-provided single-file HTML panel in an opaque-origin
 * sandboxed iframe (`sandbox="allow-scripts"`, no `allow-same-origin`).
 * Bridges theme variables, `plugin-panel-event`, `plugin-panel-action`, and
 * allowlisted host intents over `postMessage`.
 */
export function PluginPanelFrame({
  extension,
  panelId,
  sessionId,
  title,
}: PluginPanelFrameProps) {
  const attached = useSessionStore(
    (s) => Boolean(sessionId) && s.connectionState === "connected" && s.confirmedSessionId === sessionId,
  );
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const iframeReadyRef = useRef(false);
  const lastInitKeyRef = useRef<string | null>(null);
  const subscribedChildrenRef = useRef<Set<string>>(new Set());
  const sentSubscriptionsRef = useRef<Set<string>>(new Set());
  const [html, setHtml] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

  const postToFrame = (message: unknown) => {
    iframeRef.current?.contentWindow?.postMessage(message, "*");
  };

  useEffect(() => {
    const client = getClient();
    if (!client || !extension || !panelId) {
      setError("Panel is unavailable.");
      setLoading(false);
      return;
    }
    let cancelled = false;
    iframeReadyRef.current = false;
    lastInitKeyRef.current = null;
    setLoading(true);
    setError(null);
    void client
      .readPluginPanel(extension, panelId)
      .then((content) => {
        if (cancelled) return;
        setHtml(content);
        setLoading(false);
      })
      .catch((err) => {
        if (cancelled) return;
        setError(err instanceof Error ? err.message : String(err));
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [extension, panelId]);

  useEffect(() => {
    const syncTheme = () => postToFrame(collectThemePayload());
    const observer = new MutationObserver(syncTheme);
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class", "data-theme", "style"],
    });
    return () => observer.disconnect();
  }, []);

  // Replay panel child-session subscriptions whenever attachment is established or restored.
  useEffect(() => {
    const client = getClient();
    if (!attached || !sessionId || !client) {
      sentSubscriptionsRef.current.clear();
      return;
    }
    for (const childId of subscribedChildrenRef.current) {
      if (sentSubscriptionsRef.current.has(childId)) continue;
      sentSubscriptionsRef.current.add(childId);
      try {
        client.subscribeChildSession(sessionId, childId, true);
      } catch {
        sentSubscriptionsRef.current.delete(childId);
      }
    }
  }, [attached, sessionId]);

  useEffect(() => {
    const client = getClient();
    if (!client) return;
    const onEvent = (ev: {
      extension: string;
      panel_id: string;
      session_id: string | null;
      payload: unknown;
    }) => {
      if (ev.extension !== extension || ev.panel_id !== panelId) return;
      if (ev.session_id != null && ev.session_id !== sessionId) return;
      postToFrame({
        type: "mew:panel:event",
        payload: ev.payload,
        sessionId: ev.session_id,
      });
    };
    const onStream = (ev: {
      session_id: string;
      child_session_id: string;
      event: unknown;
    }) => {
      if (ev.session_id !== sessionId) return;
      if (!subscribedChildrenRef.current.has(ev.child_session_id)) return;
      postToFrame({
        type: "mew:panel:session-stream",
        childSessionId: ev.child_session_id,
        event: ev.event,
      });
    };
    client.on("plugin-panel-event", onEvent);
    client.on("child-session-stream", onStream);
    return () => {
      client.off("plugin-panel-event", onEvent);
      client.off("child-session-stream", onStream);
      if (sessionId && sentSubscriptionsRef.current.size > 0) {
        for (const childId of sentSubscriptionsRef.current) {
          try {
            client.subscribeChildSession(sessionId, childId, false);
          } catch {
            // Connection may already be closed.
          }
        }
      }
      sentSubscriptionsRef.current.clear();
      subscribedChildrenRef.current.clear();
    };
  }, [extension, panelId, sessionId]);

  // Re-send init only after the iframe has signalled ready and the session actually changes.
  useEffect(() => {
    if (!iframeReadyRef.current) return;
    const key = `${extension}\0${panelId}\0${sessionId ?? ""}`;
    if (lastInitKeyRef.current === key) return;
    lastInitKeyRef.current = key;
    postToFrame({ type: "mew:panel:init", extension, panelId, sessionId });
  }, [extension, panelId, sessionId]);

  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      const target = iframeRef.current?.contentWindow;
      if (!target || event.source !== target) return;
      const data = event.data;
      if (!isRecord(data) || typeof data.type !== "string") return;

      switch (data.type) {
        case "mew:panel:ready": {
          // A reloaded iframe drops all prior listeners; clear stale child subscriptions.
          const client = getClient();
          if (client && sessionId && sentSubscriptionsRef.current.size > 0) {
            for (const childId of sentSubscriptionsRef.current) {
              try {
                client.subscribeChildSession(sessionId, childId, false);
              } catch {
                // Connection may already be closed.
              }
            }
          }
          sentSubscriptionsRef.current.clear();
          subscribedChildrenRef.current.clear();
          iframeReadyRef.current = true;
          lastInitKeyRef.current = `${extension}\0${panelId}\0${sessionId ?? ""}`;
          postToFrame(collectThemePayload());
          postToFrame({ type: "mew:panel:init", extension, panelId, sessionId });
          break;
        }
        case "mew:panel:action": {
          const client = getClient();
          const requestId = typeof data.requestId === "string" ? data.requestId : undefined;
          if (!client) {
            postToFrame({ type: "mew:panel:action-result", requestId, error: "not connected" });
            break;
          }
          void client
            .sendPluginPanelAction(extension, panelId, sessionId ?? "", data.payload)
            .then((result) => {
              postToFrame({ type: "mew:panel:action-result", requestId, result });
            })
            .catch((err) => {
              postToFrame({
                type: "mew:panel:action-result",
                requestId,
                error: err instanceof Error ? err.message : String(err),
              });
            });
          break;
        }
        case "mew:host:open-session":
          if (typeof data.sessionId === "string" && isSafeSessionId(data.sessionId)) {
            if (data.target === "workbench" && sessionId) {
              window.dispatchEvent(
                new CustomEvent("mew:open-subagent", {
                  detail: {
                    parentSessionId: sessionId,
                    childSessionId: data.sessionId,
                    title: typeof data.title === "string" ? data.title : undefined,
                  },
                }),
              );
            } else {
              navigateToSession(data.sessionId);
            }
          }
          break;
        case "mew:host:notify":
          if (typeof data.message === "string" && data.message.length > 0) {
            useSessionStore.getState().onSlashResult(data.message);
          }
          break;
        case "mew:panel:status":
          if (typeof data.status === "string") {
            window.dispatchEvent(
              new CustomEvent("mew:panel-status", {
                detail: {
                  extension,
                  panelId,
                  sessionId,
                  status: data.status,
                  badge: typeof data.badge === "string" ? data.badge : undefined,
                },
              }),
            );
          }
          break;
        case "mew:panel:subscribe-session": {
          const client = getClient();
          const childId = typeof data.childSessionId === "string" ? data.childSessionId : "";
          if (sessionId && isSafeSessionId(childId)) {
            subscribedChildrenRef.current.add(childId);
            if (attached && client && !sentSubscriptionsRef.current.has(childId)) {
              sentSubscriptionsRef.current.add(childId);
              try {
                client.subscribeChildSession(sessionId, childId, true);
              } catch {
                sentSubscriptionsRef.current.delete(childId);
              }
            }
          }
          break;
        }
        case "mew:panel:unsubscribe-session": {
          const client = getClient();
          const childId = typeof data.childSessionId === "string" ? data.childSessionId : "";
          subscribedChildrenRef.current.delete(childId);
          if (client && sessionId && sentSubscriptionsRef.current.delete(childId)) {
            try {
              client.subscribeChildSession(sessionId, childId, false);
            } catch {
              // Connection may already be closed.
            }
          }
          break;
        }
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [extension, panelId, sessionId, attached]);

  if (loading) {
    return (
      <div className="flex h-full items-center justify-center p-4 text-xs text-muted-foreground">
        Loading {title ?? panelId}…
      </div>
    );
  }
  if (error || html === null) {
    return (
      <div className="flex h-full items-center justify-center p-4 text-xs text-destructive">
        {error ?? "Panel content is unavailable."}
      </div>
    );
  }
  return (
    <iframe
      ref={iframeRef}
      title={title ?? panelId}
      sandbox={PLUGIN_PANEL_SANDBOX}
      srcDoc={injectPanelSdk(html)}
      onLoad={() => {
        postToFrame(collectThemePayload());
      }}
      className="h-full w-full border-0 bg-background"
    />
  );
}
