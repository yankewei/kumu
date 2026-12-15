import Foundation

public struct DiffFile: Identifiable, Sendable, Equatable {
    public let id: Int
    public let path: String
    public let isBinary: Bool
    public let hunks: [DiffHunk]
}

public struct DiffHunk: Identifiable, Sendable, Equatable {
    public let id: Int
    public let header: String
    public let lines: [DiffLine]
}

public struct DiffLine: Identifiable, Sendable, Equatable {
    public enum Kind: Sendable, Equatable {
        case context
        case add
        case delete
        case note
    }

    public let id: Int
    public let kind: Kind
    public let oldLine: Int?
    public let newLine: Int?
    public let text: String

    /// Preferred line number for review comments (new line for context/add, old line for delete).
    public var commentLineNumber: Int? {
        switch kind {
        case .add, .context: return newLine ?? oldLine
        case .delete: return oldLine
        case .note: return nil
        }
    }
}

/// Stateful unified diff parser that tracks hunk remaining counts so `+++` / `---`
/// inside patch content never break file or hunk boundaries.
public enum UnifiedDiffParser {
    public static func parse(_ rawPatch: String, fallbackPath: String? = nil) -> [DiffFile] {
        guard !rawPatch.isEmpty else { return [] }
        let rawLines = rawPatch
            .replacingOccurrences(of: "\r\n", with: "\n")
            .split(separator: "\n", omittingEmptySubsequences: false)
            .map(String.init)

        var files: [DiffFile] = []
        var currentPath: String?
        var currentOldPath: String?
        var currentBinary = false
        var currentHunks: [DiffHunk] = []

        var activeHunkHeader: String?
        var activeHunkLines: [DiffLine] = []
        var oldRemaining = 0
        var newRemaining = 0
        var oldCursor = 0
        var newCursor = 0
        var nextLineId = 0

        func flushHunk() {
            if let header = activeHunkHeader {
                currentHunks.append(DiffHunk(id: currentHunks.count, header: header, lines: activeHunkLines))
                activeHunkHeader = nil
                activeHunkLines = []
                oldRemaining = 0
                newRemaining = 0
            }
        }

        func flushFile() {
            flushHunk()
            if let path = currentPath {
                files.append(DiffFile(
                    id: files.count,
                    path: path,
                    isBinary: currentBinary,
                    hunks: currentHunks
                ))
            }
            currentPath = nil
            currentOldPath = nil
            currentBinary = false
            currentHunks = []
        }

        for line in rawLines {
            let insideHunk = activeHunkHeader != nil && (oldRemaining > 0 || newRemaining > 0)

            if insideHunk {
                if line.hasPrefix("+") {
                    activeHunkLines.append(DiffLine(
                        id: nextLineId, kind: .add, oldLine: nil, newLine: newCursor,
                        text: String(line.dropFirst())
                    ))
                    nextLineId += 1
                    newCursor += 1
                    newRemaining = max(0, newRemaining - 1)
                    continue
                } else if line.hasPrefix("-") {
                    activeHunkLines.append(DiffLine(
                        id: nextLineId, kind: .delete, oldLine: oldCursor, newLine: nil,
                        text: String(line.dropFirst())
                    ))
                    nextLineId += 1
                    oldCursor += 1
                    oldRemaining = max(0, oldRemaining - 1)
                    continue
                } else if line.hasPrefix(" ") {
                    activeHunkLines.append(DiffLine(
                        id: nextLineId, kind: .context, oldLine: oldCursor, newLine: newCursor,
                        text: String(line.dropFirst())
                    ))
                    nextLineId += 1
                    oldCursor += 1
                    newCursor += 1
                    oldRemaining = max(0, oldRemaining - 1)
                    newRemaining = max(0, newRemaining - 1)
                    continue
                } else if line.hasPrefix("\\ ") {
                    activeHunkLines.append(DiffLine(
                        id: nextLineId, kind: .note, oldLine: nil, newLine: nil, text: line
                    ))
                    nextLineId += 1
                    continue
                }
            }

            if line.hasPrefix("diff --git ") {
                flushFile()
                let parsed = parseDiffGitHeader(line)
                currentOldPath = parsed.oldPath
                currentPath = parsed.newPath ?? fallbackPath ?? "unknown"
                continue
            }

            if line.hasPrefix("rename from ") {
                currentOldPath = unquoteGitPath(String(line.dropFirst("rename from ".count)))
                continue
            }

            if line.hasPrefix("rename to ") {
                currentPath = unquoteGitPath(String(line.dropFirst("rename to ".count)))
                continue
            }

            if line.hasPrefix("Binary files ") || line == "GIT binary patch" {
                currentBinary = true
                continue
            }

            if line.hasPrefix("--- ") {
                let raw = String(line.dropFirst(4))
                if raw != "/dev/null" {
                    let cleaned = stripPrefix(unquoteGitPath(raw), prefix: "a/")
                    if currentOldPath == nil { currentOldPath = cleaned }
                }
                continue
            }

            if line.hasPrefix("+++ ") {
                let raw = String(line.dropFirst(4))
                if raw != "/dev/null" {
                    currentPath = stripPrefix(unquoteGitPath(raw), prefix: "b/")
                } else if currentPath == nil {
                    currentPath = currentOldPath ?? fallbackPath ?? "unknown"
                }
                continue
            }

            if line.hasPrefix("--- ") {
                let raw = String(line.dropFirst(4))
                if raw != "/dev/null" {
                    let cleaned = stripPrefix(unquoteGitPath(raw), prefix: "a/")
                    if currentOldPath == nil { currentOldPath = cleaned }
                }
                continue
            }

            if line.hasPrefix("+++ ") {
                let raw = String(line.dropFirst(4))
                if raw != "/dev/null" {
                    let cleaned = stripPrefix(unquoteGitPath(raw), prefix: "b/")
                    currentPath = cleaned
                } else if currentPath == nil {
                    currentPath = currentOldPath ?? fallbackPath ?? "unknown"
                }
                continue
            }

            if line.hasPrefix("@@ "), let range = parseHunkHeader(line) {
                flushHunk()
                if currentPath == nil {
                    currentPath = fallbackPath ?? "patch"
                }
                activeHunkHeader = line
                oldCursor = range.oldStart
                oldRemaining = range.oldCount
                newCursor = range.newStart
                newRemaining = range.newCount
                continue
            }

            if line.hasPrefix("\\ ") && activeHunkHeader != nil {
                activeHunkLines.append(DiffLine(
                    id: nextLineId, kind: .note, oldLine: nil, newLine: nil, text: line
                ))
                nextLineId += 1
            }
        }

        flushFile()
        return files
    }

