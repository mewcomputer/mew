import { afterEach, describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { MewClient, type MewWebSocket } from "@mew/web-client";
import { bridgeClientToStore, useSessionStore } from "../stores/session";
import { setClient } from "../lib/client-ref";
import { fileExists, invalidateFileExistenceCache } from "../lib/file-existence";
import { PermissionToast } from "../components/permission-toast";
import { CommandPalette } from "../components/command-palette";
import { ThemeProvider } from "../lib/theme";

vi.mock("@tanstack/react-router", () => ({
  useRouter: () => ({ navigate: vi.fn() }),
}));

class FakeSocket implements MewWebSocket {
  sent: Record<string, unknown>[] = [];
  private listeners = new Map<string, Set<(...args: unknown[]) => void>>();

  send(data: string) {
    this.sent.push(JSON.parse(data) as Record<string, unknown>);
  }

  close(code = 1000, reason = "") {
    this.dispatch("close", { code, reason });
  }

  addEventListener: MewWebSocket["addEventListener"] = (type: string, listener: (...args: never[]) => void) => {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set());
    this.listeners.get(type)!.add(listener as (...args: unknown[]) => void);
  };

  removeEventListener(type: string, listener: (...args: unknown[]) => void) {
    this.listeners.get(type)?.delete(listener);
  }

  open() {
    this.dispatch("open");
  }

  peerSend(payload: Record<string, unknown>) {
    this.dispatch("message", { data: JSON.stringify(payload) });
  }

  private dispatch(type: string, event?: unknown) {
    for (const listener of [...(this.listeners.get(type) ?? [])]) {
      listener(event);
    }
  }
}

describe("phase 1 web UI fixes", () => {
  afterEach(() => {
    invalidateFileExistenceCache("sess-1");
    setClient(null);
    useSessionStore.setState({
      sessionId: null,
      messages: [],
      streamingPartId: null,
      streamingText: "",
      streamingReasoningId: null,
      streamingReasoningText: "",
      filePreview: null,
      pendingPermissions: [],
    });
  });

  it("clones message and parts on part_end instead of mutating in place", () => {
    useSessionStore.setState({
      messages: [],
      streamingPartId: null,
      streamingText: "",
      streamingReasoningId: null,
      streamingReasoningText: "",
    });
    const store = useSessionStore.getState();
    store.onProviderEvent({
      type: "part_start",
      part: { id: "p1", message_id: "m1", session_id: "sess-1", type: "text", text: "" },
    });
    store.onProviderEvent({
      type: "part_delta",
      part_id: "p1",
      field: "text",
      delta: "hello world",
    });

    const beforeMessages = useSessionStore.getState().messages;
    const beforeLast = beforeMessages[0]!;
    const beforeParts = beforeLast.parts;
    const beforePart = beforeParts[0]!;

    useSessionStore.getState().onProviderEvent({
      type: "part_end",
      part_id: "p1",
    });

    const afterMessages = useSessionStore.getState().messages;
    const afterLast = afterMessages[0]!;
    const afterParts = afterLast.parts;
    const afterPart = afterParts[0]!;

    expect(afterMessages).not.toBe(beforeMessages);
    expect(afterLast).not.toBe(beforeLast);
    expect(afterParts).not.toBe(beforeParts);
    expect(afterPart).not.toBe(beforePart);
    expect(beforePart).toMatchObject({ type: "text", text: "", streaming: true });
    expect(afterPart).toMatchObject({ type: "text", text: "hello world", streaming: false });
  });

  it("does not overwrite active filePreview when fileExists probes a path", async () => {
    let socket!: FakeSocket;
    const client = new MewClient("ws://test/", {
      socketFactory: () => {
        socket = new FakeSocket();
        return socket;
      },
    });
    setClient(client);
    const detach = bridgeClientToStore(client);
    const connected = client.connect();
    socket.open();
    await connected;

    const existingPreview = {
      path: "src/app.ts",
      content: "export const ok = true;\n",
      truncated: false,
      language: "ts",
    };
    useSessionStore.setState({
      sessionId: "sess-1",
      filePreview: existingPreview,
    });

    const probe = fileExists("sess-1", "README.md");
    socket.peerSend({
      type: "file_preview",
      session_id: "sess-1",
      path: "README.md",
      content: "#",
      truncated: true,
      language: "md",
    });

    await expect(probe).resolves.toBe(true);
    expect(useSessionStore.getState().filePreview).toEqual(existingPreview);

    detach();
    client.disconnect();
  });

  it("renders PermissionToast as an alertdialog with pending count badge", () => {
    useSessionStore.setState({
      pendingPermissions: [
        { requestId: "req-1", toolName: "read", input: { path: "a.txt" } },
        { requestId: "req-2", toolName: "bash", input: { command: "ls" } },
      ],
    });
    const onResolve = vi.fn();
    render(<PermissionToast onResolve={onResolve} />);

    const dialog = screen.getByRole("alertdialog", { name: /permission requested for bash/i });
    expect(dialog).toBeTruthy();
    expect(screen.getByText("2 pending")).toBeTruthy();
  });

  it("opens CommandPalette cleanly while disconnected without throwing", () => {
    const client = new MewClient("ws://test/", {
      socketFactory: () => new FakeSocket(),
    });
    const onOpenChange = vi.fn();

    render(
      <ThemeProvider>
        <CommandPalette client={client} open={true} onOpenChange={onOpenChange} />
      </ThemeProvider>,
    );

    expect(screen.getByText("Command palette")).toBeTruthy();
    expect(screen.getByPlaceholderText(/search sessions/i)).toBeTruthy();
  });
});
