import Combine
import MewMobileCore
import SwiftTerm
import SwiftUI
import UIKit

/// Pure key-modifier encoder for sticky Ctrl/Alt accessory keys and common VT sequences.
enum TerminalKeyEncoder {
    static let esc: [UInt8] = [0x1B]
    static let tab: [UInt8] = [0x09]
    static let ctrlC: [UInt8] = [0x03]
    static let ctrlD: [UInt8] = [0x04]
    static let ctrlL: [UInt8] = [0x0C]
    static let arrowUp: [UInt8] = [0x1B, 0x5B, 0x41]
    static let arrowDown: [UInt8] = [0x1B, 0x5B, 0x42]
    static let arrowRight: [UInt8] = [0x1B, 0x5B, 0x43]
    static let arrowLeft: [UInt8] = [0x1B, 0x5B, 0x44]
    static let home: [UInt8] = [0x1B, 0x5B, 0x48]
    static let end: [UInt8] = [0x1B, 0x5B, 0x46]
    static let pageUp: [UInt8] = [0x1B, 0x5B, 0x35, 0x7E]
    static let pageDown: [UInt8] = [0x1B, 0x5B, 0x36, 0x7E]
    static let deleteForward: [UInt8] = [0x1B, 0x5B, 0x33, 0x7E]

    static func fKey(_ index: Int) -> [UInt8] {
        switch index {
        case 1: return [0x1B, 0x4F, 0x50] // SS3 P
        case 2: return [0x1B, 0x4F, 0x51] // SS3 Q
        case 3: return [0x1B, 0x4F, 0x52] // SS3 R
        case 4: return [0x1B, 0x4F, 0x53] // SS3 S
        case 5: return Array("\u{1B}[15~".utf8)
        case 6: return Array("\u{1B}[17~".utf8)
        case 7: return Array("\u{1B}[18~".utf8)
        case 8: return Array("\u{1B}[19~".utf8)
        case 9: return Array("\u{1B}[20~".utf8)
        case 10: return Array("\u{1B}[21~".utf8)
        case 11: return Array("\u{1B}[23~".utf8)
        case 12: return Array("\u{1B}[24~".utf8)
        default: return []
        }
    }

    static func applyModifiers(_ bytes: [UInt8], ctrl: Bool, alt: Bool) -> [UInt8] {
        var result = bytes
        if ctrl && result.count == 1 {
            let b = result[0]
            switch b {
            case 0x61...0x7A: // a-z
                result = [b - 0x60]
            case 0x41...0x5A: // A-Z
                result = [b - 0x40]
            case 0x40, 0x20: // @ or space
                result = [0x00]
            case 0x5B: // [
                result = [0x1B]
            case 0x5C: // \
                result = [0x1C]
            case 0x5D: // ]
                result = [0x1D]
            case 0x5E: // ^
                result = [0x1E]
            case 0x5F: // _
                result = [0x1F]
            case 0x3F: // ?
                result = [0x7F]
            default:
                break
            }
        }
        if alt && !result.isEmpty {
            result.insert(0x1B, at: 0)
        }
        return result
    }
}

/// Full-screen Blink-style interactive terminal backed by SwiftTerm and daemon-owned persistent PTYs.
struct TerminalSheetView: View {
    let daemonNodeId: String
    var embedded: Bool = false
    var onExpandFullScreen: (() -> Void)? = nil

    @EnvironmentObject private var store: AppStore
    @Environment(\.dismiss) private var dismiss
    @Environment(\.mewTheme) private var theme
    @AppStorage("mew.terminal.fontSize") private var fontSize: Double = 13.0
    @State private var gridSize: (cols: Int, rows: Int) = (80, 24)
    @State private var terminalTitle: String = ""
    @State private var didDetachOnDisappear: Bool = false

    private var machineName: String {
        store.daemons.first(where: { $0.nodeId == daemonNodeId })?.name ?? "Terminal"
    }

    private var daemonTerminals: [TerminalSummary] {
        store.terminalsByDaemon[daemonNodeId] ?? []
    }

    private var statusColor: SwiftUI.Color {
        if store.terminalError != nil {
            return theme.textError
        }
        if store.activeTerminalId != nil && store.terminalDaemonNodeId == daemonNodeId {
            return theme.textSuccess
        }
        if store.terminalStatus != nil {
            return theme.textError
        }
        return theme.textWarning
    }

