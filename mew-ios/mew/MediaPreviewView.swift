import SwiftUI
import AVKit
import UIKit
import MewMobileCore

// MARK: - Media classification

enum MediaKind: Equatable {
    case image
    case video
    case downloadable
    case text

    static let imageExtensions: Set<String> = ["png", "jpg", "jpeg", "gif", "webp", "heic", "avif"]
    static let videoExtensions: Set<String> = ["mp4", "mov", "m4v", "webm"]
    static let archiveExtensions: Set<String> = ["zip", "tar", "gz", "tgz", "7z", "rar", "bz2", "xz", "pdf"]

    static func fileExtension(for path: String) -> String {
        let clean = path.split(separator: "?", maxSplits: 1).first.map(String.init) ?? path
        return (clean as NSString).pathExtension.lowercased()
    }

    static func classify(path: String, mime: String? = nil) -> MediaKind {
        if let mime = mime?.lowercased() {
            if mime.hasPrefix("image/") && !mime.contains("svg") { return .image }
            if mime.hasPrefix("video/") { return .video }
            if mime == "application/zip" || mime == "application/x-tar" || mime == "application/gzip"
                || mime == "application/pdf" || mime == "application/octet-stream" {
                return .downloadable
            }
        }
        let ext = fileExtension(for: path)
        if imageExtensions.contains(ext) { return .image }
        if videoExtensions.contains(ext) { return .video }
        if archiveExtensions.contains(ext) { return .downloadable }
        return .text
    }

    static func isLocalReference(_ target: String) -> Bool {
        let trimmed = target.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !trimmed.hasPrefix("#") else { return false }
        let lower = trimmed.lowercased()
        let externalPrefixes = ["http://", "https://", "mailto:", "tel:", "data:", "mew-file://", "mew-artifact://"]
        return !externalPrefixes.contains { lower.hasPrefix($0) }
    }
}

struct CachedMedia {
    let data: Data
    let mime: String
    let size: UInt64
    let fileURL: URL
}

enum MediaTempStorage {
    static func writeTempFile(data: Data, path: String) throws -> URL {
        let name = (path as NSString).lastPathComponent
        let safeName = name.isEmpty ? "file.bin" : name.replacingOccurrences(of: "/", with: "_")
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("mew-media", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent(safeName)
        try data.write(to: url, options: .atomic)
        return url
    }
}

// MARK: - Inline media extraction from markdown

struct InlineMediaRef: Identifiable, Equatable {
    let label: String
    let path: String
    let kind: MediaKind
    var id: String { "\(kind)::\(path)" }
}

enum MarkdownMediaExtractor {
    private static let directiveRegex = try! NSRegularExpression(
        pattern: #":file\[([^\]\n]+)\]\{path=(?:"([^"\n]+)"|“([^”\n]+)”|([^\s}\n]+))\}"#
    )
    private static let linkRegex = try! NSRegularExpression(
        pattern: #"!?\[([^\]\n]*)\]\(([^)\s\n]+)\)"#
    )

    /// Find unique local image, video, and downloadable archive references in prose.
    static func extract(from text: String) -> [InlineMediaRef] {
        var seen = Set<String>()
        var refs: [InlineMediaRef] = []

        func appendIfMedia(label: String, rawPath: String) {
            let path = rawPath.trimmingCharacters(in: .whitespacesAndNewlines)
            guard MediaKind.isLocalReference(path) else { return }
            let kind = MediaKind.classify(path: path)
            guard kind != .text else { return }
            if seen.insert(path).inserted {
                let display = label.trimmingCharacters(in: .whitespacesAndNewlines)
                refs.append(InlineMediaRef(
                    label: display.isEmpty ? (path as NSString).lastPathComponent : display,
                    path: path,
                    kind: kind
                ))
            }
        }

        // Skip fenced code blocks so example markdown doesn't trigger loads.
        var inFence = false
        for line in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("```") {
                inFence.toggle()
                continue
            }
            if inFence { continue }
            let s = String(line)
            let ns = s as NSString
            let range = NSRange(location: 0, length: ns.length)
            for match in directiveRegex.matches(in: s, range: range) {
                let label = ns.substring(with: match.range(at: 1))
                let pathGroup = [2, 3, 4].first { match.range(at: $0).location != NSNotFound } ?? 4
                appendIfMedia(label: label, rawPath: ns.substring(with: match.range(at: pathGroup)))
            }
            for match in linkRegex.matches(in: s, range: range) {
                let label = ns.substring(with: match.range(at: 1))
                let target = ns.substring(with: match.range(at: 2))
                appendIfMedia(label: label, rawPath: target)
            }
        }
        return refs
    }
}

