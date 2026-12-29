import { useEffect, useRef, useState } from "react";
import { ArrowUpRight, RotateCw, Send } from "lucide-react";
import { getClient } from "../lib/client-ref";
import { navigateToSession } from "../lib/router-ref";
import { useSessionStore, type ChatMessage } from "../stores/session";
import { useChildSessionHistory } from "../hooks/use-child-session-history";
import { Button } from "./ui/button";
import { MessageItem } from "./message-item";
import { SubagentIdenticon } from "./subagent-identicon";

export interface ChildSessionTabProps {
  parentId: string;
  childSessionId: string;
  title: string;
  active: boolean;
}

export default function ChildSessionTab({
  parentId,
  childSessionId,
  title,
  active,
}: ChildSessionTabProps) {
  const attached = useSessionStore(
    (s) => s.connectionState === "connected" && s.confirmedSessionId === parentId,
  );
  const { messages, streamingMessage, loading, error: historyError, refresh } = useChildSessionHistory({
    parentId,
    childSessionId,
    active,
    attached,
    stream: true,
    timeoutMessage: "The worker history did not load. Refresh to try again.",
  });
  const [prompt, setPrompt] = useState("");
  const [pendingPrompt, setPendingPrompt] = useState<ChatMessage | null>(null);
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    setPendingPrompt(null);
  }, [childSessionId]);

  useEffect(() => {
    if (!pendingPrompt) return;
    const text = pendingPrompt.parts[0]?.type === "text" ? pendingPrompt.parts[0].text : "";
    const persisted = messages.some(
      (m) =>
        m.role === "user" &&
        m.parts.some((p) => p.type === "text" && p.text.trim() === text.trim()),
    );
    if (persisted) setPendingPrompt(null);
  }, [messages, pendingPrompt]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 96;
    if (nearBottom) {
      el.scrollTop = el.scrollHeight;
    }
  }, [messages.length, pendingPrompt, streamingMessage]);

  async function submitPrompt() {
    const client = getClient();
    const text = prompt.trim();
    if (!client || !attached || !text || sending) return;
    setSending(true);
    setSendError(null);
    setPrompt("");
    setPendingPrompt({
      id: `pending-${Date.now()}`,
      role: "user",
      parts: [{ type: "text", text }],
      timestamp: Date.now(),
    });
    try {
      await client.promptChildSession(parentId, childSessionId, text);
    } catch (err) {
      setPendingPrompt(null);
      setPrompt(text);
      setSendError(err instanceof Error ? err.message : "Failed to send message.");
    } finally {
      setSending(false);
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex shrink-0 items-center gap-2 border-b border-border px-3 py-1.5">
        <SubagentIdenticon seed={childSessionId || title} size={16} />
        <h2 className="min-w-0 flex-1 truncate text-xs font-medium">{title}</h2>
        <Button
          type="button"
          size="icon-sm"
          variant="ghost"
          aria-label="Refresh worker history"
          disabled={!attached || loading}
          onClick={() => refresh()}
        >
          <RotateCw />
        </Button>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          className="h-7 gap-1 px-2 text-xs text-muted-foreground"
          onClick={() => navigateToSession(childSessionId)}
        >
          Open in main chat
          <ArrowUpRight className="h-3.5 w-3.5" />
        </Button>
      </header>
      <div ref={scrollRef} className="min-h-0 flex-1 space-y-4 overflow-y-auto px-3 py-3">
        {historyError && (
          <p role="alert" className="text-xs text-destructive">
            {historyError}
          </p>
        )}
        {loading && (
          <p role="status" className="text-xs text-muted-foreground">
            Loading worker history…
          </p>
        )}
        {!loading && !historyError && messages.length === 0 && !pendingPrompt && !streamingMessage && (
          <p className="text-xs text-muted-foreground">
            {attached
              ? "No messages yet."
              : "Connect to the parent conversation to load worker history."}
          </p>
        )}
        {messages.map((message) => (
          <MessageItem key={message.id} message={message} />
        ))}
        {pendingPrompt && <MessageItem key={pendingPrompt.id} message={pendingPrompt} />}
        {streamingMessage && <MessageItem key="streaming" message={streamingMessage} />}
      </div>
      <form
        className="shrink-0 border-t border-border p-2.5"
        onSubmit={(event) => {
          event.preventDefault();
          void submitPrompt();
        }}
      >
        <div className="flex items-end gap-2 rounded-lg border border-input bg-card px-2.5 py-1.5 focus-within:border-foreground/30">
          <textarea
            className="max-h-24 min-h-[20px] flex-1 resize-none bg-transparent text-xs leading-relaxed text-foreground placeholder:text-muted-foreground focus:outline-none"
            aria-label={`Message ${title}`}
            placeholder={`Message ${title}…`}
            rows={1}
            value={prompt}
            disabled={!attached || sending}
            onChange={(event) => setPrompt(event.currentTarget.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
                event.preventDefault();
                void submitPrompt();
              }
            }}
          />
          <Button
            type="submit"
            size="icon-sm"
            variant="ghost"
            aria-label={`Send message to ${title}`}
            disabled={!attached || sending || !prompt.trim()}
          >
            <Send className="h-3.5 w-3.5" />
          </Button>
        </div>
        {sendError && (
          <p role="alert" className="mt-1 px-1 text-[11px] text-destructive">
            {sendError}
          </p>
        )}
      </form>
    </div>
  );
}
