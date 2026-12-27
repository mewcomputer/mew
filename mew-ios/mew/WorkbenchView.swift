import MewMobileCore
import SwiftUI

enum WorkbenchTabKind: String, CaseIterable, Identifiable, Equatable {
    case changes
    case terminal
    case files
    case activity

    var id: String { rawValue }

    var title: String {
        switch self {
        case .changes: return "Changes"
        case .terminal: return "Terminal"
        case .files: return "Files"
        case .activity: return "Activity"
        }
    }

    var systemImage: String {
        switch self {
        case .changes: return "doc.text.magnifyingglass"
        case .terminal: return "terminal"
        case .files: return "folder"
        case .activity: return "person.2"
        }
    }
}

struct WorkbenchTab: Identifiable, Equatable {
    let id: String
    let kind: WorkbenchTabKind
    var title: String
    var filePath: String?
    var directoryPath: String?
}

/// In-memory per-session tab state for the unified iOS Workbench panel.
struct WorkbenchSessionState: Equatable {
    var tabs: [WorkbenchTab]
    var activeTabId: String

    static func `default`() -> WorkbenchSessionState {
        WorkbenchSessionState(tabs: [], activeTabId: "")
    }

    var activeTab: WorkbenchTab? {
        tabs.first(where: { $0.id == activeTabId }) ?? tabs.first
    }

    mutating func select(id: String) {
        if tabs.contains(where: { $0.id == id }) {
            activeTabId = id
        }
    }

    mutating func openOrAdd(
        kind: WorkbenchTabKind,
        filePath: String? = nil,
        directoryPath: String? = nil,
        allowMultipleTerminals: Bool = false
    ) {
        if kind == .terminal && allowMultipleTerminals {
            let count = tabs.filter { $0.kind == .terminal }.count + 1
            let id = "terminal-\(UUID().uuidString.prefix(8))"
            let tab = WorkbenchTab(id: id, kind: .terminal, title: "sh \(count)")
            tabs.append(tab)
            activeTabId = tab.id
            return
        }

        if let index = tabs.firstIndex(where: { $0.kind == kind }) {
            if kind == .files {
                if let filePath {
                    tabs[index].filePath = filePath
                    tabs[index].title = (filePath as NSString).lastPathComponent
                } else if let directoryPath {
                    tabs[index].filePath = nil
                    tabs[index].directoryPath = directoryPath
                    tabs[index].title = directoryPath.isEmpty
                        ? "Files"
                        : (directoryPath as NSString).lastPathComponent
                }
            }
            activeTabId = tabs[index].id
            return
        }

        let id: String
        let title: String
        switch kind {
        case .files:
            id = "files"
            if let filePath {
                title = (filePath as NSString).lastPathComponent
            } else if let directoryPath, !directoryPath.isEmpty {
                title = (directoryPath as NSString).lastPathComponent
            } else {
                title = kind.title
            }
        case .terminal:
            id = "terminal-\(UUID().uuidString.prefix(8))"
            title = kind.title
        case .changes, .activity:
            id = kind.rawValue
            title = kind.title
        }
        tabs.append(WorkbenchTab(
            id: id,
            kind: kind,
            title: title,
            filePath: filePath,
            directoryPath: directoryPath
        ))
        activeTabId = id
    }

    mutating func updateActiveFiles(filePath: String?, directoryPath: String?) {
        guard let index = tabs.firstIndex(where: { $0.id == activeTabId && $0.kind == .files }) else {
            return
        }
        tabs[index].filePath = filePath
        if let directoryPath {
            tabs[index].directoryPath = directoryPath
        }
        if let filePath {
            tabs[index].title = (filePath as NSString).lastPathComponent
        } else if let dir = tabs[index].directoryPath, !dir.isEmpty {
            tabs[index].title = (dir as NSString).lastPathComponent
        } else {
            tabs[index].title = "Files"
        }
    }

    /// Removes the tab with `id`. Returns `true` if at least one tab remains.
    @discardableResult
    mutating func close(id: String) -> Bool {
        guard let index = tabs.firstIndex(where: { $0.id == id }) else {
            return !tabs.isEmpty
        }
        tabs.remove(at: index)
        if tabs.isEmpty {
            activeTabId = ""
            return false
        }
        if activeTabId == id {
            let nextIndex = min(index, tabs.count - 1)
            activeTabId = tabs[nextIndex].id
        }
        return true
    }
}

/// Unified side panel (docked on iPad, bottom sheet on iPhone) matching web/desktop's `RightRail`.
struct WorkbenchView: View {
    let daemonNodeId: String
    let sessionId: String
    let initialDirectory: String
    let isDocked: Bool
    let onClose: () -> Void
    let onExpandTerminalFullScreen: () -> Void
    let onInsertFileMention: (String) -> Void

    @EnvironmentObject private var store: AppStore
    @Environment(\.mewTheme) private var theme

    private var state: WorkbenchSessionState {
        store.workbenchState(for: sessionId)
    }

    private var activeTab: WorkbenchTab? {
        state.activeTab
    }

    var body: some View {
        VStack(spacing: 0) {
            tabBar
            Divider()
                .overlay(theme.border.opacity(0.6))
            tabContent
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.background.ignoresSafeArea())
    }

