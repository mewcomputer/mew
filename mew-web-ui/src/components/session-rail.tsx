import { useEffect, useLayoutEffect, useState, useMemo, useRef } from "react";
import { useRouter } from "@tanstack/react-router";
import type { MewClient, SessionInfo, GroupInfo, ProjectInfo, AlertKind } from "@mew/web-client";
import type { DirEntry } from "@mew/web-client";
import { useSessionStore } from "../stores/session";
import { cn } from "../lib/utils";
import { compareSessionsByAttention, getSessionAttention, type SessionAttention } from "../lib/attention";
import {
  Sidebar,
  SidebarContent,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarFooter,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  useSidebar,
} from "@/components/ui/sidebar";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuTrigger,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuLabel,
} from "@/components/ui/dropdown-menu";
import {
  PanelLeft,
  ChevronDown,
  Plus,
  RotateCcw,
  Settings,
  Folder,
  FolderPlus,
  Archive,
  Pin,
  MoreHorizontal,
  Trash2,
  Check,
  ArrowUpDown,
  RefreshCw,
  ChevronRight,
  Search,
  List,
  ListFilter,
  Layers,
  ShieldAlert,
  MessageCircleQuestion,
  CircleAlert,
  ChevronUp,
  ArrowUp,
  Laptop,
  Server,
} from "lucide-react";
import { getClient } from "../lib/client-ref";
import { createAndOpenSession } from "../lib/session-actions";
import { useNodesStore } from "../lib/nodes";
import { isDesktopHost } from "../lib/host";