    var body: some View {
        VStack(spacing: 0) {
            hudBar
            tabStrip
            Divider()
                .overlay(theme.border.opacity(0.6))
            if let bannerText = store.terminalError ?? store.terminalStatus {
                statusBanner(text: bannerText, isError: store.terminalError != nil)
            }
            BlinkTerminalView(
                store: store,
                daemonNodeId: daemonNodeId,
                theme: theme,
                fontSize: $fontSize,
                gridSize: $gridSize,
                terminalTitle: $terminalTitle,
                hapticsEnabled: store.phoneSettings.haptics,
                onCloseTerminal: {
                    if let activeId = store.activeTerminalId {
                        store.closeTerminal(terminalId: activeId)
                    }
                    if !embedded && daemonTerminals.isEmpty {
                        dismiss()
                    }
                }
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.background.ignoresSafeArea())
        .preferredColorScheme(theme.isDark ? .dark : .light)
        .onAppear {
            store.listTerminals(daemonNodeId: daemonNodeId)
            if store.terminalDaemonNodeId != daemonNodeId || store.activeTerminalId == nil {
                didDetachOnDisappear = false
                if let existing = store.terminalsByDaemon[daemonNodeId]?.first {
                    store.selectTerminal(daemonNodeId: daemonNodeId, terminalId: existing.terminalId)
                } else {
                    store.openTerminal(
                        daemonNodeId: daemonNodeId,
                        rows: UInt16(max(1, gridSize.rows)),
                        cols: UInt16(max(1, gridSize.cols))
                    )
                }
            } else if didDetachOnDisappear, let activeId = store.activeTerminalId {
                didDetachOnDisappear = false
                store.attachTerminal(daemonNodeId: daemonNodeId, terminalId: activeId)
            }
        }
        .onDisappear {
            if let activeId = store.activeTerminalId, store.terminalDaemonNodeId == daemonNodeId {
                didDetachOnDisappear = true
                store.detachTerminal(daemonNodeId: daemonNodeId, terminalId: activeId)
            }
        }
    }

    private var hudBar: some View {
        HStack(spacing: 10) {
            HStack(spacing: 7) {
                Circle()
                    .fill(statusColor)
                    .frame(width: 7, height: 7)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 0) {
                    Text(machineName)
                        .font(.mewMono(12).weight(.semibold))
                        .foregroundStyle(theme.foreground)
                        .lineLimit(1)
                    if !terminalTitle.isEmpty {
                        Text(terminalTitle)
                            .font(.mewMono(10))
                            .foregroundStyle(theme.mutedForeground)
                            .lineLimit(1)
                    }
                }
                Text("\(gridSize.cols)×\(gridSize.rows)")
                    .font(.mewMono(10))
                    .foregroundStyle(theme.mutedForeground)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(theme.muted.opacity(0.7), in: Capsule())
            }
            Spacer(minLength: 8)
            HStack(spacing: 2) {
                hudIconButton(systemName: "plus", label: "New shell tab") {
                    store.openNewTerminal(daemonNodeId: daemonNodeId)
                }
                hudIconButton(systemName: "sparkles", label: "Clear terminal") {
                    store.clearTerminalOutput()
                    if store.activeTerminalId != nil {
                        store.sendTerminalBytes(Data(TerminalKeyEncoder.ctrlL))
                    }
                }
                hudIconButton(systemName: "arrow.clockwise", label: "Restart terminal") {
                    store.restartTerminal(daemonNodeId: daemonNodeId)
                }
                hudIconButton(systemName: "xmark.circle", label: "Kill shell", tint: theme.textError) {
                    store.closeTerminal()
                    if !embedded && (store.terminalsByDaemon[daemonNodeId] ?? []).isEmpty {
                        dismiss()
                    }
                }
                if embedded {
                    if let onExpandFullScreen {
                        hudIconButton(
                            systemName: "arrow.up.left.and.arrow.down.right",
                            label: "Expand terminal full screen",
                            action: onExpandFullScreen
                        )
                    }
                } else {
                    Button("Done") {
                        dismiss()
                    }
                    .font(.mewMono(12).weight(.semibold))
                    .foregroundStyle(theme.primary)
                    .padding(.horizontal, 8)
                    .frame(minHeight: 36)
                    .accessibilityLabel("Detach terminal")
                }
            }
        }
        .padding(.horizontal, 12)
        .frame(height: 42)
        .background(theme.card.opacity(0.95))
    }

