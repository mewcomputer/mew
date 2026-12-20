import { describe, expect, it, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { MachinesSettings } from "@/components/machines-settings";
import { useNodesStore } from "@/lib/nodes";

const hostRequestMock = vi.fn();
const switchClientNodeMock = vi.fn(async (_nodeId: string, _url: string) => ({}));

vi.mock("@/lib/host", () => ({
  isDesktopHost: () => true,
  getHostBootstrap: () => ({
    daemonUrl: "ws://127.0.0.1:25566",
    websocketUrl: "ws://127.0.0.1:34568/relay",
    themeMode: "system",
    lightTheme: "codex-light",
    darkTheme: "codex-dark",
    themes: [],
    irohSupported: true,
    nodes: [
      {
        id: "local",
        name: "This computer",
        kind: "local",
        websocketUrl: "ws://127.0.0.1:34568/relay",
        addedAt: 0,
        lastConnectedAt: null,
        lastKnownVersion: null,
      },
    ],
  }),
  hostRequest: (...args: unknown[]) => hostRequestMock(...args),
}));

vi.mock("@/lib/client", () => ({
  LOCAL_NODE_ID: "local",
  switchClientNode: (nodeId: string, url: string) => switchClientNodeMock(nodeId, url),
}));

describe("MachinesSettings", () => {
  beforeEach(() => {
    hostRequestMock.mockReset();
    switchClientNodeMock.mockClear();
    useNodesStore.setState({
      nodes: [
        {
          id: "local",
          name: "This computer",
          kind: "local",
          websocketUrl: "ws://127.0.0.1:34568/relay",
          addedAt: 0,
          lastConnectedAt: null,
          lastKnownVersion: null,
        },
      ],
      activeNodeId: "local",
      irohSupported: true,
      busy: false,
      error: null,
    });
  });

  it("adds, connects, renames, and removes a remote machine", async () => {
    const remote = {
      id: "node-abc",
      name: "Studio Mac",
      kind: "remote" as const,
      websocketUrl: "ws://127.0.0.1:34568/relay/node/node-abc",
      addedAt: 100,
      lastConnectedAt: null,
      lastKnownVersion: null,
    };
    const local = useNodesStore.getState().nodes[0]!;

    hostRequestMock.mockResolvedValueOnce({ node: remote, nodes: [local, remote] });
    render(<MachinesSettings />);

    fireEvent.change(screen.getByLabelText("Pairing link or NodeId"), {
      target: { value: "computer.mew.mew://node-abc?token=t1" },
    });
    fireEvent.change(screen.getByLabelText("Machine nickname"), {
      target: { value: "Studio Mac" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add machine" }));

    await waitFor(() => expect(screen.getByText("Studio Mac")).toBeTruthy());
    expect(hostRequestMock).toHaveBeenCalledWith({
      type: "add_node",
      payload: "computer.mew.mew://node-abc?token=t1",
      name: "Studio Mac",
    });

    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() =>
      expect(switchClientNodeMock).toHaveBeenCalledWith("node-abc", remote.websocketUrl),
    );

    const renamed = { ...remote, name: "Home Server" };
    hostRequestMock.mockResolvedValueOnce({ nodes: [local, renamed] });
    fireEvent.click(screen.getByRole("button", { name: "Rename Studio Mac" }));
    const renameInput = screen.getByDisplayValue("Studio Mac");
    fireEvent.change(renameInput, { target: { value: "Home Server" } });
    fireEvent.click(screen.getByRole("button", { name: "Save nickname" }));
    await waitFor(() => expect(screen.getByText("Home Server")).toBeTruthy());

    hostRequestMock.mockResolvedValueOnce({ nodes: [local] });
    fireEvent.click(screen.getByRole("button", { name: "Remove Home Server" }));
    await waitFor(() => expect(screen.queryByText("Home Server")).toBeNull());
    expect(switchClientNodeMock).toHaveBeenCalledWith("local", local.websocketUrl);
  });
});