function MachineSwitcher() {
  const nodes = useNodesStore((s) => s.nodes);
  const activeNodeId = useNodesStore((s) => s.activeNodeId);
  const switchNode = useNodesStore((s) => s.switchNode);
  const hydrate = useNodesStore((s) => s.hydrate);
  const router = useRouter();

  useEffect(() => {
    hydrate();
  }, [hydrate]);

  if (nodes.length <= 1) return null;
  const active = nodes.find((n) => n.id === activeNodeId) ?? nodes[0];
  const isLocal = active?.kind === "local";

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          variant="ghost"
          size="sm"
          className="h-7 w-full justify-between gap-2 rounded-md px-2 text-xs font-medium text-muted-foreground hover:bg-sidebar-accent hover:text-sidebar-foreground"
          aria-label="Switch machine"
        >
          <span className="flex min-w-0 items-center gap-1.5">
            {isLocal ? <Laptop className="h-3.5 w-3.5 shrink-0" /> : <Server className="h-3.5 w-3.5 shrink-0" />}
            <span className="truncate">{active?.name ?? "This computer"}</span>
          </span>
          <ChevronDown className="h-3 w-3 shrink-0 opacity-70" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-56">
        <DropdownMenuLabel className="text-[11px] font-medium text-muted-foreground">
          Machines
        </DropdownMenuLabel>
        {nodes.map((node) => {
          const selected = node.id === activeNodeId;
          return (
            <DropdownMenuItem
              key={node.id}
              onClick={() => void switchNode(node.id)}
              className="flex items-center justify-between gap-2 text-xs"
            >
              <span className="flex min-w-0 items-center gap-2">
                {node.kind === "local" ? (
                  <Laptop className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                ) : (
                  <Server className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                )}
                <span className="truncate">{node.name}</span>
              </span>
              {selected && <Check className="h-3.5 w-3.5 shrink-0 text-primary" />}
            </DropdownMenuItem>
          );
        })}
        <DropdownMenuSeparator />
        <DropdownMenuItem
          onClick={() => router.navigate({ to: "/settings" })}
          className="text-xs text-muted-foreground"
        >
          <Settings className="mr-2 h-3.5 w-3.5" />
          Manage machines…
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

interface SessionRailProps {
  client: MewClient | null;
}

export type ViewMode = "timeline" | "workspace" | "grouped";

const TIMELINE_LIMIT = 40;

export function SessionRail({ client }: SessionRailProps) {
  const sessions = useSessionStore((s) => s.availableSessions);
  const loading = useSessionStore((s) => s.sessionsLoading);
  const currentSessionId = useSessionStore((s) => s.sessionId);
  const sessionTitles = useSessionStore((s) => s.sessionTitles);
  const sessionSummaries = useSessionStore((s) => s.sessionSummaries);
  const alerts = useSessionStore((s) => s.alerts);
  const connectionState = useSessionStore((s) => s.connectionState);
  const groups = useSessionStore((s) => s.groups);
  const projects = useSessionStore((s) => s.projects);
  const { setOpenMobile, setOpen } = useSidebar();
  const searchInput = useRef<HTMLInputElement>(null);
  const searchTrigger = useRef<HTMLButtonElement>(null);
  const searchRequested = useRef(false);
  const router = useRouter();
  const [view, setView] = useState<ViewMode>("timeline");
  const [showArchived, setShowArchived] = useState(false);
  const [showProjectPicker, setShowProjectPicker] = useState(false);
  const [collapsedFolders, setCollapsedFolders] = useState<Set<string>>(new Set());
  const [conversationsCollapsed, setConversationsCollapsed] = useState(false);
  const [query, setQuery] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);

  useEffect(() => {
    if (!searchRequested.current) return;
    searchRequested.current = false;
    searchInput.current?.focus();
  }, [searchOpen]);

  const closeSearch = () => {
    searchRequested.current = false;
    setSearchOpen(false);
    setQuery("");
  };

  const alertKindsBySession = useMemo(() => {
    const map = new Map<string, AlertKind[]>();
    for (const alert of alerts) {
      const kinds = map.get(alert.sessionId) ?? [];
      kinds.push(alert.kind);
      map.set(alert.sessionId, kinds);
    }
    return map;
  }, [alerts]);

  useEffect(() => {
    if (client && connectionState === "connected") {
      useSessionStore.getState().setSessionsLoading(true);
      client
        .listSessions()
        .then((list) => {
          useSessionStore.getState().setAvailableSessions(list);
          useSessionStore.getState().setSessionsLoading(false);
        })
        .catch((error: unknown) => {
          useSessionStore.getState().setSessionsLoading(false);
          useSessionStore
            .getState()
            .onError(error instanceof Error ? error.message : "Could not load sessions.");
        });
    }
  }, [client, connectionState, currentSessionId]);

  const handleNewSession = async (cwd: string | null = null, options?: { scratch?: boolean }) => {
    if (!client) return;
    const newId = await createAndOpenSession(client, router, {
      cwd,
      scratch: options?.scratch,
      errorMessage: cwd
        ? "Could not create a session for that workspace."
        : "Could not create a session.",
    });
    if (!newId) return;
    if (cwd !== null || options?.scratch) setShowProjectPicker(false);
    setOpenMobile(false);
  };

  const handleAttach = (sessionId: string) => {
    localStorage.setItem("mew.sessionId", sessionId);
    router.navigate({ to: "/session/$sessionId", params: { sessionId } });
    setOpenMobile(false);
  };

  const handleArchive = (sessionId: string, archived: boolean) => {
    if (!client) return;
    client.archiveSession(sessionId, archived);
    const updated = useSessionStore.getState().availableSessions.map((s) =>
      s.session_id === sessionId ? { ...s, archived } : s,
    );
    useSessionStore.getState().setAvailableSessions(updated);
  };

  const handlePin = (sessionId: string, pinned: boolean) => {
    if (!client) return;
    client.pinSession(sessionId, pinned);
    const updated = useSessionStore.getState().availableSessions.map((s) =>
      s.session_id === sessionId ? { ...s, pinned } : s,
    );
    useSessionStore.getState().setAvailableSessions(updated);
  };

  const visibleSessions = useMemo(
    () => sessions.filter((s) => showArchived || !s.archived),
    [sessions, showArchived],
  );

  const searchedSessions = useMemo(() => {
    const normalized = query.trim().toLowerCase();
    if (!normalized) return visibleSessions;
    return visibleSessions.filter((session) =>
      [
        sessionTitles.get(session.session_id),
        sessionSummaries.get(session.session_id),
        session.summary,
        session.first_message,
        session.last_message,
        session.cwd,
        session.model,
      ]
        .filter(Boolean)
        .some((value) => value!.toLowerCase().includes(normalized)),
    );
  }, [query, sessionSummaries, sessionTitles, visibleSessions]);

  const sorted = useMemo(
    () =>
      [...searchedSessions].sort((a, b) => {
        return compareSessionsByAttention(a, b, alertKindsBySession);
      }),
    [alertKindsBySession, searchedSessions],
  );

  const continueTarget = sorted.find(
    (s) => s.session_id !== currentSessionId && s.state === "idle" && s.model && !s.archived,
  );

  const timelineSessions = useMemo(
    () => limitTimelineSessions(sorted, query),
    [sorted, query],
  );
  const hiddenTimelineCount = sorted.length - timelineSessions.length;
  const grouped = useMemo<GroupedSection[]>(
    () => {
      if (view !== "timeline") return groupSessions(view, timelineSessions, groups);
      const isPriority = (session: SessionInfo) => session.pinned || getSessionAttention(session, alertKindsBySession.get(session.session_id)).length > 0;
      const priority = timelineSessions.filter(isPriority);
      const recent = timelineSessions.filter((session) => !isPriority(session));
      const dates = new Map<string, SessionInfo[]>();
      const today = new Date(); today.setHours(0, 0, 0, 0);
      for (const session of recent) {
        const date = new Date(session.last_message_at ?? session.created_at);
        const age = (Date.UTC(today.getFullYear(), today.getMonth(), today.getDate()) - Date.UTC(date.getFullYear(), date.getMonth(), date.getDate())) / 86400000;
        const label = age <= 0 ? "Today" : age === 1 ? "Yesterday" : date.toLocaleDateString(undefined, age < 7 ? { weekday: "long" } : { month: "short", day: "numeric" });
        dates.set(label, [...(dates.get(label) ?? []), session]);
      }
      return [...(priority.length ? [{ label: "Priority", items: priority }] : []), ...Array.from(dates, ([label, items]) => ({ label, items }))];
    },
    [timelineSessions, view, groups, alertKindsBySession],
  );

  return (
    <Sidebar side="left" variant="inset" collapsible="offcanvas" className="pt-0">
      <TooltipProvider delayDuration={200}>
      <SidebarHeader className="gap-1.5 px-2 pb-1 pt-0">
        <div className="mew-navigation-header mew-drag-region flex h-9 items-center justify-end gap-0.5">
          <Button variant="ghost" size="icon" className="h-7 w-7 text-muted-foreground hover:text-sidebar-foreground" aria-label="Collapse sidebar" title="Collapse sidebar" onClick={() => setOpen(false)}>
            <PanelLeft className="h-3.5 w-3.5" />
          </Button>
          <Button ref={searchTrigger} variant="ghost" size="icon" className={cn("h-7 w-7 text-muted-foreground hover:text-sidebar-foreground", searchOpen && "bg-sidebar-accent text-sidebar-accent-foreground")} aria-label="Search chats" title="Search chats" aria-expanded={searchOpen} onClick={() => {
            if (searchOpen) closeSearch();
            else { searchRequested.current = true; setSearchOpen(true); }
          }}><Search className="h-3.5 w-3.5" /></Button>
        </div>
        <Button onClick={() => handleNewSession(null, { scratch: true })} disabled={!client || connectionState !== "connected"} variant="ghost" size="sm" className="h-8 w-full justify-start gap-2 rounded-lg border border-sidebar-border/80 bg-sidebar-accent/40 px-2.5 text-xs font-medium text-sidebar-foreground shadow-2xs hover:bg-sidebar-accent"><Plus className="h-3.5 w-3.5 text-muted-foreground" />New chat</Button>
        {isDesktopHost() && <MachineSwitcher />}
        {searchOpen && <Input ref={searchInput} value={query} onChange={(event) => setQuery(event.target.value)} onKeyDown={(event) => {
          if (event.key !== "Escape") return;
          event.preventDefault();
          closeSearch();
          searchTrigger.current?.focus();
        }} placeholder="Search chats" aria-label="Search sessions" className="h-7 text-xs" />}
        <div className="flex items-center justify-between px-1 pt-2">
          <button
            type="button"
            onClick={() => setConversationsCollapsed((value) => !value)}
            className="flex items-center gap-1 rounded px-1 py-0.5 text-[11px] font-medium text-muted-foreground transition-colors hover:text-sidebar-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sidebar-ring"
          >
            <span>{view === "workspace" ? "Projects" : view === "grouped" ? "Groups" : "Conversations"}</span>
            <ChevronDown className={cn("h-3 w-3 opacity-70 transition-transform", conversationsCollapsed && "-rotate-90")} />
          </button>
          <div className="flex items-center gap-0.5">
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="ghost" size="icon" className={cn("h-6 w-6 text-muted-foreground hover:text-sidebar-foreground", (view !== "timeline" || showArchived) && "text-sidebar-foreground")} aria-label="mew menu" title="Group & filter">
                  <ListFilter className="h-3.5 w-3.5" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="start" sideOffset={6} className="w-44">
                <DropdownMenuLabel>Group by</DropdownMenuLabel>
                {[{ value: "timeline" as const, label: "Notifications", icon: List }, { value: "workspace" as const, label: "Workspace", icon: Folder }, { value: "grouped" as const, label: "Grouped", icon: Layers }].map(({ value, label, icon: Icon }) => <DropdownMenuItem key={value} onSelect={() => setView(value)}><Icon />{label}{view === value && <Check className="ml-auto" />}</DropdownMenuItem>)}
                <DropdownMenuSeparator />
                <DropdownMenuItem onSelect={() => { client?.listProjects(); setShowProjectPicker(true); }}><FolderPlus />New chat from a project</DropdownMenuItem>
                {continueTarget && <DropdownMenuItem onSelect={() => handleAttach(continueTarget.session_id)}><RotateCcw />Continue latest</DropdownMenuItem>}
                <DropdownMenuItem onSelect={() => setShowArchived((value) => !value)}><Archive />{showArchived ? "Hide archived chats" : "Archived chats"}</DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
            <Button variant="ghost" size="icon" className="h-6 w-6 text-muted-foreground hover:text-sidebar-foreground" aria-label="New chat from project" title="New chat from a project" onClick={() => { client?.listProjects(); setShowProjectPicker(true); }}>
              <FolderPlus className="h-3.5 w-3.5" />
            </Button>
          </div>
        </div>
      </SidebarHeader>
      <SidebarContent className={cn(conversationsCollapsed && "hidden")}>
        {sorted.length === 0 && <div role="status" className="px-4 py-5 text-xs leading-relaxed text-muted-foreground">
          {loading ? "Loading sessions…" : query.trim() ? "No sessions match “" + query.trim() + "”" : "No sessions yet"}
        </div>}
        {view === "grouped" && (
          <SidebarGroup>
            <div className="px-2 pb-1">
              <NewGroupButton client={client} />
            </div>
          </SidebarGroup>
        )}
        {grouped.map((section) => {
          const folderKey = section.cwd ?? section.label;
          const isCollapsed = collapsedFolders.has(folderKey);
          const toggleCollapse = () =>
            setCollapsedFolders((prev) => {
              const next = new Set(prev);
              if (next.has(folderKey)) next.delete(folderKey);
              else next.add(folderKey);
              return next;
            });
          return (
          <SidebarGroup key={section.groupId ?? section.label} className="px-2 py-1">
            {(
              <SidebarGroupLabel className="flex h-7 items-center gap-1.5 px-2 text-[11px] font-medium text-muted-foreground/85">
                {view === "timeline" && section.label}
                {view === "workspace" && (
                  <button
                    type="button"
                    onClick={toggleCollapse}
                    className="flex min-w-0 flex-1 items-center gap-1.5 rounded py-1 text-left text-muted-foreground hover:text-sidebar-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sidebar-ring"
                    title={section.cwd ?? undefined}
                    aria-label={`${isCollapsed ? "Expand" : "Collapse"} workspace ${section.label}`}
                    aria-expanded={!isCollapsed}
                  >
                    <Folder className="h-3.5 w-3.5 shrink-0 opacity-80" />
                    <span className="truncate font-normal">{section.label}</span>
                    <span className="shrink-0 text-[10px] text-muted-foreground/60">({section.items.length})</span>
                    <ChevronRight
                      className={cn(
                        "ml-auto h-3 w-3 shrink-0 opacity-60 transition-transform",
                        !isCollapsed && "rotate-90",
                      )}
                    />
                  </button>
                )}
                {view === "grouped" && section.groupId && (
                  <GroupColorSwatch groupId={section.groupId} groups={groups} />
                )}
                {view === "grouped" && (
                  <>
                    {section.label}
                    <span className="text-muted-foreground">({section.items.length})</span>
                  </>
                )}
                {view === "grouped" && section.groupId && (
                  <GroupActions groupId={section.groupId} groups={groups} client={client} />
                )}
              </SidebarGroupLabel>
            )}
            {(!isCollapsed || view !== "workspace") && (
            <SidebarGroupContent>
              <SidebarMenu className={cn("gap-0.5", view === "workspace" && "pl-3")}>
                {section.items.map((s) => (
                  <SidebarMenuItem key={s.session_id}>
                    <SessionRow
                      session={s}
                      isActive={s.session_id === currentSessionId}
                      showWorkspace={view !== "workspace"}
                      notificationLayout={view === "timeline"}
                      title={displaySessionTitle(sessionTitles.get(s.session_id), s)}
                      summary={sessionSummaries.get(s.session_id)?.trim() || s.summary?.trim() || s.last_message?.trim()}
                      onClick={() => handleAttach(s.session_id)}
                      onArchive={(archived) => handleArchive(s.session_id, archived)}
                      onPin={(pinned) => handlePin(s.session_id, pinned)}
                      onRegenerateTitle={() => client?.regenerateTitle(s.session_id)}
                      groups={groups}
                      client={client}
                      attention={getSessionAttention(s, alertKindsBySession.get(s.session_id))}
                    />
                  </SidebarMenuItem>
                ))}
              </SidebarMenu>
            </SidebarGroupContent>
            )}
          </SidebarGroup>
          );
        })}
        {view === "timeline" && hiddenTimelineCount > 0 && !query.trim() && (
          <SidebarGroup className="pb-3">
            <div className="px-3 text-center text-[10px] leading-relaxed text-muted-foreground">
              Showing the {TIMELINE_LIMIT} most recent sessions.
              <br />
              Search above to find {hiddenTimelineCount} older {hiddenTimelineCount === 1 ? "session" : "sessions"}.
            </div>
          </SidebarGroup>
        )}
      </SidebarContent>
      <SidebarFooter className="px-2 py-2"><Button variant="ghost" size="sm" className="h-7 justify-start gap-2 px-2 text-xs font-normal text-muted-foreground" aria-label="Open settings" onClick={() => window.dispatchEvent(new Event("mew:open-settings"))}><Settings className="h-3.5 w-3.5" />Settings</Button></SidebarFooter>
      </TooltipProvider>
      <ProjectPickerModal
        open={showProjectPicker}
        onOpenChange={setShowProjectPicker}
        projects={projects}
        onSelect={(cwd) => handleNewSession(cwd)}
        onSelectScratch={() => handleNewSession(null, { scratch: true })}
      />
    </Sidebar>
  );
}

