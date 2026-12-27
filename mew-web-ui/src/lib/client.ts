import { MewClient } from "@mew/web-client";
import { bridgeClientToStore, useSessionStore } from "../stores/session";
import { setClient } from "./client-ref";
import { clearFileExistenceCache } from "./file-existence";
import { getWebSocketUrl, isDesktopHost } from "./host";
import { setupAutomationSync } from "./automation-sync";

export const LOCAL_NODE_ID = "local";

let clientInstance: MewClient | null = null;
let activeNodeId = LOCAL_NODE_ID;
let detachBridge: (() => void) | null = null;

function createAndAttach(url: string): MewClient {
  const client = new MewClient(url, {
    debug: false,
    clientKind: isDesktopHost() ? "desktop" : "web",
  });
  setClient(client);
  detachBridge = bridgeClientToStore(client);
  setupAutomationSync(client);
  return client;
}

export function getClient(): MewClient {
  if (!clientInstance) {
    clientInstance = createAndAttach(getWebSocketUrl());
  }
  return clientInstance;
}

export function getActiveNodeId(): string {
  return activeNodeId;
}

export function isActiveNodeLocal(): boolean {
  return activeNodeId === LOCAL_NODE_ID;
}

/** Switch the active daemon connection to another local or paired remote node. */
export async function switchClientNode(nodeId: string, websocketUrl: string): Promise<MewClient> {
  if (clientInstance && activeNodeId === nodeId) {
    return clientInstance;
  }
  detachBridge?.();
  detachBridge = null;
  if (clientInstance) {
    try {
      clientInstance.disconnect();
    } catch {
      // Ignore disconnect errors while switching nodes.
    }
    clientInstance = null;
  }

  activeNodeId = nodeId;
  clearFileExistenceCache();
  useSessionStore.getState().resetForNodeSwitch();

  const client = createAndAttach(websocketUrl);
  clientInstance = client;
  try {
    await client.connect();
    const version = await client.ping();
    if (clientInstance === client) {
      useSessionStore.setState({ connectionState: "connected", daemonVersion: version });
      void client.listSessions().catch(() => {});
      void client.listModels().catch(() => {});
      client.listProjects();
      void client.listPersonas().catch(() => {});
    }
  } catch (err) {
    if (clientInstance === client) {
      useSessionStore.setState({
        connectionState: "disconnected",
        sessionsLoading: false,
        connectionError: err instanceof Error ? err.message : String(err),
      });
    }
  }
  return client;
}

export const SESSION_ID_KEY = "mew.sessionId";
