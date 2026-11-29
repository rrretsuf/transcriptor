import AppKit
import Combine
import AVFoundation
import Foundation
import ServiceManagement

// Global so other types (NotchIndicator, tests) can use them without inheriting
// the AppState actor isolation.
enum Phase { case idle, recording, finishing }

@MainActor
final class AppState: ObservableObject {
    static let cancelHotkey = "Option+X"
    /// A hold shorter than this was a tap: the dictation keeps going hands-free.
    static let minimumHoldSeconds = 0.3

    @Published private(set) var state = Phase.idle
    @Published private(set) var detectedMeeting: DetectedMeeting?

    let store = Store()
    let hotkeys = Hotkeys()
    let indicator = NotchIndicator()
    let tapMonitor = ModifierTapMonitor()
    let files: FileTranscription
    let meeting: Meeting
    let meetingDetector = MeetingDetector()
    let meetingBanner = MeetingBanner()
    private let mic = MicCapture()
    private var session: Session?
    private var target: String?         // the app being dictated into, kept with the entry
    private var starting = false
    private var apiKey: String? // lazily read from Keychain on first dictation
    private var holdBegan: Double?      // uptime of the hold key press that started this dictation
    private var globeKeyWarned = false

    var config: Config { store.config }

    private var subscriptions: [AnyCancellable] = []

    init() {
        files = FileTranscription(store: store)
        meeting = Meeting(store: store)
        // Views read settings, history and the meeting's status through AppState.
        subscriptions = [
            store.objectWillChange.sink { [weak self] in self?.objectWillChange.send() },
            meeting.$status.sink { [weak self] status in
                guard let self else { return }
                if status == .recording || status == .paused || status == .finishing {
                    self.detectedMeeting = nil
                    self.meetingDetector.suppressNow()
                    self.meetingBanner.hide()
                }
                self.objectWillChange.send()
            },
        ]
        wireMeetingDetection()
    }

    func clearCachedAPIKey() { apiKey = nil }

    /// Provided by the tray label view; agent apps must activate before a window can come forward.
    var openSettings: (() -> Void)?
    var openWindow: ((String) -> Void)?

    private func wireMeetingDetection() {
        meetingDetector.isSuppressed = { [weak self] in
            self?.meeting.isActive ?? false
        }
        meetingDetector.onShow = { [weak self] detected in
            guard let self else { return }
            self.detectedMeeting = detected
            self.meetingBanner.show(detected)
        }
        meetingDetector.onUpdate = { [weak self] detected in
            guard let self else { return }
            self.detectedMeeting = detected
            self.meetingBanner.update(detected)
        }
        meetingDetector.onHide = { [weak self] in
            guard let self else { return }
            self.detectedMeeting = nil
            self.meetingBanner.hide()
        }
        meetingBanner.onStart = { [weak self] detected in
            self?.startDetectedMeeting(detected)
        }
        meetingBanner.onDismiss = { [weak self] in
            guard let self else { return }
            self.detectedMeeting = nil
            self.meetingDetector.dismissCurrent()
        }
    }