    private var tabBar: some View {
        HStack(spacing: 6) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 5) {
                    ForEach(state.tabs) { tab in
                        let isSelected = tab.id == activeTab?.id
                        HStack(spacing: 5) {
                            Button {
                                store.updateWorkbench(for: sessionId) { $0.select(id: tab.id) }
                            } label: {
                                HStack(spacing: 5) {
                                    Image(systemName: tab.kind.systemImage)
                                        .font(.system(size: 11, weight: .medium))
                                    Text(tab.title)
                                        .font(.mewSans(12).weight(isSelected ? .semibold : .regular))
                                        .lineLimit(1)
                                }
                                .foregroundStyle(isSelected ? theme.foreground : theme.mutedForeground)
                            }
                            .buttonStyle(.plain)

                            if isSelected || state.tabs.count > 1 {
                                Button {
                                    store.updateWorkbench(for: sessionId) {
                                        _ = $0.close(id: tab.id)
                                    }
                                } label: {
                                    Image(systemName: "xmark")
                                        .font(.system(size: 9, weight: .bold))
                                        .foregroundStyle(theme.mutedForeground)
                                        .frame(width: 16, height: 16)
                                }
                                .buttonStyle(.plain)
                                .accessibilityLabel("Close \(tab.title)")
                            }
                        }
                        .padding(.horizontal, 9)
                        .padding(.vertical, 5)
                        .background(
                            isSelected ? theme.background : theme.muted.opacity(0.45),
                            in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 7, style: .continuous)
                                .strokeBorder(isSelected ? theme.border : .clear, lineWidth: 0.5)
                        )
                    }
                }
                .padding(.vertical, 6)
            }

            Menu {
                ForEach(WorkbenchTabKind.allCases) { kind in
                    Button(kind.title, systemImage: kind.systemImage) {
                        store.updateWorkbench(for: sessionId) {
                            $0.openOrAdd(
                                kind: kind,
                                directoryPath: kind == .files ? initialDirectory : nil,
                                allowMultipleTerminals: false
                            )
                        }
                    }
                }
            } label: {
                Image(systemName: "plus")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(theme.foreground)
                    .frame(width: 28, height: 28)
                    .background(theme.muted.opacity(0.65), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            }
            .accessibilityLabel("Add workbench tab")

            Button(action: onClose) {
                Image(systemName: "xmark")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(theme.mutedForeground)
                    .frame(width: 28, height: 28)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Close workbench")
        }
        .padding(.horizontal, 10)
        .frame(minHeight: isDocked ? 44 : 46)
        .background(theme.card)
    }

    @ViewBuilder
    private var tabContent: some View {
        if let tab = activeTab {
            switch tab.kind {
            case .changes:
                ReviewView(daemon: daemonNodeId, sessionId: sessionId, embedded: true)
            case .terminal:
                TerminalSheetView(
                    daemonNodeId: daemonNodeId,
                    embedded: true,
                    onExpandFullScreen: onExpandTerminalFullScreen
                )
            case .activity:
                ActivityView(daemon: daemonNodeId, sessionId: sessionId, embedded: true)
            case .files:
                if let filePath = tab.filePath {
                    FilePreviewSheet(
                        sessionId: sessionId,
                        path: filePath,
                        onInsert: { onInsertFileMention(filePath) },
                        embedded: true,
                        onBackToBrowser: {
                            store.updateWorkbench(for: sessionId) {
                                $0.updateActiveFiles(filePath: nil, directoryPath: tab.directoryPath ?? initialDirectory)
                            }
                        }
                    )
                } else {
                    FileBrowserSheet(
                        sessionId: sessionId,
                        currentPath: tab.directoryPath ?? initialDirectory,
                        onNavigate: { nextDir in
                            store.updateWorkbench(for: sessionId) {
                                $0.updateActiveFiles(filePath: nil, directoryPath: nextDir)
                            }
                        },
                        onPick: onInsertFileMention,
                        onClose: onClose,
                        embedded: true,
                        onOpenFile: { path in
                            store.updateWorkbench(for: sessionId) {
                                $0.updateActiveFiles(filePath: path, directoryPath: nil)
                            }
                        }
                    )
                }
            }
        } else {
            VStack(spacing: 16) {
                VStack(spacing: 6) {
                    Text("Workbench")
                        .font(.mewSans(15).weight(.semibold))
                        .foregroundStyle(theme.foreground)
                    Text("Open a tool to get started")
                        .font(.mewSans(12))
                        .foregroundStyle(theme.mutedForeground)
                }
                LazyVGrid(
                    columns: [GridItem(.flexible(), spacing: 10), GridItem(.flexible(), spacing: 10)],
                    spacing: 10
                ) {
                    ForEach(WorkbenchTabKind.allCases) { kind in
                        Button {
                            store.updateWorkbench(for: sessionId) {
                                $0.openOrAdd(
                                    kind: kind,
                                    directoryPath: kind == .files ? initialDirectory : nil,
                                    allowMultipleTerminals: false
                                )
                            }
                        } label: {
                            HStack(spacing: 8) {
                                Image(systemName: kind.systemImage)
                                    .font(.system(size: 13, weight: .medium))
                                    .foregroundStyle(theme.primary)
                                Text(kind.title)
                                    .font(.mewSans(13).weight(.medium))
                                    .foregroundStyle(theme.foreground)
                                Spacer(minLength: 0)
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 12)
                            .background(theme.card, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                            .overlay(
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .strokeBorder(theme.border.opacity(0.7), lineWidth: 0.5)
                            )
                        }
                        .buttonStyle(.plain)
                    }
                }
                .frame(maxWidth: 320)
            }
            .padding(24)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}
