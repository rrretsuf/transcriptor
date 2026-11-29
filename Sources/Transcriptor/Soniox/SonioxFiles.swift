import AVFoundation
import Foundation

// Soniox async API: upload a file, wait for its transcript, delete both after.
// Video and unusual containers are reduced to their audio track first, so a
// one-hour screen recording uploads a few megabytes instead of gigabytes.
enum SonioxFiles {
    enum Stage { case preparing, uploading, transcribing }

    struct Failure: LocalizedError {
        let errorDescription: String?
        init(_ message: String) { errorDescription = message }
    }

    static let model = "stt-async-v6"
    private static let baseURL = URL(string: "https://api.soniox.com/v1/")!
    private static let uploadableExtensions: Set<String> = ["mp3", "wav", "m4a", "flac", "ogg", "aac", "aiff", "aif", "amr"]

    @concurrent
    static func transcribe(_ url: URL, apiKey: String, config: Config,
                           stage: @MainActor (Stage) -> Void) async throws -> (text: String, durationMs: Double?) {
        let asset = AVURLAsset(url: url)
        let seconds = try? await asset.load(.duration).seconds
        var uploadURL = url
        if !uploadableExtensions.contains(url.pathExtension.lowercased()) {
            await stage(.preparing)
            uploadURL = try await extractAudio(asset)
        }
        defer { if uploadURL != url { try? FileManager.default.removeItem(at: uploadURL) } }

        var fileID: String?, jobID: String?
        defer { deleteRemoteData(fileID: fileID, jobID: jobID, apiKey: apiKey) }
        await stage(.uploading)
        fileID = try await uploadFile(uploadURL, apiKey: apiKey)
        await stage(.transcribing)
        let job = NewJob(model: model, file_id: fileID!,
                         language_hints: config.languageHints.isEmpty ? nil : config.languageHints,
                         context: .init(terms: config.terms))
        jobID = try await requestJSON(Job.self, "transcriptions", apiKey: apiKey, method: "POST",
                               json: try JSONEncoder().encode(job)).id
        while true {
            try await Task.sleep(for: .seconds(1))
            let job = try await requestJSON(Job.self, "transcriptions/\(jobID!)", apiKey: apiKey)
            if job.status == "completed" { break }
            if job.status == "error" { throw Failure(job.error_message ?? "Soniox could not transcribe this file") }
        }
        let text = try await requestJSON(Transcript.self, "transcriptions/\(jobID!)/transcript", apiKey: apiKey).labeledText
        return (text, seconds.map { ($0 * 1000).rounded() })
    }

    private static func extractAudio(_ asset: AVURLAsset) async throws -> URL {
        guard try await !asset.loadTracks(withMediaType: .audio).isEmpty else { throw Failure("This file has no audio") }
        guard let export = AVAssetExportSession(asset: asset, presetName: AVAssetExportPresetAppleM4A) else {
            throw Failure("This file's audio cannot be read")
        }
        let exportURL = FileManager.default.temporaryDirectory.appending(component: "\(UUID().uuidString).m4a")
        try await export.export(to: exportURL, as: .m4a)
        return exportURL
    }

    /// Whether Soniox accepts the key; nil when Soniox cannot be reached.
    static func accepts(apiKey: String) async -> Bool? {
        var request = request("models", apiKey: apiKey, method: "GET")
        request.timeoutInterval = 10
        guard let (_, response) = try? await URLSession.shared.data(for: request),
              let code = (response as? HTTPURLResponse)?.statusCode else { return nil }
        if (200..<300).contains(code) { return true }
        return code == 401 || code == 403 ? false : nil
    }

    private static func uploadFile(_ file: URL, apiKey: String) async throws -> String {
        let boundary = UUID().uuidString
        var body = Data(("--\(boundary)\r\n"
            + "Content-Disposition: form-data; name=\"file\"; filename=\"audio.\(file.pathExtension)\"\r\n"
            + "Content-Type: application/octet-stream\r\n\r\n").utf8)
        body.append(try Data(contentsOf: file, options: .mappedIfSafe))
        body.append(Data("\r\n--\(boundary)--\r\n".utf8))
        var request = request("files", apiKey: apiKey, method: "POST")
        request.setValue("multipart/form-data; boundary=\(boundary)", forHTTPHeaderField: "Content-Type")
        let (data, response) = try await URLSession.shared.upload(for: request, from: body)
        return try decode(Job.self, data, response).id
    }

