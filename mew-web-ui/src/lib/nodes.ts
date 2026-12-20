import { create } from "zustand";
import { switchClientNode } from "./client";
import { getHostBootstrap, hostRequest, isDesktopHost, type DesktopNode } from "./host";

export const LOCAL_NODE_ID = "local";

interface NodesState {
  nodes: DesktopNode[];
  activeNodeId: string;
  irohSupported: boolean;
  busy: boolean;
  error: string | null;
  hydrate: () => void;
  refreshNodes: () => Promise<void>;
  addNode: (payload: string, name?: string) => Promise<DesktopNode | null>;
  renameNode: (nodeId: string, name: string) => Promise<void>;
  removeNode: (nodeId: string) => Promise<void>;
  switchNode: (nodeId: string) => Promise<void>;
  clearError: () => void;
}

function initialNodes(): DesktopNode[] {
  const bootstrap = getHostBootstrap();
  if (bootstrap?.nodes && bootstrap.nodes.length > 0) {
    return bootstrap.nodes;
  }
  const url = bootstrap?.websocketUrl ?? bootstrap?.daemonUrl ?? "";
  return [
    {
      id: LOCAL_NODE_ID,
      name: "This computer",
      kind: "local",
      websocketUrl: url,
      addedAt: 0,
      lastConnectedAt: null,
      lastKnownVersion: null,
    },
  ];
}

export const useNodesStore = create<NodesState>((set, get) => ({
  nodes: initialNodes(),
  activeNodeId: LOCAL_NODE_ID,
  irohSupported: getHostBootstrap()?.irohSupported ?? false,
  busy: false,
  error: null,

  hydrate: () => {
    const bootstrap = getHostBootstrap();
    set({
      nodes: initialNodes(),
      irohSupported: bootstrap?.irohSupported ?? false,
    });
  },

  refreshNodes: async () => {
    if (!isDesktopHost()) return;
    try {
      const nodes = await hostRequest<DesktopNode[]>({ type: "list_nodes" });
      if (Array.isArray(nodes) && nodes.length > 0) {
        set({ nodes, error: null });
      }
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  addNode: async (payload, name) => {
    set({ busy: true, error: null });
    try {
      const res = await hostRequest<{ node: DesktopNode; nodes: DesktopNode[] }>({
        type: "add_node",
        payload: payload.trim(),
        ...(name?.trim() ? { name: name.trim() } : {}),
      });
      set({ nodes: res.nodes, busy: false });
      return res.node;
    } catch (err) {
      set({ busy: false, error: err instanceof Error ? err.message : String(err) });
      return null;
    }
  },

  renameNode: async (nodeId, name) => {
    set({ busy: true, error: null });
    try {
      const res = await hostRequest<{ nodes: DesktopNode[] }>({
        type: "rename_node",
        nodeId,
        name: name.trim(),
      });
      set({ nodes: res.nodes, busy: false });
    } catch (err) {
      set({ busy: false, error: err instanceof Error ? err.message : String(err) });
    }
  },

  removeNode: async (nodeId) => {
    set({ busy: true, error: null });
    try {
      const res = await hostRequest<{ nodes: DesktopNode[] }>({
        type: "remove_node",
        nodeId,
      });
      const wasActive = get().activeNodeId === nodeId;
      set({ nodes: res.nodes, busy: false });
      if (wasActive) {
        const local = res.nodes.find((n) => n.id === LOCAL_NODE_ID);
        if (local) {
          set({ activeNodeId: local.id });
          await switchClientNode(local.id, local.websocketUrl);
        }
      }
    } catch (err) {
      set({ busy: false, error: err instanceof Error ? err.message : String(err) });
    }
  },

  switchNode: async (nodeId) => {
    const target = get().nodes.find((n) => n.id === nodeId);
    if (!target) return;
    set({ activeNodeId: target.id, error: null });
    await switchClientNode(target.id, target.websocketUrl);
  },

  clearError: () => set({ error: null }),
}));