    @ViewBuilder
    private var tabStrip: some View {
        if daemonTerminals.count > 1 {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(Array(daemonTerminals.enumerated()), id: \.element.terminalId) { index, term in
                        let isSelected = term.terminalId == store.activeTerminalId
                        let label = tabLabel(for: term, index: index)
                        HStack(spacing: 4) {
                            Button {
                                store.selectTerminal(daemonNodeId: daemonNodeId, terminalId: term.terminalId)
                            } label: {
                                Text(label)
                                    .font(.mewMono(11).weight(isSelected ? .semibold : .regular))
                                    .foregroundStyle(isSelected ? theme.foreground : theme.mutedForeground)
                                    .lineLimit(1)
                            }
                            .buttonStyle(.plain)
                            if isSelected {
                                Button {
                                    store.closeTerminal(terminalId: term.terminalId)
                                } label: {
                                    Image(systemName: "xmark")
                                        .font(.system(size: 9, weight: .bold))
                                        .foregroundStyle(theme.mutedForeground)
                                        .frame(width: 16, height: 16)
                                }
                                .buttonStyle(.plain)
                                .accessibilityLabel("Close \(label)")
                            }
                        }
                        .padding(.horizontal, 9)
                        .padding(.vertical, 4)
                        .background(
                            isSelected ? theme.background : theme.muted.opacity(0.45),
                            in: RoundedRectangle(cornerRadius: 6, style: .continuous)
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 6, style: .continuous)
                                .strokeBorder(isSelected ? theme.border : .clear, lineWidth: 0.5)
                        )
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 5)
            }
            .background(theme.card.opacity(0.85))
        }
    }

    private func tabLabel(for term: TerminalSummary, index: Int) -> String {
        let base = URL(fileURLWithPath: term.cwd).lastPathComponent
        if !base.isEmpty && base != "/" {
            return "\(index + 1): \(base)"
        }
        return "\(index + 1): sh"
    }

    private func hudIconButton(
        systemName: String,
        label: String,
        tint: SwiftUI.Color? = nil,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: systemName)
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(tint ?? theme.foreground)
                .frame(width: 32, height: 34)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
    }

    private func statusBanner(text: String, isError: Bool) -> some View {
        HStack(spacing: 8) {
            Image(systemName: isError ? "exclamationmark.triangle.fill" : "terminal")
                .font(.caption)
                .foregroundStyle(isError ? theme.textError : theme.mutedForeground)
            Text(text)
                .font(.mewMono(11))
                .foregroundStyle(isError ? theme.textError : theme.foreground)
                .lineLimit(2)
            Spacer()
            Button("Restart") {
                store.restartTerminal(daemonNodeId: daemonNodeId)
            }
            .font(.mewMono(11).weight(.semibold))
            .foregroundStyle(theme.primary)
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(theme.muted, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(theme.toolBackground)
    }
}

/// Maps `MewThemePalette` tokens to SwiftTerm colors and a cohesive 16-color ANSI palette.
private enum TerminalThemeColors {
    static func ansiPalette(for theme: MewThemePalette) -> [SwiftTerm.Color] {
        if theme.isDark {
            let uiColors: [UIColor] = [
                UIColor(hex: 0x1E1E24), // black
                UIColor(theme.textError), // red
                UIColor(theme.textSuccess), // green
                UIColor(theme.textWarning), // yellow
                UIColor(hex: 0x6AA6F8), // blue
                UIColor(hex: 0xC68EFD), // magenta
                UIColor(hex: 0x56D4DD), // cyan
                UIColor(theme.foreground), // white
                UIColor(theme.mutedForeground), // bright black
                UIColor(hex: 0xFF7B72), // bright red
                UIColor(hex: 0x7EE787), // bright green
                UIColor(hex: 0xF2CC60), // bright yellow
                UIColor(hex: 0x79C0FF), // bright blue
                UIColor(hex: 0xD2A8FF), // bright magenta
                UIColor(hex: 0x76E3EA), // bright cyan
                UIColor(hex: 0xFFFFFF), // bright white
            ]
            return uiColors.map(terminalColor(from:))
        } else {
            let uiColors: [UIColor] = [
                UIColor(hex: 0x24292F), // black
                UIColor(theme.textError), // red
                UIColor(theme.textSuccess), // green
                UIColor(theme.textWarning), // yellow
                UIColor(hex: 0x0969DA), // blue
                UIColor(hex: 0x8250DF), // magenta
                UIColor(hex: 0x1B7C83), // cyan
                UIColor(hex: 0x6E7781), // white
                UIColor(theme.mutedForeground), // bright black
                UIColor(hex: 0xCF222E), // bright red
                UIColor(hex: 0x1A7F37), // bright green
                UIColor(hex: 0x9A6700), // bright yellow
                UIColor(hex: 0x218BFF), // bright blue
                UIColor(hex: 0xA475F9), // bright magenta
                UIColor(hex: 0x3192AA), // bright cyan
                UIColor(theme.foreground), // bright white
            ]
            return uiColors.map(terminalColor(from:))
        }
    }

    static func terminalColor(from uiColor: UIColor) -> SwiftTerm.Color {
        var r: CGFloat = 0
        var g: CGFloat = 0
        var b: CGFloat = 0
        var a: CGFloat = 1
        uiColor.getRed(&r, green: &g, blue: &b, alpha: &a)
        let clamp: (CGFloat) -> UInt16 = { UInt16(min(max($0, 0), 1) * 65535) }
        return SwiftTerm.Color(red: clamp(r), green: clamp(g), blue: clamp(b))
    }
}

private extension UIColor {
    convenience init(hex: UInt32) {
        let r = CGFloat((hex >> 16) & 0xFF) / 255.0
        let g = CGFloat((hex >> 8) & 0xFF) / 255.0
        let b = CGFloat(hex & 0xFF) / 255.0
        self.init(red: r, green: g, blue: b, alpha: 1.0)
    }
}

/// Native keyboard accessory bar inspired by Blink Shell with sticky Ctrl/Alt toggles and Fn layer.
final class TerminalAccessoryBar: UIInputView {
    var ctrlArmed: Bool = false {
        didSet { updateModifierAppearance() }
    }
    var altArmed: Bool = false {
        didSet { updateModifierAppearance() }
    }
    private var fnActive: Bool = false {
        didSet {
            rebuildKeys()
            updateModifierAppearance()
        }
    }
    var hapticsEnabled: Bool = true
    var onSendBytes: (([UInt8]) -> Void)?
    var onPaste: (() -> Void)?
    var onDismissKeyboard: (() -> Void)?

    private let scrollView = UIScrollView()
    private let stackView = UIStackView()
    private let dismissButton = UIButton(type: .system)
    private let divider = UIView()
    private weak var ctrlButton: UIButton?
    private weak var altButton: UIButton?
    private weak var fnButton: UIButton?
    private var keyButtons: [UIButton] = []
    private var currentTheme: MewThemePalette
    private let haptic = UIImpactFeedbackGenerator(style: .light)

    init(theme: MewThemePalette) {
        self.currentTheme = theme
        super.init(frame: CGRect(x: 0, y: 0, width: 320, height: 40), inputViewStyle: .keyboard)
        allowsSelfSizing = true
        setupChrome()
        rebuildKeys()
        applyTheme(theme)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var intrinsicContentSize: CGSize {
        CGSize(width: UIView.noIntrinsicMetric, height: 40)
    }

    func applyTheme(_ theme: MewThemePalette) {
        currentTheme = theme
        backgroundColor = UIColor(theme.card)
        divider.backgroundColor = UIColor(theme.border).withAlphaComponent(0.7)
        let fg = UIColor(theme.foreground)
        dismissButton.tintColor = fg
        styleAllButtons()
    }

    func resetModifiers() {
        if ctrlArmed || altArmed {
            ctrlArmed = false
            altArmed = false
        }
    }

    private func setupChrome() {
        scrollView.showsHorizontalScrollIndicator = false
        scrollView.alwaysBounceHorizontal = true
        scrollView.translatesAutoresizingMaskIntoConstraints = false

        stackView.axis = .horizontal
        stackView.spacing = 5
        stackView.alignment = .center
        stackView.translatesAutoresizingMaskIntoConstraints = false

        scrollView.addSubview(stackView)
        addSubview(scrollView)

        divider.translatesAutoresizingMaskIntoConstraints = false
        addSubview(divider)

        let config = UIImage.SymbolConfiguration(pointSize: 14, weight: .medium)
        dismissButton.setImage(UIImage(systemName: "keyboard.chevron.compact.down", withConfiguration: config), for: .normal)
        dismissButton.accessibilityLabel = "Hide keyboard"
        dismissButton.translatesAutoresizingMaskIntoConstraints = false
        dismissButton.addTarget(self, action: #selector(handleDismiss), for: .touchUpInside)
        addSubview(dismissButton)

        NSLayoutConstraint.activate([
            heightAnchor.constraint(equalToConstant: 40),
            scrollView.leadingAnchor.constraint(equalTo: leadingAnchor),
            scrollView.topAnchor.constraint(equalTo: topAnchor),
            scrollView.bottomAnchor.constraint(equalTo: bottomAnchor),
            scrollView.trailingAnchor.constraint(equalTo: divider.leadingAnchor),

            stackView.leadingAnchor.constraint(equalTo: scrollView.contentLayoutGuide.leadingAnchor, constant: 6),
            stackView.trailingAnchor.constraint(equalTo: scrollView.contentLayoutGuide.trailingAnchor, constant: -6),
            stackView.topAnchor.constraint(equalTo: scrollView.frameLayoutGuide.topAnchor),
            stackView.bottomAnchor.constraint(equalTo: scrollView.frameLayoutGuide.bottomAnchor),

            divider.widthAnchor.constraint(equalToConstant: 0.5),
            divider.topAnchor.constraint(equalTo: topAnchor, constant: 7),
            divider.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -7),
            divider.trailingAnchor.constraint(equalTo: dismissButton.leadingAnchor),

            dismissButton.widthAnchor.constraint(equalToConstant: 42),
            dismissButton.topAnchor.constraint(equalTo: topAnchor),
            dismissButton.bottomAnchor.constraint(equalTo: bottomAnchor),
            dismissButton.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
    }

    private func rebuildKeys() {
        for view in stackView.arrangedSubviews {
            stackView.removeArrangedSubview(view)
            view.removeFromSuperview()
        }
        keyButtons.removeAll()
        ctrlButton = nil
        altButton = nil
        fnButton = nil

        let fn = makeKeyButton(title: "Fn", minWidth: 34)
        fn.accessibilityLabel = "Function keys"
        fn.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.triggerHaptic()
            self.fnActive.toggle()
        }, for: .touchUpInside)
        fnButton = fn
        keyButtons.append(fn)
        stackView.addArrangedSubview(fn)

        if fnActive {
            addKey("Home") { [weak self] in self?.send(TerminalKeyEncoder.home) }
            addKey("End") { [weak self] in self?.send(TerminalKeyEncoder.end) }
            addKey("PgUp", label: "Page Up") { [weak self] in self?.send(TerminalKeyEncoder.pageUp) }
            addKey("PgDn", label: "Page Down") { [weak self] in self?.send(TerminalKeyEncoder.pageDown) }
            addKey("Del", label: "Forward Delete") { [weak self] in self?.send(TerminalKeyEncoder.deleteForward) }
            for idx in 1...12 {
                let bytes = TerminalKeyEncoder.fKey(idx)
                addKey("F\(idx)") { [weak self] in self?.send(bytes) }
            }
        } else {
            addKey("Esc") { [weak self] in self?.send(TerminalKeyEncoder.esc) }
            addKey("Tab") { [weak self] in self?.send(TerminalKeyEncoder.tab) }

            let ctrl = makeKeyButton(title: "Ctrl", minWidth: 42)
            ctrl.accessibilityLabel = "Control modifier"
            ctrl.addAction(UIAction { [weak self] _ in
                guard let self else { return }
                self.triggerHaptic()
                self.ctrlArmed.toggle()
            }, for: .touchUpInside)
            ctrlButton = ctrl
            keyButtons.append(ctrl)
            stackView.addArrangedSubview(ctrl)

            let alt = makeKeyButton(title: "Alt", minWidth: 38)
            alt.accessibilityLabel = "Alt modifier"
            alt.addAction(UIAction { [weak self] _ in
                guard let self else { return }
                self.triggerHaptic()
                self.altArmed.toggle()
            }, for: .touchUpInside)
            altButton = alt
            keyButtons.append(alt)
            stackView.addArrangedSubview(alt)

            addKey("←", label: "Left arrow") { [weak self] in self?.send(TerminalKeyEncoder.arrowLeft) }
            addKey("↓", label: "Down arrow") { [weak self] in self?.send(TerminalKeyEncoder.arrowDown) }
            addKey("↑", label: "Up arrow") { [weak self] in self?.send(TerminalKeyEncoder.arrowUp) }
            addKey("→", label: "Right arrow") { [weak self] in self?.send(TerminalKeyEncoder.arrowRight) }
            addKey("|") { [weak self] in self?.send(Array("|".utf8)) }
            addKey("/") { [weak self] in self?.send(Array("/".utf8)) }
            addKey("-") { [weak self] in self?.send(Array("-".utf8)) }
            addKey("~") { [weak self] in self?.send(Array("~".utf8)) }
            addKey("_") { [weak self] in self?.send(Array("_".utf8)) }
            addKey("^C", label: "Control C") { [weak self] in self?.send(TerminalKeyEncoder.ctrlC) }
            addKey("^D", label: "Control D") { [weak self] in self?.send(TerminalKeyEncoder.ctrlD) }
            addKey("Paste") { [weak self] in
                guard let self else { return }
                self.triggerHaptic()
                self.onPaste?()
            }
        }

        scrollView.setContentOffset(.zero, animated: false)
        styleAllButtons()
    }

    private func addKey(_ title: String, label: String? = nil, action: @escaping () -> Void) {
        let minWidth: CGFloat = title.count > 2 ? 44 : 32
        let button = makeKeyButton(title: title, minWidth: minWidth)
        button.accessibilityLabel = label ?? title
        button.addAction(UIAction { [weak self] _ in
            self?.triggerHaptic()
            action()
        }, for: .touchUpInside)
        keyButtons.append(button)
        stackView.addArrangedSubview(button)
    }

    private func makeKeyButton(title: String, minWidth: CGFloat) -> UIButton {
        var config = UIButton.Configuration.plain()
        config.title = title
        config.contentInsets = NSDirectionalEdgeInsets(top: 0, leading: 7, bottom: 0, trailing: 7)
        let font = UIFont(name: "Ioskeley-Mono", size: 13)
            ?? UIFont.monospacedSystemFont(ofSize: 13, weight: .medium)
        config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { incoming in
            var outgoing = incoming
            outgoing.font = font
            return outgoing
        }
        let button = UIButton(configuration: config)
        button.layer.cornerRadius = 6
        button.layer.borderWidth = 0.5
        button.clipsToBounds = true
        button.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            button.heightAnchor.constraint(equalToConstant: 30),
            button.widthAnchor.constraint(greaterThanOrEqualToConstant: minWidth),
        ])
        return button
    }

    private func styleAllButtons() {
        let fg = UIColor(currentTheme.foreground)
        let keyBg = UIColor(currentTheme.toolBackground)
        let keyBorder = UIColor(currentTheme.toolBorder).cgColor
        for button in keyButtons where button !== ctrlButton && button !== altButton && button !== fnButton {
            button.backgroundColor = keyBg
            button.configuration?.baseForegroundColor = fg
            button.layer.borderColor = keyBorder
        }
        updateModifierAppearance()
    }

    private func updateModifierAppearance() {
        applyModifierStyle(ctrlButton, armed: ctrlArmed)
        applyModifierStyle(altButton, armed: altArmed)
        applyModifierStyle(fnButton, armed: fnActive)
    }

    private func applyModifierStyle(_ button: UIButton?, armed: Bool) {
        guard let button else { return }
        if armed {
            button.backgroundColor = UIColor(currentTheme.primary)
            button.configuration?.baseForegroundColor = currentTheme.isDark ? UIColor(currentTheme.background) : .white
            button.layer.borderColor = UIColor(currentTheme.primary).cgColor
        } else {
            button.backgroundColor = UIColor(currentTheme.toolBackground)
            button.configuration?.baseForegroundColor = UIColor(currentTheme.foreground)
            button.layer.borderColor = UIColor(currentTheme.toolBorder).cgColor
        }
        button.isSelected = armed
    }

    private func send(_ bytes: [UInt8]) {
        triggerHaptic()
        onSendBytes?(bytes)
    }

    private func triggerHaptic() {
        if hapticsEnabled {
            haptic.impactOccurred()
        }
    }

    @objc private func handleDismiss() {
        triggerHaptic()
        onDismissKeyboard?()
    }
}