function formatRelativeAge(timestampMs: number): string {
  const diffSec = Math.max(0, Math.floor((Date.now() - timestampMs) / 1000));
  if (diffSec < 60) return "now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days}d`;
  const months = Math.floor(days / 30);
  return `${months}mo`;
}

const TITLE_MARQUEE_SPEED_PX_PER_SEC = 40;
const TITLE_MARQUEE_START_DELAY_MS = 150;
const TITLE_MARQUEE_PAUSE_MS = 700;
const TITLE_MARQUEE_RESET_MS = 200;

function SessionTitle({ title, isActive, notificationLayout, hovered }: {
  title: string;
  isActive: boolean;
  notificationLayout: boolean;
  hovered: boolean;
}) {
  const containerRef = useRef<HTMLSpanElement>(null);
  const textRef = useRef<HTMLSpanElement>(null);
  const [overflow, setOverflow] = useState(0);
  const [marquee, setMarquee] = useState<{ offset: number; durationMs: number; easing: "linear" | "ease-out" }>({
    offset: 0,
    durationMs: 0,
    easing: "ease-out",
  });

  useLayoutEffect(() => {
    const container = containerRef.current;
    const text = textRef.current;
    if (!container || !text) return;

    const measure = () => {
      const paddingRight = Number.parseFloat(getComputedStyle(container).paddingRight) || 0;
      const available = Math.max(0, container.clientWidth - paddingRight);
      const delta = Math.ceil(text.scrollWidth - available);
      setOverflow(delta > 1 ? delta : 0);
    };

    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(container);
    observer.observe(text);
    return () => observer.disconnect();
  }, [title, notificationLayout]);

  useEffect(() => {
    if (!hovered || overflow <= 0) {
      setMarquee((prev) => (prev.offset === 0 ? prev : { offset: 0, durationMs: TITLE_MARQUEE_RESET_MS, easing: "ease-out" }));
      return;
    }
    if (typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) {
      return;
    }

    const scrollMs = Math.round((overflow / TITLE_MARQUEE_SPEED_PX_PER_SEC) * 1000);
    let timer: ReturnType<typeof setTimeout> | undefined;
    let toEnd = true;

    const step = () => {
      const nextOffset = toEnd ? -overflow : 0;
      toEnd = !toEnd;
      setMarquee({ offset: nextOffset, durationMs: scrollMs, easing: "linear" });
      timer = setTimeout(step, scrollMs + TITLE_MARQUEE_PAUSE_MS);
    };

    timer = setTimeout(step, TITLE_MARQUEE_START_DELAY_MS);
    return () => {
      if (timer !== undefined) clearTimeout(timer);
    };
  }, [hovered, overflow]);

  return (
    <span
      ref={containerRef}
      className={cn(
        "min-w-0 overflow-hidden whitespace-nowrap text-xs leading-4",
        notificationLayout ? "mew-notification-title" : "flex-1",
        !notificationLayout && overflow > 0 && "mew-title-overflow",
        isActive ? "font-medium text-sidebar-foreground" : "font-normal",
      )}
    >
      <span
        ref={textRef}
        className="inline-block"
        style={
          overflow > 0
            ? {
                transform: `translateX(${marquee.offset}px)`,
                transition: marquee.durationMs > 0 ? `transform ${marquee.durationMs}ms ${marquee.easing}` : "none",
                willChange: "transform",
              }
            : undefined
        }
      >
        {title}
      </span>
    </span>
  );
}

