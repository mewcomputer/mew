import { ChevronLeft, RotateCw } from "lucide-react";
import { getClient } from "../lib/client-ref";
import {
  useSessionStore,
  EMPTY_SUBAGENT_DRAFT,
  sendSubagentGuidance,
  subagentDraftKey,
  type SubagentInfo,
} from "../stores/session";
import { useChildSessionHistory } from "../hooks/use-child-session-history";
import { Button } from "./ui/button";
import { MessageItem } from "./message-item";
import { SubagentIdenticon } from "./subagent-identicon";

export default function SubagentConversation({ parentId, agent, active, onBack }: {
  parentId: string;
  agent: SubagentInfo;
  active: boolean;
  onBack: () => void;
}) {
  const childId = agent.childSessionId;
  const draftKey = subagentDraftKey(parentId, childId);
  const name = agent.displayName ?? agent.name;
  const draft = useSessionStore((s) => s.subagentDrafts.get(draftKey) ?? EMPTY_SUBAGENT_DRAFT);
  const setDraft = useSessionStore((s) => s.setSubagentDraft);
  const attached = useSessionStore((s) => s.connectionState === "connected" && s.confirmedSessionId === parentId);
  const triggerKey = `${agent.status}:${draft.savedRequestId ?? ""}`;
  const { messages, loading, error: historyError, refresh } = useChildSessionHistory({
    parentId,
    childSessionId: childId,
    active,
    attached,
    triggerKey,
  });

  const canSend = active && attached && agent.status === "running";
  const sending = draft.submission?.status === "sending";
  const checking = draft.submission?.status === "checking";
  function sendGuidance() {
    const client = getClient();
    if (canSend && client) {
      void sendSubagentGuidance(client, parentId, childId, agent.parentCallId);
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex shrink-0 items-center gap-2 border-b border-border px-2 py-1">
        <Button type="button" size="icon-sm" variant="ghost" aria-label="Back to agents" onClick={onBack}>
          <ChevronLeft />
        </Button>
        <SubagentIdenticon seed={agent.childSessionId || agent.displayName || agent.parentCallId} size={16} />
        <h2 className="min-w-0 flex-1 truncate text-xs font-medium">{name}</h2>
        <Button type="button" size="icon-sm" variant="ghost" aria-label="Refresh agent history" disabled={!attached || loading} onClick={() => refresh()}>
          <RotateCw />
        </Button>
      </header>
      <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-3 py-3">
        {historyError && <p role="alert" className="text-xs text-destructive">{historyError}</p>}
        {loading && <p role="status" className="text-xs text-muted-foreground">Loading agent history…</p>}
        {!loading && !historyError && messages.length === 0 && (
          <p className="text-xs text-muted-foreground">{attached ? "No messages yet." : "Connect to the parent conversation to load agent history."}</p>
        )}
        {messages.map((message) => <MessageItem key={message.id} message={message} />)}
      </div>
      {(agent.status === "running" || draft.text || draft.savedRequestId) && (
        <form className="shrink-0 space-y-2 border-t border-border p-3" onSubmit={(event) => { event.preventDefault(); sendGuidance(); }}>
          {(agent.status === "running" || draft.text) && (
            <textarea
              className="block w-full resize-y rounded-md border border-input bg-transparent px-2 py-1.5 text-xs focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              aria-label={`Guidance for ${name}`}
              placeholder="Guide this agent"
              rows={2}
              value={draft.text}
              readOnly={agent.status !== "running" || sending}
              onChange={(event) => {
                const current = useSessionStore.getState().subagentDrafts.get(draftKey) ?? EMPTY_SUBAGENT_DRAFT;
                setDraft(draftKey, { ...current, text: event.currentTarget.value });
              }}
            />
          )}
          {draft.error && !checking && <p role="alert" className="text-xs text-destructive">{draft.error}</p>}
          {draft.savedRequestId && <p role="status" className="text-xs text-muted-foreground">Guidance saved.</p>}
          {agent.status === "running" && (
            <Button type="submit" size="sm" disabled={!canSend || sending || checking || !draft.text.trim()} aria-busy={sending || checking}>
              {sending ? "Sending…" : checking ? "Checking delivery…" : "Send guidance"}
            </Button>
          )}
        </form>
      )}
    </div>
  );
}
