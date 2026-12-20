import SwiftUI
import MewMobileCore

/// Lightweight native terminal view backed by the daemon's PTY transport.
/// Strips ANSI control sequences into a bounded monospace buffer so long
/// command output stays responsive on iOS.
struct TerminalSheetView: View {
    let daemonNodeId: String

    @EnvironmentObject private var store: AppStore
    @Environment(\.dismiss) private var dismiss
    @Environment(\.mewTheme) private var theme
    @State private var commandText = ""
    @FocusState private var inputFocused: Bool

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                outputArea
                Divider()
                quickKeyBar
                Divider()
                inputBar
            }
            .background(theme.background.ignoresSafeArea())
            .navigationTitle("Terminal")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Button("Clear") {
                        store.clearTerminalOutput()
                    }
                    .disabled(store.terminalOutput.isEmpty)
                }
                ToolbarItem(placement: .topBarTrailing) {
                    HStack(spacing: 12) {
                        Button {
                            store.restartTerminal(daemonNodeId: daemonNodeId)
                        } label: {
                            Image(systemName: "arrow.clockwise")
                        }
                        .accessibilityLabel("Restart terminal")
                        Button("Done") {
                            dismiss()
                        }
                    }
                }
            }
            .onAppear {
                if store.activeTerminalId == nil || store.terminalDaemonNodeId != daemonNodeId {
                    store.openTerminal(daemonNodeId: daemonNodeId)
                }
            }
        }
    }

    @ViewBuilder
    private var outputArea: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 6) {
                    if let error = store.terminalError {
                        Text(error)
                            .font(.mewMono(12))
                            .foregroundStyle(.red)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    if store.terminalOutput.isEmpty {
                        Text(store.activeTerminalId == nil ? "Connecting shell…" : "Shell ready.")
                            .font(.mewMono(12))
                            .foregroundStyle(.secondary)
                    } else {
                        Text(store.terminalOutput)
                            .font(.mewMono(12))
                            .foregroundStyle(theme.foreground)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    if let status = store.terminalStatus {
                        Text("[\(status)]")
                            .font(.mewMono(11))
                            .foregroundStyle(.secondary)
                            .padding(.top, 4)
                    }
                    Color.clear
                        .frame(height: 1)
                        .id("terminal-bottom")
                }
                .padding(12)
            }
            .onChange(of: store.terminalOutput) { _, _ in
                proxy.scrollTo("terminal-bottom", anchor: .bottom)
            }
        }
    }

    private var quickKeyBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                keyButton("Ctrl-C") { store.sendTerminalBytes(Data([0x03])) }
                keyButton("Ctrl-D") { store.sendTerminalBytes(Data([0x04])) }
                keyButton("Tab") { store.sendTerminalBytes(Data([0x09])) }
                keyButton("Esc") { store.sendTerminalBytes(Data([0x1B])) }
                keyButton("↑") { store.sendTerminalBytes(Data([0x1B, 0x5B, 0x41])) }
                keyButton("↓") { store.sendTerminalBytes(Data([0x1B, 0x5B, 0x42])) }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
        }
        .background(theme.card)
    }

    private func keyButton(_ title: String, action: @escaping () -> Void) -> some View {
        Button(title, action: action)
            .font(.mewMono(12).weight(.medium))
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(theme.toolBackground, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(theme.toolBorder, lineWidth: 0.5))
            .disabled(store.activeTerminalId == nil)
    }

    private var inputBar: some View {
        HStack(spacing: 8) {
            TextField("Run command…", text: $commandText)
                .font(.mewMono(13))
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.send)
                .focused($inputFocused)
                .onSubmit(sendLine)
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .background(theme.card, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(theme.border, lineWidth: 0.5))

            Button {
                sendLine()
            } label: {
                Image(systemName: "return")
                    .font(.body.weight(.semibold))
                    .frame(width: 36, height: 36)
            }
            .buttonStyle(.borderedProminent)
            .disabled(store.activeTerminalId == nil)
            .accessibilityLabel("Send command")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(theme.background)
    }

    private func sendLine() {
        let text = commandText
        commandText = ""
        store.sendTerminalCommand(text)
    }
}

/// Strip common ANSI CSI/OSC escape sequences so PTY output reads cleanly in SwiftUI Text.
enum TerminalTextSanitizer {
    static let maxBufferChars = 64_000

    static func decodeAndStrip(_ bytes: Data) -> String {
        let raw = String(decoding: bytes, as: UTF8.self)
            .replacingOccurrences(of: "\r\n", with: "\n")
            .replacingOccurrences(of: "\r", with: "\n")
        // Remove OSC sequences (ESC ] ... BEL or ESC \) and CSI sequences (ESC [ ... final byte).
        var result = ""
        result.reserveCapacity(raw.count)
        var i = raw.startIndex
        while i < raw.endIndex {
            let ch = raw[i]
            if ch == "\u{1B}" {
                let next = raw.index(after: i)
                guard next < raw.endIndex else { break }
                let marker = raw[next]
                if marker == "[" {
                    i = raw.index(after: next)
                    while i < raw.endIndex {
                        let c = raw[i].asciiValue ?? 0
                        i = raw.index(after: i)
                        if (0x40...0x7E).contains(c) { break }
                    }
                    continue
                } else if marker == "]" {
                    i = raw.index(after: next)
                    while i < raw.endIndex {
                        if raw[i] == "\u{07}" {
                            i = raw.index(after: i)
                            break
                        }
                        if raw[i] == "\u{1B}" {
                            let after = raw.index(after: i)
                            if after < raw.endIndex && raw[after] == "\\" {
                                i = raw.index(after: after)
                                break
                            }
                        }
                        i = raw.index(after: i)
                    }
                    continue
                } else {
                    i = raw.index(after: next)
                    continue
                }
            }
            if ch != "\u{07}" {
                result.append(ch)
            }
            i = raw.index(after: i)
        }
        return result
    }
}
