import { useCallback, useEffect, useRef, useState } from "react";
import type { MewClientEvents, ProviderEventWire } from "@mew/web-client";
import { getClient } from "../lib/client-ref";
import { wireMessageToChatMessage, type ChatMessage, type MessagePart } from "../stores/session";

export interface UseChildSessionHistoryOptions {
  parentId: string;
  childSessionId: string;
  active: boolean;
  attached: boolean;
  timeoutMessage?: string;
  /** Optional dependency trigger (e.g. agent status or saved receipt id). */
  triggerKey?: unknown;
  /** Subscribe to live per-token provider events while active. */
  stream?: boolean;
}

export interface UseChildSessionHistoryResult {
  messages: ChatMessage[];
  streamingMessage: ChatMessage | null;
  loading: boolean;
  error: string | null;
  refresh: (opts?: { background?: boolean }) => void;
}

function applyStreamEvent(
  prev: ChatMessage | null,
  ev: ProviderEventWire,
  partMap: Map<string, number>,
): ChatMessage | null {
  switch (ev.type) {
    case "part_start": {
      const msg: ChatMessage = prev
        ? { ...prev, parts: [...prev.parts] }
        : { id: "streaming", role: "assistant", parts: [], timestamp: Date.now() };
      let part: MessagePart | null = null;
      if (ev.part.type === "text") {
        // Keep `streaming` unset so MessageItem renders `part.text` rather than
        // pulling the main chat's global `streamingText` buffer from the store.
        part = { type: "text", text: ev.part.text };
      } else if (ev.part.type === "reasoning") {
        part = { type: "reasoning", text: ev.part.text };
      }
      if (!part) return prev;
      partMap.set(ev.part.id, msg.parts.length);
      msg.parts.push(part);
      return msg;
    }
    case "part_delta": {
      if (ev.field !== "text" && ev.field !== "reasoning") return prev;
      const msg: ChatMessage = prev
        ? { ...prev, parts: [...prev.parts] }
        : { id: "streaming", role: "assistant", parts: [], timestamp: Date.now() };
      const idx = partMap.get(ev.part_id);
      if (idx !== undefined) {
        const existing = msg.parts[idx];
        if (existing && (existing.type === "text" || existing.type === "reasoning")) {
          msg.parts[idx] = { ...existing, text: existing.text + ev.delta };
          return msg;
        }
      }
      const nextIdx = msg.parts.length;
      partMap.set(ev.part_id, nextIdx);
      msg.parts.push({
        type: ev.field === "reasoning" ? "reasoning" : "text",
        text: ev.delta,
      });
      return msg;
    }
    case "message_end":
    case "error":
      partMap.clear();
      return null;
    default:
      return prev;
  }
}

/**
 * Shared loader for parent-scoped child session history (`readSubagentHistory`).
 * Coalesces concurrent refreshes into one trailing fetch instead of cancelling
 * in-flight requests, avoids flashing `loading` on background refreshes, and
 * optionally subscribes to live per-token `child-session-stream` events.
 */