function SessionRow({ session: s, isActive, showWorkspace, notificationLayout, title, summary, onClick, onArchive, onPin, onRegenerateTitle, groups, client, attention }: {
  session: SessionInfo; isActive: boolean; showWorkspace: boolean; notificationLayout: boolean; title: string; summary?: string;
  onClick: () => void; onArchive: (a: boolean) => void; onPin: (p: boolean) => void;
  onRegenerateTitle: () => void; groups: GroupInfo[]; client: MewClient | null; attention: SessionAttention[];
}) {
  const [hovered, setHovered] = useState(false);
  const age = formatRelativeAge(s.last_message_at ?? s.created_at);
  const hasStatus = s.state === "running" || attention.length > 0 || s.last_turn_failed;
  const twoLine = (showWorkspace && Boolean(s.cwd)) || attention.length > 0 || Boolean(summary && summary !== title);
  return <div className="group/chat-row relative" onMouseEnter={() => setHovered(true)} onMouseLeave={() => setHovered(false)}>
    <SidebarMenuButton
      isActive={isActive}
      aria-current={isActive ? "page" : undefined}
      onClick={onClick}
      title={`${title}\nLast active ${new Date(s.last_message_at ?? s.created_at).toLocaleString()}`}
      className={cn(
        "h-auto flex-col items-start gap-0.5 rounded-lg px-2.5 transition-colors",
        twoLine ? "min-h-9 py-1.5" : "min-h-7 py-1",
        isActive
          ? "bg-sidebar-accent/80 text-sidebar-foreground ring-1 ring-sidebar-border"
          : "text-sidebar-foreground/75 hover:bg-sidebar-accent/50 hover:text-sidebar-foreground",
      )}
    >
      <div className="flex w-full items-center gap-2">
        <SessionTitle title={title} isActive={isActive} notificationLayout={notificationLayout} hovered={hovered} />
        {notificationLayout && s.cwd && <span className="max-w-[65%] shrink-0 whitespace-normal break-words text-xs leading-4 text-muted-foreground/75 transition-opacity group-hover/chat-row:opacity-0 group-focus-within/chat-row:opacity-0 [overflow-wrap:anywhere]">{deriveWorkspaceName(s.cwd)}</span>}
        <span className={cn("flex shrink-0 items-center gap-1.5 text-[11px] tabular-nums text-muted-foreground/80 transition-opacity group-hover/chat-row:opacity-0 group-focus-within/chat-row:opacity-0", notificationLayout && "ml-auto")}>
          {hasStatus && <StatusDot state={s.state} failed={s.last_turn_failed} attention={attention[0]} />}
          {!notificationLayout && <span aria-hidden="true">{age}</span>}
        </span>
      </div>
      {summary && summary !== title && <div className={cn("w-full text-left text-[11px] leading-[14px] text-muted-foreground/80", notificationLayout ? "mew-notification-summary" : "line-clamp-1")}>{summary}</div>}
      {attention.length > 0 && <span className="flex items-center gap-1 text-[10px] text-text-warning"><AttentionIcon kind={attention[0]!.kind} />{attention[0]!.label}</span>}
      {showWorkspace && !notificationLayout && s.cwd && (
        <span className="flex max-w-full items-center gap-1.5 truncate text-[11px] leading-[14px] text-muted-foreground/75">
          <Folder className="h-3 w-3 shrink-0 opacity-75" />
          <span className="truncate">{deriveWorkspaceName(s.cwd)}</span>
        </span>
      )}
    </SidebarMenuButton>
    <DropdownMenu>
      <DropdownMenuTrigger asChild><button type="button" aria-label={`Chat actions: ${title}`} className="absolute right-1.5 top-1.5 rounded p-1 text-muted-foreground opacity-0 transition-opacity hover:bg-sidebar-accent hover:text-sidebar-accent-foreground focus-visible:opacity-100 group-hover/chat-row:opacity-100 group-focus-within/chat-row:opacity-100 data-[state=open]:opacity-100"><MoreHorizontal className="h-3.5 w-3.5" /></button></DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-48">
        <DropdownMenuItem onSelect={() => onPin(!s.pinned)}><Pin className="h-3.5 w-3.5" />{s.pinned ? "Unpin chat" : "Pin chat"}</DropdownMenuItem>
        <DropdownMenuItem onSelect={() => onArchive(!s.archived)}><Archive className="h-3.5 w-3.5" />{s.archived ? "Restore chat" : "Archive chat"}</DropdownMenuItem>
        <DropdownMenuItem onSelect={onRegenerateTitle}><RefreshCw className="h-3.5 w-3.5" />Regenerate title</DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuLabel>Move to group</DropdownMenuLabel>
        <DropdownMenuItem onSelect={() => client?.assignSessionGroup(s.session_id, null)}>Ungrouped</DropdownMenuItem>
        {groups.map((group) => <DropdownMenuItem key={group.id} onSelect={() => client?.assignSessionGroup(s.session_id, group.id)}>{group.name}{s.group_id === group.id && <Check className="ml-auto h-3 w-3" />}</DropdownMenuItem>)}
        {(s.model || s.usage || s.change_stats) && <DropdownMenuSeparator />}
        {s.model && <DropdownMenuLabel className="truncate text-[10px] font-normal text-muted-foreground">{s.model}</DropdownMenuLabel>}
        {s.usage && <DropdownMenuLabel className="text-[10px] font-normal text-muted-foreground">Cost ${s.usage.cost.toFixed(4)}</DropdownMenuLabel>}
        {s.change_stats && <DropdownMenuLabel className="text-[10px] font-normal text-muted-foreground">+{s.change_stats.added} −{s.change_stats.removed}</DropdownMenuLabel>}
      </DropdownMenuContent>
    </DropdownMenu>
  </div>;
}

