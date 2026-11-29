import Foundation

struct Config: Codable, Equatable {
    var apiKey = ""
    var model = "stt-rt-v6"
    var languageHints = ["en"]
    var context = ""
    var cursorContext = true
    var translateTo = ""
    var hotkey = "Option+Space"
    var autoPaste = true
    var restoreClipboard = false
    var silenceStopMs = 0.0
    var launchAtLogin = true
    var saveHistory = true
    var notchMinimized = false
    var detectMeetings = true
    var onboarded = false

    // Per session, never saved.
    var precedingText = ""
    var labelSpeakers = false

    static let defaults = Config()

    /// Context terms, separated by commas or lines.
    var terms: [String] {
        context.split(whereSeparator: { $0 == "," || $0 == "\n" })
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
    }

    // apiKey lives in the Keychain, never in config.json.
    enum CodingKeys: String, CodingKey {
        case model, languageHints, context, cursorContext, translateTo
        case hotkey, autoPaste, restoreClipboard, silenceStopMs, launchAtLogin, saveHistory, notchMinimized, detectMeetings, onboarded
    }

    init() {}

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let defaults = Config.defaults
        model = try container.decodeIfPresent(String.self, forKey: .model) ?? defaults.model
        languageHints = try container.decodeIfPresent([String].self, forKey: .languageHints) ?? defaults.languageHints
        context = try container.decodeIfPresent(String.self, forKey: .context) ?? defaults.context
        cursorContext = try container.decodeIfPresent(Bool.self, forKey: .cursorContext) ?? defaults.cursorContext
        translateTo = try container.decodeIfPresent(String.self, forKey: .translateTo) ?? defaults.translateTo
        hotkey = try container.decodeIfPresent(String.self, forKey: .hotkey) ?? defaults.hotkey
        autoPaste = try container.decodeIfPresent(Bool.self, forKey: .autoPaste) ?? defaults.autoPaste
        restoreClipboard = try container.decodeIfPresent(Bool.self, forKey: .restoreClipboard) ?? defaults.restoreClipboard
        silenceStopMs = try container.decodeIfPresent(Double.self, forKey: .silenceStopMs) ?? defaults.silenceStopMs
        launchAtLogin = try container.decodeIfPresent(Bool.self, forKey: .launchAtLogin) ?? defaults.launchAtLogin
        saveHistory = try container.decodeIfPresent(Bool.self, forKey: .saveHistory) ?? defaults.saveHistory
        notchMinimized = try container.decodeIfPresent(Bool.self, forKey: .notchMinimized) ?? defaults.notchMinimized
        detectMeetings = try container.decodeIfPresent(Bool.self, forKey: .detectMeetings) ?? defaults.detectMeetings
        onboarded = try container.decodeIfPresent(Bool.self, forKey: .onboarded) ?? defaults.onboarded
    }
}
