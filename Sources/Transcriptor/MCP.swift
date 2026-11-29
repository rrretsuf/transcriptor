import Foundation

// `Transcriptor mcp` lets AI agents (Claude, Codex, any MCP client) list, search and
// read the saved transcriptions: Model Context Protocol, one JSON-RPC message per line
// on stdin and stdout. Read-only, and history.json is read again on every call, so a
// meeting that just ended is already there.
@MainActor
enum MCP {
    static func serve() {
        while let line = readLine() {
            guard let message = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
                  let reply = respond(to: message, history: loadHistory),
                  let data = try? JSONSerialization.data(withJSONObject: reply) else { continue }
            FileHandle.standardOutput.write(data + Data("\n".utf8))
        }
    }

    private static func loadHistory() throws -> [HistoryEntry] {
        let store = Store()
        guard !store.load().contains("history") else { throw Failure("history.json exists but could not be read.") }
        return store.history
    }

    /// nil for notifications, which get no reply.
    static func respond(to message: [String: Any], history: () throws -> [HistoryEntry]) -> [String: Any]? {
        guard let id = message["id"] else { return nil }
        let params = message["params"] as? [String: Any] ?? [:]
        var reply: [String: Any] = ["jsonrpc": "2.0", "id": id]
        switch message["method"] as? String {
        case "initialize":
            reply["result"] = [
                "protocolVersion": params["protocolVersion"] as? String ?? "2025-06-18",
                "capabilities": ["tools": [String: Any]()],
                "serverInfo": ["name": "transcriptor", "version": version],
                "instructions": instructions,
            ] as [String: Any]
        case "ping":
            reply["result"] = [String: Any]()
        case "tools/list":
            reply["result"] = ["tools": tools]
        case "tools/call":
            let arguments = params["arguments"] as? [String: Any] ?? [:]
            do {
                let text = try callTool(params["name"] as? String, arguments, history())
                reply["result"] = ["content": [["type": "text", "text": text]]]
            } catch {
                reply["result"] = ["content": [["type": "text", "text": error.localizedDescription]],
                                   "isError": true] as [String: Any]
            }
        default:
            reply["error"] = ["code": -32601, "message": "Method not found"] as [String: Any]
        }
        return reply
    }

    private static func callTool(_ name: String?, _ arguments: [String: Any], _ history: [HistoryEntry]) throws -> String {
        switch name {
        case "list_transcripts": try listTranscripts(history, arguments)
        case "read_transcript": try readTranscript(history, arguments)
        default: throw Failure("Unknown tool \(name ?? "").")
        }
    }

    /* ---------------------------------- tools ----------------------------------- */

    private static func listTranscripts(_ history: [HistoryEntry], _ arguments: [String: Any]) throws -> String {
        let found = try find(history, arguments)
        let words = queryWords(arguments)
        let limit = min(max(integerArgument(arguments["limit"]) ?? 20, 1), 100)
        let offset = max(integerArgument(arguments["offset"]) ?? 0, 0)
        let page = found.dropFirst(offset).prefix(limit)
        guard !page.isEmpty else {
            return found.isEmpty ? "No transcriptions match." : "No more results: \(found.count) match in total."
        }
        var output = "\(found.count) match, newest first; showing \(offset + 1)–\(offset + page.count). "
            + "Times are local (\(TimeZone.current.identifier)).\n"
        for entry in page {
            output += "\n• \(entry.kind.rawValue)" + (entry.title.map { " · \($0)" } ?? "") + "\n"
            output += "  " + (["id: \(entry.id)"] + metadataFields(entry)).joined(separator: " · ") + "\n"
            output += "  \"\(excerpt(entry.text, around: words))\"\n"
        }
        if offset + page.count < found.count { output += "\nMore: call again with offset \(offset + page.count)." }
        return output
    }

    /// Every entry that passes the filters, newest first.
    static func find(_ history: [HistoryEntry], _ arguments: [String: Any]) throws -> [HistoryEntry] {
        var kind: HistoryEntry.Kind?
        if let raw = stringArgument(arguments["kind"]), raw != "all" {
            guard let parsed = HistoryEntry.Kind(rawValue: raw) else {
                throw Failure("kind is meeting, dictation or file, not \(raw).")
            }
            kind = parsed
        }
        let from = try stringArgument(arguments["from"]).map { try parseDate($0) }
        let to = try stringArgument(arguments["to"]).map { try parseDate($0, endOfDay: true) }
        let words = queryWords(arguments)
        return history
            .filter { entry in
                (kind.map { entry.kind == $0 } ?? true)
                    && (from.map { entry.start >= $0 } ?? true)
                    && (to.map { entry.start <= $0 } ?? true)
                    && words.allSatisfy(entry.mentions)
            }
            .sorted { $0.start > $1.start }
    }