/// `SwiftTerm.TerminalView` subclass adding hardware-keyboard `Cmd` shortcuts.
final class BlinkHostTerminalView: SwiftTerm.TerminalView {
    var onClearShortcut: (() -> Void)?
    var onNewTabShortcut: (() -> Void)?
    var onCloseTabShortcut: (() -> Void)?
    var onZoomInShortcut: (() -> Void)?
    var onZoomOutShortcut: (() -> Void)?
    var onZoomResetShortcut: (() -> Void)?
    var onSelectTabShortcut: ((Int) -> Void)?

    override var keyCommands: [UIKeyCommand]? {
        var commands = super.keyCommands ?? []
        let clear = UIKeyCommand(input: "k", modifierFlags: .command, action: #selector(handleClear))
        clear.discoverabilityTitle = "Clear terminal"
        commands.append(clear)

        let newTab = UIKeyCommand(input: "t", modifierFlags: .command, action: #selector(handleNewTab))
        newTab.discoverabilityTitle = "New terminal tab"
        commands.append(newTab)

        let closeTab = UIKeyCommand(input: "w", modifierFlags: .command, action: #selector(handleCloseTab))
        closeTab.discoverabilityTitle = "Close terminal tab"
        commands.append(closeTab)

        let zoomIn = UIKeyCommand(input: "=", modifierFlags: .command, action: #selector(handleZoomIn))
        zoomIn.discoverabilityTitle = "Increase font size"
        commands.append(zoomIn)

        let zoomOut = UIKeyCommand(input: "-", modifierFlags: .command, action: #selector(handleZoomOut))
        zoomOut.discoverabilityTitle = "Decrease font size"
        commands.append(zoomOut)

        let zoomReset = UIKeyCommand(input: "0", modifierFlags: .command, action: #selector(handleZoomReset))
        zoomReset.discoverabilityTitle = "Reset font size"
        commands.append(zoomReset)

        for idx in 1...9 {
            let cmd = UIKeyCommand(input: "\(idx)", modifierFlags: .command, action: #selector(handleSelectTab(_:)))
            cmd.discoverabilityTitle = "Switch to tab \(idx)"
            commands.append(cmd)
        }
        return commands
    }

    @objc private func handleClear() { onClearShortcut?() }
    @objc private func handleNewTab() { onNewTabShortcut?() }
    @objc private func handleCloseTab() { onCloseTabShortcut?() }
    @objc private func handleZoomIn() { onZoomInShortcut?() }
    @objc private func handleZoomOut() { onZoomOutShortcut?() }
    @objc private func handleZoomReset() { onZoomResetShortcut?() }
    @objc private func handleSelectTab(_ sender: UIKeyCommand) {
        if let input = sender.input, let idx = Int(input) {
            onSelectTabShortcut?(idx - 1)
        }
    }
}

/// UIKit bridge wrapping `BlinkHostTerminalView` with raw PTY streaming, theme sync, and pinch zoom.
struct BlinkTerminalView: UIViewRepresentable {
    let store: AppStore
    let daemonNodeId: String
    let theme: MewThemePalette
    @Binding var fontSize: Double
    @Binding var gridSize: (cols: Int, rows: Int)
    @Binding var terminalTitle: String
    let hapticsEnabled: Bool
    let onCloseTerminal: () -> Void

    private static let minFontSize: Double = 9.0
    private static let maxFontSize: Double = 24.0
    private static let defaultFontSize: Double = 13.0

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeUIView(context: Context) -> BlinkHostTerminalView {
        let terminalView = BlinkHostTerminalView(frame: .zero)
        terminalView.terminalDelegate = context.coordinator

        terminalView.autocorrectionType = .no
        terminalView.autocapitalizationType = .none
        terminalView.spellCheckingType = .no
        terminalView.smartQuotesType = .no
        terminalView.smartDashesType = .no
        terminalView.smartInsertDeleteType = .no
        terminalView.optionAsMetaKey = true

        let resolvedFont = Self.terminalFont(size: fontSize)
        terminalView.font = resolvedFont
        context.coordinator.appliedFontSize = fontSize

        Self.applyTheme(theme, to: terminalView)
        context.coordinator.appliedThemeId = theme.id
        context.coordinator.appliedResetCounter = store.terminalResetCounter
        context.coordinator.appliedTerminalId = store.activeTerminalId

        let accessory = TerminalAccessoryBar(theme: theme)
        accessory.hapticsEnabled = hapticsEnabled
        accessory.onSendBytes = { [weak terminalView, weak coordinator = context.coordinator] bytes in
            guard let terminalView, let coordinator else { return }
            coordinator.send(source: terminalView, data: bytes[...])
        }
        accessory.onPaste = { [weak terminalView] in
            terminalView?.paste(nil)
        }
        accessory.onDismissKeyboard = { [weak terminalView] in
            _ = terminalView?.resignFirstResponder()
        }
        terminalView.inputAccessoryView = accessory
        context.coordinator.accessoryBar = accessory

        terminalView.onClearShortcut = { [weak coordinator = context.coordinator] in
            guard let coordinator else { return }
            coordinator.parent.store.clearTerminalOutput()
            if coordinator.parent.store.activeTerminalId != nil {
                coordinator.parent.store.sendTerminalBytes(Data(TerminalKeyEncoder.ctrlL))
            }
        }
        terminalView.onNewTabShortcut = { [weak coordinator = context.coordinator] in
            guard let coordinator else { return }
            coordinator.parent.store.openNewTerminal(daemonNodeId: coordinator.parent.daemonNodeId)
        }
        terminalView.onCloseTabShortcut = { [weak coordinator = context.coordinator] in
            coordinator?.parent.onCloseTerminal()
        }
        terminalView.onZoomInShortcut = { [weak coordinator = context.coordinator] in
            coordinator?.adjustFontSize(by: 1.0)
        }
        terminalView.onZoomOutShortcut = { [weak coordinator = context.coordinator] in
            coordinator?.adjustFontSize(by: -1.0)
        }
        terminalView.onZoomResetShortcut = { [weak coordinator = context.coordinator] in
            guard let coordinator else { return }
            coordinator.parent.fontSize = BlinkTerminalView.defaultFontSize
        }
        terminalView.onSelectTabShortcut = { [weak coordinator = context.coordinator] index in
            guard let coordinator else { return }
            let tabs = coordinator.parent.store.terminalsByDaemon[coordinator.parent.daemonNodeId] ?? []
            guard tabs.indices.contains(index) else { return }
            coordinator.parent.store.selectTerminal(
                daemonNodeId: coordinator.parent.daemonNodeId,
                terminalId: tabs[index].terminalId
            )
        }

        let pinch = UIPinchGestureRecognizer(
            target: context.coordinator,
            action: #selector(Coordinator.handlePinch(_:))
        )
        terminalView.addGestureRecognizer(pinch)

        if let activeId = store.activeTerminalId {
            let replay = [UInt8](store.terminalRawBuffer(for: activeId))
            if !replay.isEmpty {
                terminalView.feed(byteArray: replay[...])
            }
        }

        context.coordinator.outputCancellable = store.terminalOutputStream
            .sink { [weak terminalView, weak coordinator = context.coordinator] event in
                guard let terminalView, let coordinator,
                      event.terminalId == coordinator.parent.store.activeTerminalId,
                      !event.data.isEmpty else { return }
                let bytes = [UInt8](event.data)
                terminalView.feed(byteArray: bytes[...])
            }

        DispatchQueue.main.async { [weak terminalView] in
            _ = terminalView?.becomeFirstResponder()
        }

        return terminalView
    }

    func updateUIView(_ uiView: BlinkHostTerminalView, context: Context) {
        context.coordinator.parent = self
        context.coordinator.accessoryBar?.hapticsEnabled = hapticsEnabled

        if context.coordinator.appliedThemeId != theme.id {
            Self.applyTheme(theme, to: uiView)
            context.coordinator.accessoryBar?.applyTheme(theme)
            context.coordinator.appliedThemeId = theme.id
        }

        if abs(context.coordinator.appliedFontSize - fontSize) > 0.01 {
            uiView.font = Self.terminalFont(size: fontSize)
            context.coordinator.appliedFontSize = fontSize
        }

        let terminalChanged = context.coordinator.appliedTerminalId != store.activeTerminalId
        let resetChanged = context.coordinator.appliedResetCounter != store.terminalResetCounter
        if terminalChanged || resetChanged {
            uiView.getTerminal().resetToInitialState()
            if let activeId = store.activeTerminalId {
                let replay = [UInt8](store.terminalRawBuffer(for: activeId))
                if !replay.isEmpty {
                    uiView.feed(byteArray: replay[...])
                }
            }
            uiView.setNeedsDisplay()
            context.coordinator.appliedTerminalId = store.activeTerminalId
            context.coordinator.appliedResetCounter = store.terminalResetCounter
        }
    }

    static func dismantleUIView(_ uiView: BlinkHostTerminalView, coordinator: Coordinator) {
        coordinator.outputCancellable?.cancel()
        coordinator.outputCancellable = nil
        uiView.updateUiClosed()
    }

    private static func terminalFont(size: Double) -> UIFont {
        let clamped = CGFloat(min(max(size, minFontSize), maxFontSize))
        return UIFont(name: "Ioskeley-Mono", size: clamped)
            ?? .monospacedSystemFont(ofSize: clamped, weight: .regular)
    }

    private static func applyTheme(_ theme: MewThemePalette, to view: SwiftTerm.TerminalView) {
        let bg = UIColor(theme.background)
        let fg = UIColor(theme.foreground)
        view.backgroundColor = bg
        view.nativeBackgroundColor = bg
        view.nativeForegroundColor = fg
        view.caretColor = UIColor(theme.primary)
        view.selectedTextBackgroundColor = UIColor(theme.primary).withAlphaComponent(0.32)
        view.installColors(TerminalThemeColors.ansiPalette(for: theme))
    }

    @MainActor
    final class Coordinator: NSObject, SwiftTerm.TerminalViewDelegate {
        var parent: BlinkTerminalView
        var outputCancellable: AnyCancellable?
        weak var accessoryBar: TerminalAccessoryBar?
        var appliedThemeId: String = ""
        var appliedFontSize: Double = 13.0
        var appliedResetCounter: Int = 0
        var appliedTerminalId: String?
        private var pinchStartFontSize: Double = 13.0

        init(parent: BlinkTerminalView) {
            self.parent = parent
        }

        func adjustFontSize(by delta: Double) {
            let next = min(max(parent.fontSize + delta, BlinkTerminalView.minFontSize), BlinkTerminalView.maxFontSize)
            parent.fontSize = next
        }

        @objc func handlePinch(_ recognizer: UIPinchGestureRecognizer) {
            guard let terminalView = recognizer.view as? SwiftTerm.TerminalView else { return }
            switch recognizer.state {
            case .began:
                pinchStartFontSize = parent.fontSize
            case .changed:
                let scaled = pinchStartFontSize * Double(recognizer.scale)
                let clamped = min(max(scaled, BlinkTerminalView.minFontSize), BlinkTerminalView.maxFontSize)
                let rounded = (clamped * 2).rounded() / 2
                if abs(rounded - appliedFontSize) >= 0.5 {
                    terminalView.font = BlinkTerminalView.terminalFont(size: rounded)
                    appliedFontSize = rounded
                    parent.fontSize = rounded
                }
            default:
                break
            }
        }

        // MARK: - TerminalViewDelegate

        func send(source: SwiftTerm.TerminalView, data: ArraySlice<UInt8>) {
            let ctrl = accessoryBar?.ctrlArmed ?? false
            let alt = accessoryBar?.altArmed ?? false
            let encoded = TerminalKeyEncoder.applyModifiers(Array(data), ctrl: ctrl, alt: alt)
            if ctrl || alt {
                accessoryBar?.resetModifiers()
            }
            parent.store.sendTerminalBytes(Data(encoded))
        }

        func sizeChanged(source: SwiftTerm.TerminalView, newCols: Int, newRows: Int) {
            let cols = max(1, newCols)
            let rows = max(1, newRows)
            let scale = source.window?.screen.scale ?? UIScreen.main.scale
            let pixelWidth = UInt16(clamping: Int((source.bounds.width * scale).rounded()))
            let pixelHeight = UInt16(clamping: Int((source.bounds.height * scale).rounded()))
            parent.gridSize = (cols: cols, rows: rows)
            parent.store.resizeTerminal(
                rows: UInt16(rows),
                cols: UInt16(cols),
                pixelWidth: pixelWidth,
                pixelHeight: pixelHeight
            )
        }

        func setTerminalTitle(source: SwiftTerm.TerminalView, title: String) {
            parent.terminalTitle = title
        }

        func hostCurrentDirectoryUpdate(source: SwiftTerm.TerminalView, directory: String?) {}

        func scrolled(source: SwiftTerm.TerminalView, position: Double) {}

        func requestOpenLink(source: SwiftTerm.TerminalView, link: String, params: [String: String]) {
            guard let url = URL(string: link),
                  let scheme = url.scheme?.lowercased(),
                  scheme == "http" || scheme == "https" else { return }
            UIApplication.shared.open(url)
        }

        func clipboardCopy(source: SwiftTerm.TerminalView, content: Data) {
            if let text = String(data: content, encoding: .utf8) {
                UIPasteboard.general.string = text
            }
        }

        func rangeChanged(source: SwiftTerm.TerminalView, startY: Int, endY: Int) {}
    }
}