    private static func requestJSON<T: Decodable>(_ type: T.Type, _ path: String, apiKey: String,
                                           method: String = "GET", json: Data? = nil) async throws -> T {
        var request = request(path, apiKey: apiKey, method: method)
        if let json {
            request.httpBody = json
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        let (data, response) = try await URLSession.shared.data(for: request)
        return try decode(type, data, response)
    }

    private static func request(_ path: String, apiKey: String, method: String) -> URLRequest {
        var request = URLRequest(url: baseURL.appending(path: path))
        request.httpMethod = method
        request.setValue("Bearer \(apiKey)", forHTTPHeaderField: "Authorization")
        return request
    }

    private static func decode<T: Decodable>(_ type: T.Type, _ data: Data, _ response: URLResponse) throws -> T {
        let code = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(code) else {
            let message = (try? JSONDecoder().decode(Job.self, from: data))?.message
            throw Failure(code == 401 ? "Your Soniox key was rejected" : message ?? "Soniox error \(code)")
        }
        return try JSONDecoder().decode(type, from: data)
    }

    /// Soniox keeps files for 30 days unless told otherwise; nothing of the user's should remain.
    private static func deleteRemoteData(fileID: String?, jobID: String?, apiKey: String) {
        Task {
            if let jobID { _ = try? await URLSession.shared.data(for: request("transcriptions/\(jobID)", apiKey: apiKey, method: "DELETE")) }
            if let fileID { _ = try? await URLSession.shared.data(for: request("files/\(fileID)", apiKey: apiKey, method: "DELETE")) }
        }
    }

    private struct Job: Decodable {
        var id = ""
        var status: String?
        var error_message: String?
        var message: String?

        enum CodingKeys: CodingKey { case id, status, error_message, message }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            id = try container.decodeIfPresent(String.self, forKey: .id) ?? ""
            status = try container.decodeIfPresent(String.self, forKey: .status)
            error_message = try container.decodeIfPresent(String.self, forKey: .error_message)
            message = try container.decodeIfPresent(String.self, forKey: .message)
        }
    }

    private struct NewJob: Encodable {
        let model: String
        let file_id: String
        let language_hints: [String]?
        let context: SonioxClient.ConfigMessage.Context?
        var enable_speaker_diarization = true
    }

    private struct Transcript: Decodable {
        struct Token: Decodable { let text: String; let speaker: String? }
        let text: String
        let tokens: [Token]

        /// Speaker labels only once a second voice is heard.
        var labeledText: String {
            guard Set(tokens.compactMap(\.speaker)).count > 1 else {
                return text.trimmingCharacters(in: .whitespacesAndNewlines)
            }
            var labeled = "", last: String?
            for token in tokens { labeled += SonioxClient.speakerLabel(token.speaker, after: &last) + token.text }
            return Session.collapse(labeled)
        }
    }
}

/// One file at a time, from drop to transcript; the result also lands in history.
@MainActor
final class FileTranscription: ObservableObject {
    enum Status: Equatable {
        case idle
        case processing(SonioxFiles.Stage)
        case done(String)
        case failed(String)
    }

    @Published private(set) var status = Status.idle
    @Published private(set) var fileName = ""
    private let store: Store
    private var task: Task<Void, Never>?

    init(store: Store) { self.store = store }

    func start(_ url: URL) {
        guard let apiKey = Keychain.get(Keychain.Account.soniox), !apiKey.isEmpty else {
            status = .failed("Add your Soniox API key in Settings first.")
            return
        }
        fileName = url.lastPathComponent
        status = .processing(.uploading)
        let config = store.config
        task = Task {
            do {
                let result = try await SonioxFiles.transcribe(url, apiKey: apiKey, config: config) { [weak self] in
                    self?.status = .processing($0)
                }
                guard !Task.isCancelled else { return }
                guard !result.text.isEmpty else { return status = .failed("No speech found in this file.") }
                status = .done(result.text)
                try? store.recordTranscript(result.text, durationMs: result.durationMs, title: fileName, kind: .file)
            } catch {
                guard !Task.isCancelled else { return }
                status = .failed(error.localizedDescription)
            }
        }
    }

    func reset() {
        task?.cancel()
        task = nil
        status = .idle
    }
}