    private static func queryWords(_ arguments: [String: Any]) -> [String] {
        (arguments["query"] as? String ?? "").split(whereSeparator: \.isWhitespace).map(String.init)
    }

    private static func readTranscript(_ history: [HistoryEntry], _ arguments: [String: Any]) throws -> String {
        guard let id = stringArgument(arguments["id"]) else { throw Failure("Give the id of a transcription from list_transcripts.") }
        guard let entry = history.first(where: { $0.id == id }) else { throw Failure("No transcription has the id \(id).") }
        let parts = parts(entry.text)
        let part = integerArgument(arguments["part"]) ?? 1
        guard (1...parts.count).contains(part) else { throw Failure("This transcription has \(parts.count) part(s).") }

        var header = ["# \(entry.title ?? "Dictation")", "id: \(entry.id)", "kind: \(entry.kind.rawValue)",
                      "when: \(formattedTime(entry)) (\(TimeZone.current.identifier))"]
        if let durationMs = entry.durationMs { header.append("duration: \(formattedDuration(durationMs))") }
        if let words = entry.words { header.append("words: \(words)") }
        let speakers = speakerCount(entry.text)
        if speakers > 0 { header.append("speakers: \(speakers), labelled \"Speaker N:\"") }
        if let app = entry.app { header.append("dictated into: \(app)") }
        if parts.count > 1 { header.append("part: \(part) of \(parts.count)") }

        var output = header.joined(separator: "\n") + "\n\n" + parts[part - 1].trimmingCharacters(in: .newlines)
        if part < parts.count { output += "\n\n[Part \(part) of \(parts.count). Read part \(part + 1) for the rest.]" }
        return output
    }

    /* --------------------------------- helpers ---------------------------------- */

    /// Long meetings come in parts that fit an agent's tool output, cut between paragraphs.
    static func parts(_ text: String, size: Int = 40_000) -> [Substring] {
        var parts: [Substring] = []
        var rest = text[...]
        while rest.count > size {
            let window = rest.prefix(size)
            let tail = window[window.index(window.startIndex, offsetBy: size / 2)...]
            let cut = ["\n\n", "\n", " "].lazy
                .compactMap { tail.range(of: $0, options: .backwards)?.upperBound }
                .first ?? window.endIndex
            parts.append(rest[..<cut])
            rest = rest[cut...]
        }
        return parts + [rest]
    }

    static func speakerCount(_ text: String) -> Int {
        Set(text.matches(of: /^Speaker (\d+):/.anchorsMatchLineEndings()).map(\.output.1)).count
    }

    private static func metadataFields(_ entry: HistoryEntry) -> [String] {
        var fields = [formattedTime(entry)]
        if let durationMs = entry.durationMs { fields.append(formattedDuration(durationMs)) }
        if let words = entry.words { fields.append("\(words) words") }
        let speakers = speakerCount(entry.text)
        if speakers > 0 { fields.append(speakers == 1 ? "1 speaker" : "\(speakers) speakers") }
        if let app = entry.app { fields.append("into \(app)") }
        return fields
    }

    private static func formattedTime(_ entry: HistoryEntry) -> String {
        let start = formatDate(entry.start, "EEE yyyy-MM-dd HH:mm")
        guard entry.startedAt != nil else { return start }
        let sameDay = Calendar.current.isDate(entry.start, inSameDayAs: entry.end)
        return start + "–" + formatDate(entry.end, sameDay ? "HH:mm" : "EEE yyyy-MM-dd HH:mm")
    }

    private static func formattedDuration(_ milliseconds: Double) -> String {
        let seconds = Int((milliseconds / 1000).rounded())
        if seconds < 60 { return "\(seconds) s" }
        if seconds < 3600 { return "\(seconds / 60) min \(seconds % 60) s" }
        return "\(seconds / 3600) h \(seconds % 3600 / 60) min"
    }