export function useChildSessionHistory({
  parentId,
  childSessionId,
  active,
  attached,
  timeoutMessage = "The agent history did not load. Refresh to try again.",
  triggerKey,
  stream = false,
}: UseChildSessionHistoryOptions): UseChildSessionHistoryResult {
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [streamingMessage, setStreamingMessage] = useState<ChatMessage | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const inFlightRef = useRef(false);
  const pendingRef = useRef<{ background: boolean } | null>(null);
  const mountedRef = useRef(true);
  const hasMessagesRef = useRef(false);
  const activeCleanupRef = useRef<(() => void) | null>(null);
  const partMapRef = useRef<Map<string, number>>(new Map());
  const streamMsgRef = useRef<ChatMessage | null>(null);
  const clearStreamOnHistoryRef = useRef(false);
  const streamRafRef = useRef<number | null>(null);
  hasMessagesRef.current = messages.length > 0;

  // Reset in-flight state and transcript whenever switching parent or child session.
  useEffect(() => {
    activeCleanupRef.current?.();
    activeCleanupRef.current = null;
    inFlightRef.current = false;
    pendingRef.current = null;
    partMapRef.current.clear();
    streamMsgRef.current = null;
    clearStreamOnHistoryRef.current = false;
    if (streamRafRef.current !== null) {
      cancelAnimationFrame(streamRafRef.current);
      streamRafRef.current = null;
    }
    setMessages([]);
    setStreamingMessage(null);
    setError(null);
  }, [parentId, childSessionId]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      activeCleanupRef.current?.();
      activeCleanupRef.current = null;
      inFlightRef.current = false;
      pendingRef.current = null;
      if (streamRafRef.current !== null) {
        cancelAnimationFrame(streamRafRef.current);
        streamRafRef.current = null;
      }
    };
  }, []);

  const fetchHistory = useCallback(
    (background: boolean) => {
      const client = getClient();
      if (!active || !attached || !client?.isSessionAttached(parentId)) {
        if (mountedRef.current) setLoading(false);
        return;
      }
      if (inFlightRef.current) {
        const prev = pendingRef.current;
        pendingRef.current = {
          background: prev ? prev.background && background : background,
        };
        return;
      }

      inFlightRef.current = true;
      const requestId = crypto.randomUUID();
      const finish = () => {
        if (activeCleanupRef.current === cleanup) {
          activeCleanupRef.current = null;
        }
        clearTimeout(timer);
        client.off("subagent-history", onHistory);
        inFlightRef.current = false;
        if (mountedRef.current && pendingRef.current) {
          const next = pendingRef.current;
          pendingRef.current = null;
          fetchHistory(next.background);
        }
      };
      const cleanup = () => {
        clearTimeout(timer);
        client.off("subagent-history", onHistory);
        inFlightRef.current = false;
      };
      const fail = (message: string) => {
        if (!mountedRef.current) return;
        setLoading(false);
        setError(message);
        finish();
      };
      const onHistory: MewClientEvents["subagent-history"] = (history) => {
        if (
          history.session_id !== parentId ||
          history.child_session_id !== childSessionId ||
          history.request_id !== requestId
        ) {
          return;
        }
        if (history.error) {
          fail(history.error);
          return;
        }
        if (mountedRef.current) {
          setLoading(false);
          setError(null);
          setMessages(
            history.messages
              .map(wireMessageToChatMessage)
              .filter((message) => message.parts.length > 0 || message.assistantMeta),
          );
          if (clearStreamOnHistoryRef.current) {
            clearStreamOnHistoryRef.current = false;
            partMapRef.current.clear();
            streamMsgRef.current = null;
            setStreamingMessage(null);
          }
        }
        finish();
      };
      const timer = setTimeout(() => fail(timeoutMessage), 10000);
      activeCleanupRef.current = cleanup;
      if (!background || !hasMessagesRef.current) {
        setLoading(true);
      }
      setError(null);
      client.on("subagent-history", onHistory);
      try {
        client.readSubagentHistory(parentId, childSessionId, requestId);
      } catch (err) {
        fail(err instanceof Error ? err.message : "Could not load the agent history.");
      }
    },
    [active, attached, parentId, childSessionId, timeoutMessage],
  );

  const refresh = useCallback(
    (opts?: { background?: boolean }) => {
      fetchHistory(Boolean(opts?.background));
    },
    [fetchHistory],
  );

  useEffect(() => {
    if (!active || !attached) {
      setLoading(false);
      return;
    }
    fetchHistory(false);
  }, [active, attached, parentId, childSessionId, triggerKey, fetchHistory]);

  useEffect(() => {
    const client = getClient();
    const cancelRaf = () => {
      if (streamRafRef.current !== null) {
        cancelAnimationFrame(streamRafRef.current);
        streamRafRef.current = null;
      }
    };
    if (!stream || !active || !attached || !client) {
      cancelRaf();
      partMapRef.current.clear();
      streamMsgRef.current = null;
      clearStreamOnHistoryRef.current = false;
      setStreamingMessage(null);
      return;
    }
    const onStream: MewClientEvents["child-session-stream"] = (ev) => {
      if (ev.session_id !== parentId || ev.child_session_id !== childSessionId) return;
      if (ev.event.type === "message_end") {
        // Keep the streamed message visible until persisted history replaces it atomically.
        cancelRaf();
        setStreamingMessage(streamMsgRef.current);
        clearStreamOnHistoryRef.current = true;
        refresh({ background: true });
        return;
      }
      if (ev.event.type === "error") {
        cancelRaf();
        partMapRef.current.clear();
        streamMsgRef.current = null;
        clearStreamOnHistoryRef.current = false;
        setStreamingMessage(null);
        refresh({ background: true });
        return;
      }
      const next = applyStreamEvent(streamMsgRef.current, ev.event, partMapRef.current);
      if (next === streamMsgRef.current) return;
      streamMsgRef.current = next;
      if (streamRafRef.current === null) {
        streamRafRef.current = requestAnimationFrame(() => {
          streamRafRef.current = null;
          if (mountedRef.current) {
            setStreamingMessage(streamMsgRef.current);
          }
        });
      }
    };
    client.on("child-session-stream", onStream);
    try {
      client.subscribeChildSession(parentId, childSessionId, true);
    } catch {
      // Connection may not be ready.
    }
    return () => {
      cancelRaf();
      client.off("child-session-stream", onStream);
      partMapRef.current.clear();
      streamMsgRef.current = null;
      clearStreamOnHistoryRef.current = false;
      setStreamingMessage(null);
      try {
        client.subscribeChildSession(parentId, childSessionId, false);
      } catch {
        // Connection may already be closed.
      }
    };
  }, [stream, active, attached, parentId, childSessionId, refresh]);

  return { messages, streamingMessage, loading, error, refresh };
}
