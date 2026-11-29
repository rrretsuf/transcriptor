import Combine
import Foundation

// A live meeting: the microphone plus everything the Mac plays, transcribed
// until End. Each stretch between Pause and Continue is its own Soniox session,
// so a pause sends no audio at all and the socket never idles out. The
// finished transcript lands in history under its name, with start and end time.
@MainActor
final class Meeting: ObservableObject {
    enum Status { case idle, recording, paused, finishing, done }

    @Published private(set) var status = Status.idle
    @Published var title = ""
    @Published private(set) var startedAt: Date?
    @Published private(set) var endedAt: Date?
    private var savedID: String?
    @Published private(set) var errorMessage: String?
    @Published private(set) var closedSegmentsText = ""
    @Published private(set) var openSegmentText = ""   // partial words included
    @Published private var closedSegmentsDuration = 0.0 // seconds
    @Published private(set) var segmentStart: Date?

    private let store: Store
    private var session: Session?
    private var pendingSessionCount = 0 // sessions still waiting for their final words

    init(store: Store) { self.store = store }

    var transcript: String { Self.joinParagraphs(closedSegmentsText, openSegmentText) }
    var isActive: Bool { status == .recording || status == .paused || status == .finishing }

    func elapsed(at now: Date) -> TimeInterval {
        closedSegmentsDuration + (segmentStart.map { now.timeIntervalSince($0) } ?? 0)
    }

    func start(title initialTitle: String? = nil) {
        guard !isActive else { return }
        if let initialTitle {
            let trimmed = initialTitle.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty { title = trimmed }
        }
        closedSegmentsText = ""
        openSegmentText = ""
        errorMessage = nil
        closedSegmentsDuration = 0
        savedID = nil
        startedAt = .now
        startSegment()
    }

    func togglePause() {
        switch status {
        case .recording:
            stopSegment()
            status = .paused
        case .paused:
            startSegment()
        default: break
        }
    }

    func end() {
        guard status == .recording || status == .paused else { return }
        stopSegment()
        status = .finishing
        if pendingSessionCount == 0 { saveTranscript() }
    }

    func reset() {
        guard !isActive else { return }
        status = .idle
        title = ""
        closedSegmentsText = ""
        openSegmentText = ""
    }

    /// Renaming after the end updates the saved entry too.
    func commitTitle() {
        guard let savedID else { return }
        store.retitle(savedID, displayTitle)
    }

    private var displayTitle: String {
        let name = title.trimmingCharacters(in: .whitespacesAndNewlines)
        return name.isEmpty ? "Untitled meeting" : name
    }

    private func startSegment() {
        guard let apiKey = Keychain.get(Keychain.Account.soniox), !apiKey.isEmpty else {
            errorMessage = "Add your Soniox API key in Settings first."
            status = .paused
            return
        }
        var config = store.config
        config.silenceStopMs = 0 // meetings have long silences; only End stops them
        config.labelSpeakers = true
        // A fresh capture per segment: the previous one may still be finishing,
        // and its teardown must not stop this one's microphone.
        let session = Session(mic: MicCapture(systemAudio: SystemAudio()))
        session.onTranscript = { [weak self] final, partial in
            self?.openSegmentText = Session.collapse(final + " " + partial)
        }
        session.onResult = { [weak self, weak session] text, _ in self?.segmentDidFinish(session, text: text) }
        session.onError = { [weak self, weak session] message, text, _ in
            self?.segmentDidFinish(session, text: text, error: message)
        }
        do {
            try session.start(config: config, apiKey: apiKey)
        } catch {
            errorMessage = error.localizedDescription
            status = .paused
            return
        }
        self.session = session
        pendingSessionCount += 1
        errorMessage = nil
        segmentStart = .now
        status = .recording
    }

    /// Stops listening now; the segment's last words arrive in `segmentDidFinish`.
    private func stopSegment() {
        if let segmentStart { closedSegmentsDuration += Date.now.timeIntervalSince(segmentStart) }
        segmentStart = nil
        session?.stop()
    }

    private func segmentDidFinish(_ finished: Session?, text segment: String, error: String? = nil) {
        pendingSessionCount -= 1
        closedSegmentsText = Self.joinParagraphs(closedSegmentsText, segment)
        let isCurrentSession = finished === session
        if isCurrentSession {
            session = nil
            openSegmentText = ""
        }
        if status == .finishing, pendingSessionCount == 0 { return saveTranscript() }
        // A dropped connection mid-meeting reconnects on its own; a failed one waits for the user.
        guard isCurrentSession, status == .recording, let error else { return }
        if let segmentStart { closedSegmentsDuration += Date.now.timeIntervalSince(segmentStart) }
        segmentStart = nil
        if segment.isEmpty {
            errorMessage = error
            status = .paused
        } else {
            startSegment()
        }
    }

    private func saveTranscript() {
        status = .done
        endedAt = .now
        let finalTranscript = transcript
        guard !finalTranscript.isEmpty else { return }
        savedID = try? store.recordTranscript(finalTranscript, durationMs: (closedSegmentsDuration * 1000).rounded(),
                                              title: displayTitle, startedAt: startedAt)
    }

    /// Every segment opens with its own "Speaker N:", so each starts a paragraph.
    private static func joinParagraphs(_ a: String, _ b: String) -> String {
        a.isEmpty ? b : b.isEmpty ? a : a + "\n\n" + b
    }
}