    private static func excerpt(_ text: String, around words: [String], length: Int = 240) -> String {
        let singleLine = text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        guard singleLine.count > length else { return singleLine }
        guard let match = words.lazy.compactMap({ singleLine.range(of: $0, options: [.caseInsensitive, .diacriticInsensitive]) }).first
        else { return singleLine.prefix(length) + "…" }
        let start = singleLine.index(match.lowerBound, offsetBy: -80, limitedBy: singleLine.startIndex) ?? singleLine.startIndex
        let end = singleLine.index(start, offsetBy: length, limitedBy: singleLine.endIndex) ?? singleLine.endIndex
        return (start > singleLine.startIndex ? "…" : "") + singleLine[start..<end] + (end < singleLine.endIndex ? "…" : "")
    }

    /// 2026-11-04, 2026-11-04T15:00 or a full ISO 8601 moment; local time unless it says otherwise.
    static func parseDate(_ text: String, endOfDay: Bool = false) throws -> Date {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        for format in ["yyyy-MM-dd'T'HH:mm:ssXXXXX", "yyyy-MM-dd'T'HH:mm:ss", "yyyy-MM-dd'T'HH:mm", "yyyy-MM-dd HH:mm"] {
            formatter.dateFormat = format
            if let date = formatter.date(from: text) { return date }
        }
        formatter.dateFormat = "yyyy-MM-dd"
        guard let day = formatter.date(from: text) else {
            throw Failure("Could not read the date \"\(text)\". Use 2026-11-04 or 2026-11-04T15:00.")
        }
        guard endOfDay, let next = Calendar.current.date(byAdding: .day, value: 1, to: day) else { return day }
        return next.addingTimeInterval(-0.001)
    }

    private static func formatDate(_ date: Date, _ format: String) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = format
        return formatter.string(from: date)
    }

    private static func stringArgument(_ value: Any?) -> String? {
        guard let string = (value as? String)?.trimmingCharacters(in: .whitespaces), !string.isEmpty else { return nil }
        return string
    }

    private static func integerArgument(_ value: Any?) -> Int? { value as? Int ?? (value as? String).flatMap { Int($0) } }

    struct Failure: LocalizedError {
        let errorDescription: String?
        init(_ message: String) { errorDescription = message }
    }

    /* -------------------------------- descriptions ------------------------------ */

    private static var version: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "dev"
    }

    private static let instructions = """
        The user's saved Transcriptor transcriptions: meetings (title, start and end time, \
        speakers labelled "Speaker N:"), dictations (with the app they were dictated into) and \
        transcribed audio or video files. Find them with list_transcripts, then read one in full \
        with read_transcript. Speaker numbers are not names; infer who is who from the text.
        """

    private static let tools: [[String: Any]] = [
        [
            "name": "list_transcripts",
            "description": """
                List and search saved transcriptions, newest first. Each result has its id, kind \
                (meeting, dictation or file), title, local date and time, duration, word count, \
                number of speakers, and an excerpt around the first match. Use read_transcript \
                with an id for the full text.
                """,
            "annotations": ["readOnlyHint": true],
            "inputSchema": [
                "type": "object",
                "properties": [
                    "query": ["type": "string",
                              "description": "Words that must all appear in the title, text or app. Case and accents are ignored."],
                    "kind": ["type": "string", "enum": ["meeting", "dictation", "file"],
                             "description": "Only this kind. Leave out for all."],
                    "from": ["type": "string",
                             "description": "Started on or after this local day or moment: 2026-11-04 or 2026-11-04T15:00."],
                    "to": ["type": "string",
                           "description": "Started on or before this local day or moment; a day counts until its end."],
                    "limit": ["type": "integer", "description": "Results per page, default 20, at most 100."],
                    "offset": ["type": "integer", "description": "Results to skip, for the next page."],
                ] as [String: Any],
            ] as [String: Any],
        ],
        [
            "name": "read_transcript",
            "description": """
                Read one transcription in full with its details: title, kind, local date and time, \
                duration, word count, speakers, the app it was dictated into. Long meetings come \
                in parts of about 40,000 characters; the end of each part says how to read the next.
                """,
            "annotations": ["readOnlyHint": true],
            "inputSchema": [
                "type": "object",
                "properties": [
                    "id": ["type": "string", "description": "The id from list_transcripts."],
                    "part": ["type": "integer", "description": "Which part of a long transcription, default 1."],
                ] as [String: Any],
                "required": ["id"],
            ] as [String: Any],
        ],
    ]
}

extension HistoryEntry {
    var start: Date { Date(timeIntervalSince1970: (startedAt ?? at) / 1000) }
    var end: Date { Date(timeIntervalSince1970: at / 1000) }

    func mentions(_ word: String) -> Bool {
        [title, app, text].contains { $0?.range(of: word, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
    }
}