/** "New group" affordance: prompts for a name, then calls createGroup. */
function NewGroupButton({ client }: { client: MewClient | null }) {
  const handleCreate = () => {
    if (!client) return;
    const name = window.prompt("New group name");
    if (!name?.trim()) return;
    client.createGroup(name.trim());
    // The groups-changed broadcast will refresh the store.
  };
  return (
    <Button onClick={handleCreate} disabled={!client} variant="outline" size="sm" className="w-full">
      <FolderPlus className="h-3.5 w-3.5" />
      New group
    </Button>
  );
}

/** A small color swatch that reflects the group color, used in the label. */
function GroupColorSwatch({ groupId, groups }: { groupId: string; groups: GroupInfo[] }) {
  const group = groups.find((g) => g.id === groupId);
  const color = group?.color ?? "gray";
  return (
    <span
      className={cn("h-2.5 w-2.5 shrink-0 rounded-full", swatchClass(color))}
      title={group?.color ?? "default"}
    />
  );
}

/** Inline rename, color picker, reorder, and delete actions for a group. */
function GroupActions({
  groupId,
  groups,
  client,
}: {
  groupId: string;
  groups: GroupInfo[];
  client: MewClient | null;
}) {
  const group = groups.find((g) => g.id === groupId);
  if (!group || !client) return null;

  const handleRename = () => {
    const name = window.prompt("Rename group", group.name);
    if (name && name.trim() && name.trim() !== group.name) {
      client.updateGroup(groupId, { name: name.trim() });
    }
  };

  const handleColor = (color: string) => {
    client.updateGroup(groupId, { color });
  };

  const handleClearColor = () => {
    client.updateGroup(groupId, { color: null });
  };

  const handleDelete = () => {
    if (!window.confirm(`Delete group "${group.name}"? Sessions will be ungrouped.`)) return;
    client.deleteGroup(groupId);
  };

  const handleReorder = (delta: number) => {
    client.updateGroup(groupId, { order: group.order + delta });
  };

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          className="ml-1 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
          onClick={(e) => e.stopPropagation()}
          title="Group actions"
          aria-label="Group actions"
        >
          <MoreHorizontal className="h-3 w-3" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-44" onClick={(e) => e.stopPropagation()}>
        <DropdownMenuLabel className="text-[10px]">Group</DropdownMenuLabel>
        <DropdownMenuItem onClick={handleRename}>
          Rename…
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuLabel className="text-[10px]">Color</DropdownMenuLabel>
        <div className="grid grid-cols-6 gap-1 p-1">
          {GROUP_COLORS.map((c) => (
            <button
              key={c}
              className={cn(
                "flex h-4 w-4 items-center justify-center rounded-full",
                swatchClass(c),
              )}
              onClick={() => handleColor(c)}
              title={c}
            >
              {group.color === c && <Check className="h-2.5 w-2.5 text-white" />}
            </button>
          ))}
        </div>
        <DropdownMenuItem onClick={handleClearColor}>
          Clear color
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuLabel className="text-[10px]">Reorder</DropdownMenuLabel>
        <div className="flex gap-1 p-1">
          <Button variant="outline" size="sm" className="h-6 flex-1" onClick={() => handleReorder(-1)}>
            <ArrowUpDown className="h-3 w-3" /> Up
          </Button>
          <Button variant="outline" size="sm" className="h-6 flex-1" onClick={() => handleReorder(1)}>
            <ArrowUpDown className="h-3 w-3 scale-y-[-1]" /> Down
          </Button>
        </div>
        <DropdownMenuSeparator />
        <DropdownMenuItem onClick={handleDelete} className="text-destructive focus:text-destructive">
          <Trash2 className="h-3 w-3" />
          Delete group
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** Per-session "Move to group" dropdown, added to the hover actions. */
function StatusDot({ state, failed, attention }: { state: string; failed?: boolean; attention?: SessionAttention }) {
  if (attention) {
    return <span className="relative h-2 w-2 shrink-0" title={attention.label} aria-label={attention.label}>
      <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-text-warning opacity-75" />
      <span className="relative inline-flex h-2 w-2 rounded-full bg-text-warning" />
    </span>;
  }
  if (failed) return <span className="h-2 w-2 shrink-0 rounded-full bg-text-error" title="Failed" />;
  if (state === "running") return (
    <span className="relative h-2 w-2 shrink-0" title="Running">
      <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-blue-fg opacity-75" />
      <span className="relative inline-flex h-2 w-2 rounded-full bg-blue-fg" />
    </span>
  );
  if (state === "active") return <span className="h-2 w-2 shrink-0 rounded-full bg-text-success" title="Active" />;
  return <span className="h-2 w-2 shrink-0 rounded-full bg-muted-foreground/40" title="Idle" />;
}

function AttentionIcon({ kind }: { kind: SessionAttention["kind"] }) {
  const Icon = kind === "permission" ? ShieldAlert : kind === "question" ? MessageCircleQuestion : CircleAlert;
  return <Icon className="h-3 w-3 shrink-0" aria-hidden="true" />;
}

export function displaySessionTitle(customTitle?: string, s?: SessionInfo): string {
  const explicit = customTitle?.trim() || s?.title?.trim() || s?.first_message?.trim();
  if (explicit) return explicit;
  if (s?.model) return s.model.split("/").pop() ?? s.model;
  if (s?.scratch) return "New scratch session";
  if (s?.cwd) return `New session · ${deriveWorkspaceName(s.cwd)}`;
  return "New session";
}

export function limitTimelineSessions(sorted: SessionInfo[], query: string, limit = TIMELINE_LIMIT): SessionInfo[] {
  return query.trim() ? sorted : sorted.slice(0, limit);
}

export function deriveTitle(s: SessionInfo): string {
  if (s.title) return s.title;
  if (s.first_message) return s.first_message;
  if (s.model) return s.model.split("/").pop() ?? s.model;
  return "Untitled";
}

function deriveWorkspaceName(cwd?: string): string {
  if (!cwd) return "~";
  const parts = cwd.replace(/\/+$/, "").split("/");
  return parts[parts.length - 1] ?? cwd;
}

/** A section of sessions grouped by workspace, group, or flat list. */
export interface GroupedSection {
  label: string;
  items: SessionInfo[];
  groupId?: string;
  cwd?: string;
}

/**
 * Group sessions by workspace (full cwd path). Folders are sorted by the
 * most recent `last_message_at` across all sessions in that folder.
 * Sessions within each folder retain the input order (already sorted by
 * state priority then recency).
 */
export function groupByWorkspace(sorted: SessionInfo[]): GroupedSection[] {
  const map = new Map<string, SessionInfo[]>();
  for (const s of sorted) {
    const key = s.scratch ? "__scratch__" : (s.cwd ?? "~");
    const list = map.get(key) ?? [];
    list.push(s);
    map.set(key, list);
  }
  const entries = Array.from(map.entries());
  // Sort folders by the most recent last_message_at (or created_at) in each folder.
  entries.sort((a, b) => {
    const recentA = Math.max(...a[1].map((s) => s.last_message_at ?? s.created_at));
    const recentB = Math.max(...b[1].map((s) => s.last_message_at ?? s.created_at));
    return recentB - recentA;
  });
  return entries.map(([key, items]) => ({
    label: key === "__scratch__" ? "Scratch" : deriveWorkspaceName(key === "~" ? undefined : key),
    cwd: key === "__scratch__" ? undefined : key,
    items,
  }));
}

/**
 * Group sessions by view mode. Dispatches to the appropriate grouping
 * function based on the current view.
 */
export function groupSessions(
  view: ViewMode,
  sorted: SessionInfo[],
  groups: GroupInfo[],
): GroupedSection[] {
  if (view === "workspace") {
    return groupByWorkspace(sorted);
  }
  if (view === "grouped") {
    // Preserve group order from the store; ungrouped sessions land last.
    const map = new Map<string, { items: SessionInfo[]; groupId: string }>();
    const ungrouped: SessionInfo[] = [];
    for (const s of sorted) {
      if (s.group_id) {
        const group = groups.find((g) => g.id === s.group_id);
        const key = group?.id ?? s.group_id;
        const entry = map.get(key);
        if (entry) {
          entry.items.push(s);
        } else {
          map.set(key, { items: [s], groupId: key });
        }
      } else {
        ungrouped.push(s);
      }
    }
    const result: GroupedSection[] = Array.from(map.entries()).map(
      ([, { items, groupId }]) => {
        const g = groups.find((x) => x.id === groupId);
        return { label: g?.name ?? "Unknown", items, groupId };
      },
    );
    if (ungrouped.length > 0) result.push({ label: "Ungrouped", items: ungrouped });
    return result;
  }
  return [{ label: "All Sessions", items: sorted }];
}




/** The palette offered in the group color picker. */
const GROUP_COLORS = [
  "red",
  "orange",
  "amber",
  "green",
  "teal",
  "blue",
  "indigo",
  "purple",
  "pink",
  "gray",
] as const;

/** Map a color name to a tailwind background class for a swatch. */
function swatchClass(color: string): string {
  const map: Record<string, string> = {
    red: "bg-text-error",
    orange: "bg-orange-500",
    amber: "bg-text-warning",
    green: "bg-text-success",
    teal: "bg-teal-500",
    blue: "bg-blue-fg",
    indigo: "bg-indigo-500",
    purple: "bg-purple-500",
    pink: "bg-pink-500",
    gray: "bg-muted-foreground",
  };
  return map[color] ?? "bg-muted-foreground";
}

export function ProjectPickerModal({
  open,
  onOpenChange,
  projects,
  onSelect,
  onSelectScratch,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  projects: ProjectInfo[];
  onSelect: (cwd: string) => void;
  onSelectScratch?: () => void;
}) {
  const [manualPath, setManualPath] = useState("");
  const [browseOpen, setBrowseOpen] = useState(false);
  const [browsePath, setBrowsePath] = useState<string | null>(null);
  const [browseHome, setBrowseHome] = useState<string | null>(null);
  const [browseEntries, setBrowseEntries] = useState<DirEntry[]>([]);
  const [selectedFolder, setSelectedFolder] = useState<string | null>(null);

  useEffect(() => {
    if (!browseOpen) return;
    const activeClient = getClient();
    if (!activeClient) return;
    const onListing = (data: { path: string; entries: DirEntry[] }) => {
      setBrowsePath(data.path);
      setBrowseHome((home) => home ?? data.path);
      setBrowseEntries(data.entries);
      setSelectedFolder(data.path);
    };
    activeClient.on("filesystem-dir-listing", onListing);
    activeClient.listFilesystemDir(browsePath ?? undefined);
    return () => activeClient.off("filesystem-dir-listing", onListing);
  }, [browseOpen]);

  const sortedProjects = useMemo(
    () =>
      [...projects].sort(
        (a, b) => (b.last_used_at ?? 0) - (a.last_used_at ?? 0),
      ),
    [projects],
  );

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-md">
        <DialogHeader>
          <DialogTitle>New session from project</DialogTitle>
        </DialogHeader>
        <div className="space-y-3">
          {onSelectScratch && (
            <Button
              type="button"
              variant="outline"
              className="w-full justify-start gap-2"
              onClick={onSelectScratch}
            >
              <Plus className="h-4 w-4" />
              <span>New scratch session (no folder)</span>
            </Button>
          )}
          <div className="rounded-md border border-border">
            <button
              type="button"
              className="flex w-full items-center justify-between px-3 py-2 text-left text-sm"
              onClick={() => setBrowseOpen((open) => !open)}
            >
              <span className="flex items-center gap-2"><Folder className="h-4 w-4" /> Browse folders</span>
              {browseOpen ? <ChevronUp className="h-4 w-4" /> : <ChevronRight className="h-4 w-4" />}
            </button>
            {browseOpen && (
              <div className="border-t border-border p-2">
                <div className="mb-2 flex items-center gap-1">
                  <button
                    type="button"
                    className="rounded p-1 text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
                    aria-label="Go to parent folder"
                    disabled={!browsePath || !browseHome || browsePath === browseHome}
                    onClick={() => {
                      if (!browsePath || !browseHome || browsePath === browseHome) return;
                      const parent = browsePath.slice(0, browsePath.lastIndexOf("/")) || "/";
                      if (parent === browseHome || parent.startsWith(`${browseHome}/`)) {
                        getClient()?.listFilesystemDir(parent);
                      }
                    }}
                  >
                    <ArrowUp className="h-3.5 w-3.5" />
                  </button>
                  <div className="truncate text-xs text-muted-foreground">{browsePath ?? "Loading…"}</div>
                </div>
                <div className="max-h-48 space-y-1 overflow-y-auto">
                  {browseEntries.map((entry) => {
                    const path = `${browsePath}/${entry.name}`;
                    return (
                      <button
                        key={path}
                        type="button"
                        className={cn("flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-sm hover:bg-muted/50", selectedFolder === path && "bg-muted")}
                        onClick={() => {
                          setSelectedFolder(path);
                          getClient()?.listFilesystemDir(path);
                        }}
                      >
                        <Folder className="h-3.5 w-3.5 text-muted-foreground" />
                        <span className="truncate">{entry.name}</span>
                      </button>
                    );
                  })}
                </div>
                <Button
                  className="mt-2 w-full"
                  size="sm"
                  disabled={!selectedFolder}
                  onClick={() => selectedFolder && onSelect(selectedFolder)}
                >
                  Use this folder
                </Button>
              </div>
            )}
          </div>
          {sortedProjects.length > 0 && (
            <div className="space-y-1">
              <p className="text-xs font-medium text-muted-foreground">Recent projects</p>
              <div className="max-h-64 space-y-1 overflow-y-auto">
                {sortedProjects.map((p) => (
                  <button
                    key={p.path}
                    onClick={() => onSelect(p.path)}
                    className="flex w-full items-center gap-2 rounded-md border border-border px-3 py-2 text-left text-sm hover:bg-muted/50 transition-colors"
                  >
                    <Folder className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                    <div className="min-w-0 flex-1">
                      <div className="truncate font-medium">{p.display_name}</div>
                      <div className="truncate text-xs text-muted-foreground">{p.path}</div>
                    </div>
                    <span className="shrink-0 text-xs text-muted-foreground">
                      {p.session_count} session{p.session_count === 1 ? "" : "s"}
                    </span>
                  </button>
                ))}
              </div>
            </div>
          )}
          {sortedProjects.length === 0 && (
            <p className="text-sm text-muted-foreground">
              No recent projects found. Enter a path below to start a session in a specific directory.
            </p>
          )}
          <div className="space-y-2 border-t border-border pt-3">
            <p className="text-xs font-medium text-muted-foreground">Or enter a path:</p>
            <div className="flex gap-2">
              <input
                type="text"
                value={manualPath}
                onChange={(e) => setManualPath(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && manualPath.trim()) {
                    onSelect(manualPath.trim());
                  }
                }}
                placeholder="/path/to/project"
                className="flex-1 rounded-md border border-border bg-background px-3 py-1.5 text-sm outline-none focus:ring-1 focus:ring-ring"
              />
              <Button
                size="sm"
                disabled={!manualPath.trim()}
                onClick={() => onSelect(manualPath.trim())}
              >
                Open
              </Button>
            </div>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
