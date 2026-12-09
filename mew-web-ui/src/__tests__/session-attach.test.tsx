import { afterEach, expect, it, vi } from "vitest";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { MewClient, type MewWebSocket, type ServerMessage } from "@mew/web-client";
import { useSessionStore } from "../stores/session";

const fixtures = vi.hoisted(() => ({ client: null as MewClient | null, router: { navigate: vi.fn(), state: { location: { pathname: "/session/wanted" } } } }));
vi.mock("@tanstack/react-router", () => ({ useRouter: () => fixtures.router }));
vi.mock("../lib/client", () => ({ getClient: () => fixtures.client!, SESSION_ID_KEY: "mew.sessionId" }));

import { useSessionAttach } from "../lib/hooks";

afterEach(() => { cleanup(); fixtures.client?.disconnect(); fixtures.client = null; localStorage.clear(); vi.clearAllMocks(); });

class TestSocket extends EventTarget {
  sent: Record<string, unknown>[] = [];
  send(data: string) { this.sent.push(JSON.parse(data)); }
  close() { this.dispatchEvent(new Event("close")); }
  server(message: ServerMessage) { this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(message) })); }
}

it("returns to the latest selected session after an intervening attach completes", async () => {
  const socket = new TestSocket();
  const client = new MewClient("ws://test", { socketFactory: () => socket as unknown as MewWebSocket });
  fixtures.client = client;
  const connected = client.connect();
  socket.dispatchEvent(new Event("open"));
  await connected;
  socket.server({ type: "session_ready", session_id: "a" });
  useSessionStore.setState({ connectionState: "connected", sessionId: "a" });
  const hook = renderHook(({ id }) => useSessionAttach(id), { initialProps: { id: "a" } });
  expect(hook.result.current.ready).toBe(true);
  hook.rerender({ id: "b" });
  await waitFor(() => expect(socket.sent).toContainEqual({ type: "attach_session", session_id: "b", client_kind: "web" }));
  hook.rerender({ id: "a" });
  expect(hook.result.current.ready).toBe(false);
  fixtures.router.state.location.pathname = "/settings";
  act(() => {
    socket.server({ type: "session_ready", session_id: "b" });
    useSessionStore.setState({ sessionId: "b" });
  });
  await waitFor(() => expect(socket.sent).toContainEqual({ type: "attach_session", session_id: "a", client_kind: "web" }));
  act(() => socket.server({ type: "session_ready", session_id: "a" }));
  await waitFor(() => expect(hook.result.current.ready).toBe(true));
  expect(fixtures.router.navigate).not.toHaveBeenCalled();
  fixtures.router.state.location.pathname = "/session/wanted";
});

it("disables commands for the current route while another attachment is pending", async () => {
  const socket = new TestSocket();
  const client = new MewClient("ws://test", { socketFactory: () => socket as unknown as MewWebSocket });
  fixtures.client = client;
  const connected = client.connect();
  socket.dispatchEvent(new Event("open"));
  await connected;
  socket.server({ type: "session_ready", session_id: "current" });
  useSessionStore.setState({ connectionState: "connected", sessionId: "current" });
  const hook = renderHook(() => useSessionAttach("current"));
  expect(hook.result.current.ready).toBe(true);

  let switchAttempt!: Promise<unknown>;
  act(() => { switchAttempt = client.attachSession("other").catch((error: unknown) => error); });
  expect(hook.result.current.ready).toBe(false);
  await waitFor(() => expect(socket.sent).toContainEqual({ type: "attach_session", session_id: "other", client_kind: "web" }));
  await act(async () => {
    socket.server({ type: "session_operation_failed", operation: "attach", session_id: "other", message: "This conversation was removed." });
    await switchAttempt;
  });
  expect(hook.result.current.ready).toBe(true);
  expect(hook.result.current.error).toBeNull();
});
