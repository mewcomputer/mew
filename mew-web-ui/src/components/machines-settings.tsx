import { useEffect, useState, type FormEvent } from "react";
import { Check, Laptop, Pencil, Plus, Server, Trash2, X } from "lucide-react";
import { useNodesStore } from "@/lib/nodes";
import { isDesktopHost } from "@/lib/host";
import { SettingsGroup, SettingsRow } from "@/components/settings-primitives";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";

export function MachinesSettings() {
  const desktop = isDesktopHost();
  const nodes = useNodesStore((s) => s.nodes);
  const activeNodeId = useNodesStore((s) => s.activeNodeId);
  const irohSupported = useNodesStore((s) => s.irohSupported);
  const busy = useNodesStore((s) => s.busy);
  const error = useNodesStore((s) => s.error);
  const hydrate = useNodesStore((s) => s.hydrate);
  const addNode = useNodesStore((s) => s.addNode);
  const renameNode = useNodesStore((s) => s.renameNode);
  const removeNode = useNodesStore((s) => s.removeNode);
  const switchNode = useNodesStore((s) => s.switchNode);

  const [payload, setPayload] = useState("");
  const [name, setName] = useState("");
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editingName, setEditingName] = useState("");

  useEffect(() => {
    hydrate();
  }, [hydrate]);

  if (!desktop) return null;

  const handleAdd = async (event: FormEvent) => {
    event.preventDefault();
    if (!payload.trim() || busy) return;
    const added = await addNode(payload, name);
    if (added) {
      setPayload("");
      setName("");
    }
  };

  const handleSaveRename = async (nodeId: string) => {
    if (!editingName.trim() || busy) return;
    await renameNode(nodeId, editingName);
    setEditingId(null);
    setEditingName("");
  };

  return (
    <div className="space-y-6">
      <SettingsGroup
        title="Machines"
        description="Switch between this computer and remote daemons paired over iroh."
      >
        {nodes.map((node) => {
          const isActive = node.id === activeNodeId;
          const isLocal = node.kind === "local";
          const isEditing = editingId === node.id;

          return (
            <SettingsRow
              key={node.id}
              leading={
                isLocal ? (
                  <Laptop className="h-4 w-4 text-muted-foreground" />
                ) : (
                  <Server className="h-4 w-4 text-muted-foreground" />
                )
              }
              label={
                isEditing ? (
                  <div className="flex items-center gap-1.5">
                    <Input
                      value={editingName}
                      onChange={(e) => setEditingName(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") void handleSaveRename(node.id);
                        if (e.key === "Escape") setEditingId(null);
                      }}
                      className="h-7 text-xs"
                      aria-label="Machine nickname"
                      autoFocus
                    />
                    <Button
                      size="icon"
                      variant="ghost"
                      className="h-7 w-7"
                      aria-label="Save nickname"
                      onClick={() => void handleSaveRename(node.id)}
                    >
                      <Check className="h-3.5 w-3.5" />
                    </Button>
                    <Button
                      size="icon"
                      variant="ghost"
                      className="h-7 w-7"
                      aria-label="Cancel rename"
                      onClick={() => setEditingId(null)}
                    >
                      <X className="h-3.5 w-3.5" />
                    </Button>
                  </div>
                ) : (
                  <span className="inline-flex items-center gap-2">
                    <span>{node.name}</span>
                    {isActive && (
                      <span className="rounded-full bg-primary/15 px-2 py-0.5 text-[10px] font-medium text-primary">
                        Active
                      </span>
                    )}
                  </span>
                )
              }
              description={
                isLocal ? (
                  "Local loopback daemon"
                ) : (
                  <span className="block truncate font-mono text-[11px] text-muted-foreground">
                    {node.id}
                  </span>
                )
              }
              trailing={
                <div className="flex items-center gap-1">
                  {!isActive && (
                    <Button
                      size="sm"
                      variant="outline"
                      className="h-7 text-xs"
                      disabled={busy}
                      onClick={() => void switchNode(node.id)}
                    >
                      Connect
                    </Button>
                  )}
                  {!isLocal && !isEditing && (
                    <>
                      <Button
                        size="icon"
                        variant="ghost"
                        className="h-7 w-7 text-muted-foreground hover:text-foreground"
                        aria-label={`Rename ${node.name}`}
                        disabled={busy}
                        onClick={() => {
                          setEditingId(node.id);
                          setEditingName(node.name);
                        }}
                      >
                        <Pencil className="h-3.5 w-3.5" />
                      </Button>
                      <Button
                        size="icon"
                        variant="ghost"
                        className="h-7 w-7 text-muted-foreground hover:text-destructive"
                        aria-label={`Remove ${node.name}`}
                        disabled={busy}
                        onClick={() => void removeNode(node.id)}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </Button>
                    </>
                  )}
                </div>
              }
            />
          );
        })}

        <form onSubmit={handleAdd} className="space-y-2.5 border-t border-border/60 p-4">
          <div className="text-xs font-medium text-foreground">Add a remote machine</div>
          <Input
            value={payload}
            onChange={(e) => setPayload(e.target.value)}
            placeholder="computer.mew.mew://... or NodeId"
            aria-label="Pairing link or NodeId"
            className="h-8 font-mono text-xs"
            disabled={!irohSupported || busy}
          />
          <div className="flex items-center gap-2">
            <Input
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="Nickname (optional)"
              aria-label="Machine nickname"
              className="h-8 text-xs"
              disabled={!irohSupported || busy}
            />
            <Button
              type="submit"
              size="sm"
              className={cn("h-8 shrink-0 gap-1.5 text-xs")}
              disabled={!irohSupported || busy || !payload.trim()}
            >
              <Plus className="h-3.5 w-3.5" />
              Add machine
            </Button>
          </div>
          {!irohSupported && (
            <p className="text-[11px] text-muted-foreground">
              This desktop build does not include iroh support.
            </p>
          )}
          {error && <p className="text-xs text-destructive">{error}</p>}
        </form>
      </SettingsGroup>
    </div>
  );
}