// MARK: - Inline media card (image, video, downloadable archive)

struct InlineMediaCard: View {
    let sessionId: String
    let path: String
    let label: String
    var mimeHint: String? = nil

    @EnvironmentObject private var store: AppStore
    @Environment(\.mewTheme) private var theme
    @State private var loading = false
    @State private var error: String?
    @State private var media: CachedMedia?
    @State private var player: AVPlayer?
    @State private var showFullscreenImage = false

    private var kind: MediaKind {
        MediaKind.classify(path: path, mime: media?.mime ?? mimeHint)
    }

    var body: some View {
        Group {
            if let media {
                loadedView(media)
            } else if loading {
                HStack(spacing: 8) {
                    ProgressView().scaleEffect(0.85)
                    Text("Loading \(displayName)…")
                        .font(.caption)
                        .foregroundStyle(theme.mutedForeground)
                        .lineLimit(1)
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.toolBackground, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            } else if let error {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 6) {
                        Image(systemName: "exclamationmark.triangle")
                            .font(.caption)
                            .foregroundStyle(.orange)
                        Text(displayName)
                            .font(.caption.weight(.medium))
                            .foregroundStyle(theme.foreground)
                            .lineLimit(1)
                        Spacer()
                        Button("Retry") { Task { await load() } }
                            .font(.caption.weight(.semibold))
                    }
                    Text(error)
                        .font(.caption2)
                        .foregroundStyle(theme.mutedForeground)
                        .lineLimit(2)
                }
                .padding(10)
                .background(theme.toolBackground, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(theme.toolBorder, lineWidth: 0.5))
            }
        }
        .task(id: "\(sessionId)::\(path)") {
            await load()
        }
        .onDisappear {
            player?.pause()
        }
        .sheet(isPresented: $showFullscreenImage) {
            if let media, let image = UIImage(data: media.data) {
                FullscreenImageSheet(title: displayName, image: image, fileURL: media.fileURL)
            }
        }
    }

    private var displayName: String {
        if !label.isEmpty { return label }
        return (path as NSString).lastPathComponent
    }

    @ViewBuilder
    private func loadedView(_ media: CachedMedia) -> some View {
        switch kind {
        case .image:
            if let uiImage = UIImage(data: media.data) {
                VStack(alignment: .leading, spacing: 6) {
                    Button {
                        showFullscreenImage = true
                    } label: {
                        Image(uiImage: uiImage)
                            .resizable()
                            .scaledToFit()
                            .frame(maxWidth: .infinity, maxHeight: 320)
                            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                            .overlay(
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .strokeBorder(theme.border, lineWidth: 0.5)
                            )
                    }
                    .buttonStyle(.plain)
                    mediaFooter(media)
                }
            } else {
                downloadCard(media)
            }
        case .video:
            VStack(alignment: .leading, spacing: 6) {
                if let player {
                    VideoPlayer(player: player)
                        .frame(maxWidth: .infinity)
                        .frame(height: 220)
                        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .strokeBorder(theme.border, lineWidth: 0.5)
                        )
                }
                mediaFooter(media)
            }
        case .downloadable, .text:
            downloadCard(media)
        }
    }

    private func mediaFooter(_ media: CachedMedia) -> some View {
        HStack(spacing: 8) {
            Text(displayName)
                .font(.caption)
                .foregroundStyle(theme.mutedForeground)
                .lineLimit(1)
                .truncationMode(.middle)
            Text(formatBytes(media.size))
                .font(.caption2.monospacedDigit())
                .foregroundStyle(theme.mutedForeground)
            Spacer()
            ShareLink(item: media.fileURL) {
                Label("Save", systemImage: "square.and.arrow.up")
                    .font(.caption.weight(.medium))
            }
            .buttonStyle(.borderless)
        }
    }

    private func downloadCard(_ media: CachedMedia) -> some View {
        HStack(spacing: 10) {
            Image(systemName: iconName)
                .font(.title3)
                .foregroundStyle(theme.textAccent)
                .frame(width: 28)
            VStack(alignment: .leading, spacing: 2) {
                Text(displayName)
                    .font(.callout.weight(.medium))
                    .foregroundStyle(theme.foreground)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text("\(media.mime) · \(formatBytes(media.size))")
                    .font(.caption2)
                    .foregroundStyle(theme.mutedForeground)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            ShareLink(item: media.fileURL) {
                Image(systemName: "arrow.down.circle.fill")
                    .font(.title3)
                    .foregroundStyle(theme.textAccent)
            }
            .accessibilityLabel("Download \(displayName)")
        }
        .padding(12)
        .background(theme.toolBackground, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(theme.toolBorder, lineWidth: 0.5)
        )
    }

    private var iconName: String {
        let ext = MediaKind.fileExtension(for: path)
        if ["zip", "tar", "gz", "tgz", "7z", "rar", "bz2", "xz"].contains(ext) {
            return "doc.zipper"
        }
        if ext == "pdf" { return "doc.richtext" }
        return "doc.fill"
    }

    private func formatBytes(_ count: UInt64) -> String {
        let formatter = ByteCountFormatter()
        formatter.countStyle = .file
        return formatter.string(fromByteCount: Int64(count))
    }

    private func load() async {
        let key = "\(sessionId)::\(path)"
        if let cached = store.mediaCache[key] {
            media = cached
            if kind == .video && player == nil {
                player = AVPlayer(url: cached.fileURL)
            }
            return
        }
        loading = true
        error = nil
        do {
            let loaded: CachedMedia
            if path.hasPrefix("/artifacts/") {
                let comps = path.split(separator: "/").map(String.init)
                guard comps.count >= 4, comps[0] == "artifacts" else {
                    throw NSError(domain: "mew.media", code: 1, userInfo: [NSLocalizedDescriptionKey: "Invalid artifact path"])
                }
                guard let daemonNodeId = store.selectedDaemonId?.nodeId else {
                    throw NSError(domain: "mew.media", code: 2, userInfo: [NSLocalizedDescriptionKey: "No connected machine"])
                }
                let result = try await store.readArtifactFile(
                    daemonNodeId: daemonNodeId,
                    sessionId: comps[1],
                    artifactId: comps[2],
                    path: comps.dropFirst(3).joined(separator: "/")
                )
                let fileURL = try MediaTempStorage.writeTempFile(data: result.data, path: path)
                loaded = CachedMedia(data: result.data, mime: result.mime, size: UInt64(result.data.count), fileURL: fileURL)
            } else {
                loaded = try await store.readMediaFile(sessionId: sessionId, path: path)
            }
            store.mediaCache[key] = loaded
            media = loaded
            if kind == .video {
                player = AVPlayer(url: loaded.fileURL)
            }
        } catch {
            self.error = error.localizedDescription
        }
        loading = false
    }
}

private struct FullscreenImageSheet: View {
    let title: String
    let image: UIImage
    let fileURL: URL
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView([.horizontal, .vertical]) {
                Image(uiImage: image)
                    .resizable()
                    .scaledToFit()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .background(Color.black.ignoresSafeArea())
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Button("Close") { dismiss() }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    ShareLink(item: fileURL) {
                        Label("Save", systemImage: "square.and.arrow.up")
                    }
                }
            }
        }
    }
}