    private struct HunkRange {
        let oldStart: Int
        let oldCount: Int
        let newStart: Int
        let newCount: Int
    }

    private static func parseHunkHeader(_ line: String) -> HunkRange? {
        guard let closing = line.range(of: " @@", range: line.index(line.startIndex, offsetBy: 3)..<line.endIndex) else {
            return nil
        }
        let body = line[line.index(line.startIndex, offsetBy: 3)..<closing.lowerBound]
        let parts = body.split(separator: " ")
        guard parts.count >= 2, parts[0].hasPrefix("-"), parts[1].hasPrefix("+") else {
            return nil
        }
        let oldPart = parseRangePart(String(parts[0].dropFirst()))
        let newPart = parseRangePart(String(parts[1].dropFirst()))
        guard let oldPart, let newPart else { return nil }
        return HunkRange(oldStart: oldPart.0, oldCount: oldPart.1, newStart: newPart.0, newCount: newPart.1)
    }

    private static func parseRangePart(_ s: String) -> (Int, Int)? {
        let pieces = s.split(separator: ",", maxSplits: 1)
        guard let start = Int(pieces[0]) else { return nil }
        let count = pieces.count > 1 ? (Int(pieces[1]) ?? 1) : 1
        return (start, count)
    }

    private static func parseDiffGitHeader(_ line: String) -> (oldPath: String?, newPath: String?) {
        let rest = String(line.dropFirst("diff --git ".count))
        if let range = rest.range(of: " \"b/") {
            let leftRaw = String(rest[..<range.lowerBound])
            let rightRaw = String(rest[rest.index(after: range.lowerBound)...])
            let left = stripPrefix(unquoteGitPath(leftRaw), prefix: "a/")
            let right = stripPrefix(unquoteGitPath(rightRaw), prefix: "b/")
            return (left, right)
        }
        if let range = rest.range(of: " b/") {
            let left = stripPrefix(unquoteGitPath(String(rest[..<range.lowerBound])), prefix: "a/")
            let right = unquoteGitPath(String(rest[range.upperBound...]))
            return (left, right)
        }
        return (nil, nil)
    }

    private static func stripPrefix(_ path: String, prefix: String) -> String {
        path.hasPrefix(prefix) ? String(path.dropFirst(prefix.count)) : path
    }

    /// Decode git C-quoted paths (e.g. `"\344\270\255\346\226\207.txt"`).
    public static func unquoteGitPath(_ raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespaces)
        guard trimmed.count >= 2, trimmed.first == "\"", trimmed.last == "\"" else {
            return trimmed
        }
        let inner = Array(trimmed.dropFirst().dropLast().utf8)
        var out: [UInt8] = []
        var i = 0
        while i < inner.count {
            if inner[i] == UInt8(ascii: "\\"), i + 1 < inner.count {
                let next = inner[i + 1]
                if next >= UInt8(ascii: "0") && next <= UInt8(ascii: "7"),
                   i + 3 < inner.count,
                   let d1 = octalDigit(inner[i + 1]),
                   let d2 = octalDigit(inner[i + 2]),
                   let d3 = octalDigit(inner[i + 3]) {
                    out.append((d1 << 6) | (d2 << 3) | d3)
                    i += 4
                    continue
                }
                switch next {
                case UInt8(ascii: "n"): out.append(UInt8(ascii: "\n"))
                case UInt8(ascii: "r"): out.append(UInt8(ascii: "\r"))
                case UInt8(ascii: "t"): out.append(UInt8(ascii: "\t"))
                case UInt8(ascii: "\""): out.append(UInt8(ascii: "\""))
                case UInt8(ascii: "\\"): out.append(UInt8(ascii: "\\"))
                default: out.append(next)
                }
                i += 2
            } else {
                out.append(inner[i])
                i += 1
            }
        }
        return String(decoding: out, as: UTF8.self)
    }

    private static func octalDigit(_ byte: UInt8) -> UInt8? {
        guard byte >= UInt8(ascii: "0") && byte <= UInt8(ascii: "7") else { return nil }
        return byte - UInt8(ascii: "0")
    }
}