    func applyMeetingDetection() {
        // Detection needs to know which app holds the microphone: macOS 14.2 and later.
        if #available(macOS 14.2, *), config.detectMeetings {
            meetingBanner.install()
            meetingDetector.start()
        } else {
            meetingDetector.stop()
            detectedMeeting = nil
            meetingBanner.hide()
        }
    }

    /// Starts meeting transcription with the detected meeting's title pre-filled
    /// (and still editable in the Meeting window).
    func startDetectedMeeting(_ detected: DetectedMeeting) {
        detectedMeeting = nil
        meetingDetector.suppressNow()
        meetingBanner.hide()
        if !meeting.isActive {
            if meeting.status == .done { meeting.reset() }
            // A title typed before the call wins over the detected one.
            meeting.start(title: meeting.title.isEmpty ? detected.title : nil)
        }
        NSApp.activate(ignoringOtherApps: true)
        openWindow?("meeting")
    }

    func showSettings() {
        NSApp.activate(ignoringOtherApps: true)
        if let openSettings { openSettings() } else { NSApp.sendAction(Selector(("showSettingsWindow:")), to: nil, from: nil) }
    }

    func showOnboarding() {
        NSApp.activate(ignoringOtherApps: true)
        openWindow?("onboarding")
    }

    func finishOnboarding() {
        var next = config
        next.onboarded = true
        store.stage(next)
        store.flushConfig()
    }

    /// Indicator minus / plus: fold the indicator down to the notch's height, remembered.
    func setNotchMinimized(_ minimized: Bool) {
        var next = config
        next.notchMinimized = minimized
        store.stage(next)
        indicator.setMinimized(minimized)
    }

    // Reapplied on every launch: a reinstall by build.sh can drop the login item.
    func applyLaunchAtLogin() {
        let app = SMAppService.mainApp
        if config.launchAtLogin, app.status != .enabled { try? app.register() }
        if !config.launchAtLogin, app.status == .enabled { try? app.unregister() }
    }

    /* ---------------------------------- hotkeys --------------------------------- */

    /// False when another app already owns the combination.
    @discardableResult
    func registerHotkey() -> Bool {
        hotkeys.unregisterAll()
        if state != .idle { registerCancelKeys() }
        applyTapMonitor()
        if Hotkeys.parseTap(config.hotkey) != nil || Hotkeys.isHold(config.hotkey) { return true }
        return hotkeys.register(config.hotkey) { [weak self] in self?.toggle() }
    }

    /// Launch and Settings have no place to show a taken hotkey; the welcome window does.
    func registerHotkeyOrNotify() {
        if !registerHotkey() {
            notify("Hotkey unavailable", "\(config.hotkey) is already taken by another app.")
        }
    }

    /// While a new hotkey is being recorded; registerHotkey() resumes.
    func suspendHotkey() {
        hotkeys.unregisterAll()
        tapMonitor.stop()
    }

    // tap:<modifier>:<count> and Fn need a CGEvent watcher; Carbon cannot express them.
    private func applyTapMonitor() {
        let wanted = Hotkeys.parseTap(config.hotkey)
        let hold = Hotkeys.isHold(config.hotkey)
        guard wanted != nil || hold else { return tapMonitor.stop() }
        // An event tap opened without Accessibility makes macOS ask for Input
        // Monitoring instead. The welcome window registers again once it is granted.
        guard Permission.accessibility.granted else {
            if config.onboarded {
                notify("Hotkey needs Accessibility",
                       "Allow Transcriptor under Privacy › Accessibility, then start it again.")
            }
            return tapMonitor.stop()
        }
        tapMonitor.onTap = { [weak self] modifier, count in
            guard let wanted, modifier == wanted.modifier, count >= wanted.count else { return false }
            self?.toggle()
            return true
        }
        if hold { warnIfGlobeKeyActs() }
        tapMonitor.onHold = { [weak self] modifier, event in
            guard hold, modifier == self?.config.hotkey else { return }
            self?.handleHold(event)
        }
        tapMonitor.start()
    }

    /// macOS also acts on a lone fn press (emoji, input source, dictation) unless
    /// "Press 🌐 key to" is set to Do Nothing (AppleFnUsageType 0).
    private func warnIfGlobeKeyActs() {
        guard !globeKeyWarned else { return }
        let usage = CFPreferencesCopyAppValue("AppleFnUsageType" as CFString, "com.apple.HIToolbox" as CFString) as? Int
        guard usage != 0 else { return }
        globeKeyWarned = true
        notify("fn also has a macOS action",
               "In System Settings › Keyboard, set \"Press 🌐 key to\" to Do Nothing.")
    }

    /// Hold to talk, release to paste. A short tap keeps listening until the next
    /// press. A key pressed while holding was a shortcut (fn+arrow), not a dictation.
    private func handleHold(_ event: ModifierTapMonitor.HoldEvent) {
        let now = ProcessInfo.processInfo.systemUptime
        switch event {
        case .pressed:
            if state == .recording { return stop() }
            guard state == .idle else { return }
            holdBegan = now
            toggle()
        case .released:
            guard let began = holdBegan else { return }
            holdBegan = nil
            if now - began >= Self.minimumHoldSeconds { stop() }
        case .interrupted:
            guard holdBegan != nil else { return }
            holdBegan = nil
            cancel()
        }
    }

    /// Escape cancels any phase; Option+X only while recording, so it never swallows typing otherwise.
    private func registerCancelKeys() {
        _ = hotkeys.register("Escape") { [weak self] in self?.cancel() }
        if state == .recording { _ = hotkeys.register(Self.cancelHotkey) { [weak self] in self?.cancel() } }
    }

    private func unregisterCancelKeys() {
        hotkeys.unregister("Escape")
        hotkeys.unregister(Self.cancelHotkey)
    }

    /* --------------------------------- sessions --------------------------------- */

    func toggle() {
        if state == .recording { return stop() }
        guard state == .idle, !starting else { return }
        beginSession()
    }

    /// Preload everything a session needs so the hotkey only has to start it.
    func prepare() {
        Task.detached(priority: .utility) { [weak self] in
            let key = Keychain.get(Keychain.Account.soniox)
            await MainActor.run { self?.apiKey = key }
        }
        // Mic capture is deliberately not preloaded here: the engine only runs
        // during a dictation, so the audio device stays free while idle.
        SonioxClient.preconnect()
    }

    private func beginSession() {
        if apiKey?.isEmpty ?? true { apiKey = Keychain.get(Keychain.Account.soniox) }
        guard let apiKey, !apiKey.isEmpty else {
            if config.onboarded {
                notify("Transcriptor", "Add your Soniox API key in Settings first.")
                showSettings()
            } else {
                showOnboarding()
            }
            return
        }
        // The indicator opens on this very frame; mic and socket catch up behind it.
        starting = true
        state = .recording
        target = NSWorkspace.shared.frontmostApplication?.localizedName
        indicator.show(minimized: config.notchMinimized)
        Task {
            defer { starting = false }
            if AVCaptureDevice.authorizationStatus(for: .audio) != .authorized {
                guard await AVCaptureDevice.requestAccess(for: .audio) else {
                    state = .idle
                    indicator.showError("Microphone access is off")
                    notify("Microphone blocked", "Allow microphone access in System Settings › Privacy.")
                    return
                }
            }
            var config = self.config
            if config.cursorContext { config.precedingText = await Cursor.precedingText() }
            guard state == .recording else { return } // cancelled while asking
            let session = Session(mic: mic)
            session.onTranscript = { [weak self] final, partial in
                self?.indicator.update(final: final, partial: partial)
            }
            session.onLevel = { [weak self] rms in self?.indicator.setLevel(rms) }
            session.onAutostop = { [weak self] in self?.stop() }
            session.onResult = { [weak self] text, ms in self?.handleResult(text: text, durationMs: ms) }
            session.onError = { [weak self] message, text, ms in
                self?.handleError(message: message, text: text, durationMs: ms)
            }
            do {
                try session.start(config: config, apiKey: apiKey)
                self.session = session
                registerCancelKeys()
            } catch {
                state = .idle
                indicator.showError("Microphone unavailable")
                notify("Could not start dictation", error.localizedDescription)
            }
        }
    }

    func stop() {
        guard state == .recording else { return }
        guard let session else { return cancel() } // stopped before the mic was up
        hotkeys.unregister(Self.cancelHotkey)
        state = .finishing
        indicator.showFinishing()
        session.stop()
    }

    func cancel() {
        guard state != .idle else { return }
        unregisterCancelKeys()
        session?.cancel()
        session = nil
        state = .idle
        indicator.hide()
    }

    /* --------------------------------- results ---------------------------------- */

    func handleResult(text: String, durationMs: Double) {
        guard state != .idle else { return }
        unregisterCancelKeys()
        session = nil
        state = .idle
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return indicator.showError("No speech detected") }
        indicator.hide()
        recordAndPaste(trimmed, durationMs: durationMs)
    }

    /// Paste first: the history write is disk I/O the user shouldn't wait on.
    private func recordAndPaste(_ text: String, durationMs: Double) {
        Paste.pasteAtCursor(text, autoPaste: config.autoPaste, restoreClipboard: config.restoreClipboard)
        do {
            try store.recordTranscript(text, durationMs: durationMs, app: target)
        } catch {
            notify("History could not be saved", "Your transcription is still available on the clipboard.")
        }
    }

    /// Network or Soniox failure. Whatever was already transcribed is not lost:
    /// it is pasted like a normal result. The indicator carries the message; a
    /// banner only appears when there is nothing to paste.
    func handleError(message: String, text: String, durationMs: Double) {
        guard state != .idle else { return }
        unregisterCancelKeys()
        session = nil
        state = .idle
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            indicator.showError(message)
            notify("Transcription failed", message)
        } else {
            indicator.showError("Connection lost — partial text pasted")
            recordAndPaste(trimmed, durationMs: durationMs)
        }
    }
}
