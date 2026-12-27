// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ChangesBar } from "../components/changes-bar";
import { PermissionToast } from "../components/permission-toast";
import { describeSpecificWork } from "../components/turn-item";
import { useSessionStore, type MessagePart } from "../stores/session";

beforeEach(() => {
  useSessionStore.setState({
    sessionId: "s-1",
    sessionActivity: null,
    gitStatus: [],
    availableSessions: [],
    pendingPermissions: [],
  });
});

afterEach(() => cleanup());

describe("describeSpecificWork", () => {
  it("formats edited files, read counts, searches, and commands concisely", () => {
    const parts: MessagePart[] = [
      { type: "tool-call", callId: "1", toolName: "read", input: { path: "/repo/a.rs" }, state: "completed" },
      { type: "tool-call", callId: "2", toolName: "read", input: { path: "/repo/b.rs" }, state: "completed" },
      { type: "tool-call", callId: "3", toolName: "edit", input: { path: "/repo/crates/mew-daemon/src/terminal.rs" }, state: "completed" },
      { type: "tool-call", callId: "4", toolName: "bash", input: { command: "cargo nextest run" }, state: "completed" },
    ];
    expect(describeSpecificWork(parts, "/repo")).toBe(
      "Edited terminal.rs · read 2 files · ran cargo nextest run",
    );
  });

  it("returns null when tools have no recognizable targets", () => {
    const parts: MessagePart[] = [
      { type: "tool-call", callId: "1", toolName: "custom_tool", input: {}, state: "completed" },
    ];
    expect(describeSpecificWork(parts, null)).toBeNull();
  });
});

describe("ChangesBar", () => {
  it("renders change count and line stats when idle with git status", () => {
    useSessionStore.setState({
      gitStatus: [
        { path: "src/a.ts", status: "modified" },
        { path: "src/b.ts", status: "added" },
      ],
      availableSessions: [
        {
          session_id: "s-1",
          state: "active",
          model: "test",
          provider: "test",
          created_at: 0,
          client_count: 1,
          change_stats: { added: 18, removed: 4, files: ["src/a.ts", "src/b.ts"] },
        },
      ],
    });
    render(<ChangesBar />);
    expect(screen.getByText("2 files changed")).toBeTruthy();
    expect(screen.getByText("+18")).toBeTruthy();
    expect(screen.getByText("-4")).toBeTruthy();
    expect(screen.getByText("a.ts")).toBeTruthy();
    expect(screen.getByText("Review")).toBeTruthy();
  });

  it("stays hidden while a turn is running", () => {
    useSessionStore.setState({
      confirmedSessionId: "s-1",
      sessionActivity: "running",
      gitStatus: [{ path: "src/a.ts", status: "modified" }],
    });
    const { container } = render(<ChangesBar />);
    expect(container.firstChild).toBeNull();
  });
});

describe("PermissionToast keyboard shortcuts", () => {
  it("resolves permissions with Enter, A, and Escape outside inputs", () => {
    const onResolve = vi.fn();
    useSessionStore.setState({
      pendingPermissions: [
        { requestId: "perm-1", toolName: "bash", input: { command: "ls" } },
      ],
    });
    render(<PermissionToast onResolve={onResolve} />);

    fireEvent.keyDown(window, { key: "Enter" });
    expect(onResolve).toHaveBeenCalledWith("perm-1", "allow_once");

    fireEvent.keyDown(window, { key: "a" });
    expect(onResolve).toHaveBeenCalledWith("perm-1", "allow_session");

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onResolve).toHaveBeenCalledWith("perm-1", "deny");
  });

  it("ignores Enter on focused Deny button, terminal canvas typing, and repeated keys", () => {
    const onResolve = vi.fn();
    useSessionStore.setState({
      pendingPermissions: [
        { requestId: "perm-2", toolName: "bash", input: { command: "rm -rf" } },
      ],
    });
    render(
      <div>
        <div data-terminal-surface="">
          <canvas data-testid="fake-term-canvas" />
        </div>
        <PermissionToast onResolve={onResolve} />
      </div>,
    );

    const denyButton = screen.getByRole("button", { name: /Deny/i });
    fireEvent.keyDown(denyButton, { key: "Enter" });
    expect(onResolve).not.toHaveBeenCalled();

    const canvas = screen.getByTestId("fake-term-canvas");
    fireEvent.keyDown(canvas, { key: "a" });
    fireEvent.keyDown(canvas, { key: "Enter" });
    expect(onResolve).not.toHaveBeenCalled();

    fireEvent.keyDown(window, { key: "Enter", repeat: true });
    fireEvent.keyDown(window, { key: "a", repeat: true });
    expect(onResolve).not.toHaveBeenCalled();
  });
});
