use crate::app::App;
use crate::{meeting, shell};
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;
use tauri::async_runtime::{spawn, spawn_blocking};

// Automatic meeting detection for Windows and Linux.
//
// Polls active per-process audio streams every 2 s (WASAPI on Windows,
// PipeWire/PulseAudio via pactl on Linux). Only when a call app or browser
// actually has live audio does it read window titles (EnumWindows on Windows,
// EWMH via x11rb on Linux) so idle CPU usage stays near zero.

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedMeeting {
    pub id: String,
    pub source: String,
    pub title: String,
    pub is_generic_title: bool,
    pub high_confidence: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AppSnapshot {
    /// Lowercase executable stem (e.g. "chrome", "msedge", "zoom", "ms-teams", "slack").
    pub process_name: String,
    pub window_titles: Vec<String>,
    pub is_frontmost: bool,
    pub has_microphone: bool,
    pub has_output: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SystemSnapshot {
    pub apps: Vec<AppSnapshot>,
}

/* --------------------------------- matcher -------------------------------- */

const EXCLUDED_WEB_KEYWORDS: &[&str] = &[
    "chatgpt",
    "claude",
    "gemini",
    "perplexity",
    "grok",
    "notebooklm",
    "youtube",
    "spotify",
    "apple music",
    "soundcloud",
    "twitch",
    "netflix",
    "voice memos",
    "duolingo",
    "loom",
    "descript",
    "suno",
    "elevenlabs",
    "audacity",
    "soundtrap",
    "bandlab",
    "transcriptor",
    "dictation",
];

fn normalize_process_name(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

fn browser_label(process: &str) -> Option<&'static str> {
    match process {
        "chrome" | "google-chrome" | "google-chrome-stable" | "google-chrome-beta" | "google-chrome-unstable" | "chrome_proxy" => {
            Some("Google Chrome")
        }
        "msedge" | "microsoft-edge" | "microsoft-edge-stable" | "microsoft-edge-beta" => Some("Microsoft Edge"),
        "brave" | "brave-browser" => Some("Brave"),
        "firefox" | "firefox-bin" | "firefox-esr" | "firefox-developer-edition" | "firefox-nightly" => Some("Firefox"),
        "zen" | "zen-bin" | "zen-browser" => Some("Zen"),
        "arc" => Some("Arc"),
        "opera" | "opera_gx" => Some("Opera"),
        "vivaldi" | "vivaldi-bin" => Some("Vivaldi"),
        "chromium" | "chromium-browser" | "ungoogled-chromium" => Some("Chromium"),
        "floorp" => Some("Floorp"),
        "librewolf" => Some("LibreWolf"),
        "waterfox" => Some("Waterfox"),
        "comet" => Some("Comet"),
        "dia" => Some("Dia"),
        "helium" => Some("Helium"),
        _ => None,
    }
}

#[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
pub fn is_relevant_process(process: &str) -> bool {
    let p = normalize_process_name(process);
    if p == "transcriptor" {
        return false;
    }
    browser_label(&p).is_some()
        || matches!(
            p.as_str(),
            "zoom"
                | "cpthost"
                | "ms-teams"
                | "teams"
                | "teams-for-linux"
                | "slack"
                | "discord"
                | "discordptb"
                | "discordcanary"
                | "vesktop"
                | "armcord"
                | "legcord"
                | "ciscocollabhost"
                | "webex"
                | "atmgr"
                | "ptoneclk"
                | "ciscowebexstart"
                | "whatsapp"
                | "telegram"
                | "telegram-desktop"
                | "signal"
                | "signal-desktop"
                | "messenger"
                | "viber"
                | "lark"
                | "feishu"
                | "element"
                | "element-desktop"
                | "figma"
                | "figma-linux"
                | "tuple"
                | "gather"
                | "chime"
                | "ringcentral"
                | "glip"
                | "goto"
                | "g2mcomm"
                | "skype"
                | "skypeforlinux"
                | "around"
                | "tandem"
        )
}

pub struct MeetingMatcher;

impl MeetingMatcher {
    pub fn detect(snapshot: &SystemSnapshot) -> Option<DetectedMeeting> {
        let mut ordered: Vec<&AppSnapshot> = snapshot.apps.iter().collect();
        ordered.sort_by(|a, b| {
            b.has_microphone
                .cmp(&a.has_microphone)
                .then(b.is_frontmost.cmp(&a.is_frontmost))
                .then(b.has_output.cmp(&a.has_output))
                .then(a.process_name.cmp(&b.process_name))
        });

        let apps: Vec<(String, &AppSnapshot)> = ordered
            .into_iter()
            .map(|app| (normalize_process_name(&app.process_name), app))
            .filter(|(name, _)| name != "transcriptor")
            .collect();
        // A named meeting in any app beats a guess from the first browser.
        for (name, app) in &apps {
            if let Some(native) = Self::match_native(name, app) {
                return Some(native);
            }
            if let Some(web) = browser_label(name).and_then(|_| Self::match_browser(app)) {
                return Some(web);
            }
        }
        apps.iter()
            .find_map(|(name, app)| browser_label(name).and_then(|browser| Self::webrtc_fallback(browser, app)))
    }

    fn match_native(process_name: &str, app: &AppSnapshot) -> Option<DetectedMeeting> {
        let microphone_active = app.has_microphone;
        match process_name {
            "zoom" | "cpthost" => {
                const LOBBY: &[&str] = &[
                    "zoom",
                    "zoom workplace",
                    "zoom cloud meetings",
                    "settings",
                    "zoom settings",
                    "team chat",
                    "chat",
                    "meeting chat",
                    "participants",
                    "polls",
                    "home",
                    "zoom share statusbar window",
                    "",
                ];
                let titles: Vec<String> = app.window_titles.iter().map(|t| strip_leading_badge(t)).collect();
                let meeting_window = titles.iter().find(|t| {
                    let lower = t.to_lowercase();
                    lower.contains("zoom meeting") || lower.contains("zoom webinar")
                });
                let topic = titles.iter().find(|t| {
                    let lower = t.to_lowercase();
                    !LOBBY.contains(&lower.as_str()) && !lower.starts_with("zoom meeting") && !lower.starts_with("zoom webinar")
                });
                if !(microphone_active || (app.has_output && meeting_window.is_some())) {
                    return None;
                }
                let title = topic.cloned().unwrap_or_else(|| {
                    if meeting_window.is_some_and(|w| w.to_lowercase().contains("webinar")) {
                        "Zoom Webinar".into()
                    } else {
                        "Zoom Meeting".into()
                    }
                });
                Some(DetectedMeeting {
                    id: format!("zoom:{}", title.to_lowercase()),
                    source: "Zoom".into(),
                    title,
                    is_generic_title: topic.is_none(),
                    high_confidence: microphone_active || meeting_window.is_some(),
                })
            }

            "ms-teams" | "teams" | "teams-for-linux" => {
                const LOBBY: &[&str] = &[
                    "chat",
                    "activity",
                    "calendar",
                    "teams",
                    "calls",
                    "files",
                    "apps",
                    "microsoft teams",
                    "meeting compact view",
                    "meet",
                    "",
                ];
                let specific = app
                    .window_titles
                    .iter()
                    .map(|t| strip_leading_badge(t))
                    .filter_map(|t| strip_suffix(&t, &[" | Microsoft Teams", " - Microsoft Teams"]))
                    .find(|t| !LOBBY.contains(&t.to_lowercase().as_str()));
                if !(microphone_active || (app.has_output && specific.is_some())) {
                    return None;
                }
                let title = specific.clone().unwrap_or_else(|| "Microsoft Teams".into());
                Some(DetectedMeeting {
                    id: format!("teams:{}", title.to_lowercase()),
                    source: "Microsoft Teams".into(),
                    title,
                    is_generic_title: specific.is_none(),
                    high_confidence: microphone_active,
                })
            }

            "slack" => {
                let huddle_window = app.window_titles.iter().find(|t| t.to_lowercase().contains("huddle"));
                if !(microphone_active || (app.has_output && huddle_window.is_some())) {
                    return None;
                }
                let cleaned = huddle_window.map(|w| clean_slack_title(w)).filter(|s| !s.is_empty());
                let title = cleaned.clone().unwrap_or_else(|| "Slack Huddle".into());
                Some(DetectedMeeting {
                    id: format!("slack:{}", title.to_lowercase()),
                    source: "Slack Huddle".into(),
                    title,
                    is_generic_title: cleaned.is_none(),
                    high_confidence: microphone_active || huddle_window.is_some(),
                })
            }

            "discord" | "discordptb" | "discordcanary" | "vesktop" | "armcord" | "legcord" => {
                if !microphone_active {
                    return None;
                }
                let specific = app
                    .window_titles
                    .iter()
                    .map(|t| strip_leading_badge(t))
                    .filter_map(|t| strip_suffix(&t, &[" - Discord", " - Vesktop"]))
                    .find(|t| !t.is_empty() && !t.eq_ignore_ascii_case("discord") && !t.eq_ignore_ascii_case("vesktop"));
                let title = specific.clone().unwrap_or_else(|| "Discord Call".into());
                Some(DetectedMeeting {
                    id: format!("discord:{}", title.to_lowercase()),
                    source: "Discord".into(),
                    title,
                    is_generic_title: specific.is_none(),
                    high_confidence: true,
                })
            }

            "ciscocollabhost" | "webex" | "atmgr" | "ptoneclk" | "ciscowebexstart" => {
                if !microphone_active {
                    return None;
                }
                let specific = app
                    .window_titles
                    .iter()
                    .map(|t| strip_leading_badge(t))
                    .filter_map(|t| strip_suffix(&t, &[" - Webex", " | Webex"]))
                    .find(|t| !t.is_empty() && !t.eq_ignore_ascii_case("webex"));
                let title = specific.clone().unwrap_or_else(|| "Webex Meeting".into());
                Some(DetectedMeeting {
                    id: format!("webex:{}", title.to_lowercase()),
                    source: "Webex".into(),
                    title,
                    is_generic_title: specific.is_none(),
                    high_confidence: true,
                })
            }

            "whatsapp" => Self::generic_native_call(app, microphone_active, "WhatsApp", "WhatsApp Call", &["whatsapp"]),
            "telegram" | "telegram-desktop" => Self::generic_native_call(app, microphone_active, "Telegram", "Telegram Call", &["telegram"]),
            "signal" | "signal-desktop" => Self::generic_native_call(app, microphone_active, "Signal", "Signal Call", &["signal"]),
            "messenger" => Self::generic_native_call(app, microphone_active, "Messenger", "Messenger Call", &["messenger"]),
            "viber" => Self::generic_native_call(app, microphone_active, "Viber", "Viber Call", &["viber"]),
            "lark" | "feishu" => Self::generic_native_call(app, microphone_active, "Lark", "Lark Meeting", &["lark", "feishu"]),
            "element" | "element-desktop" => Self::generic_native_call(app, microphone_active, "Element", "Element Call", &["element"]),
            "figma" | "figma-linux" => Self::generic_native_call(app, microphone_active, "Figma Audio", "Figma Audio", &["figma"]),
            "tuple" => Self::generic_native_call(app, microphone_active, "Tuple", "Tuple Call", &["tuple"]),
            "gather" => Self::generic_native_call(app, microphone_active, "Gather", "Gather", &["gather"]),
            "chime" => Self::generic_native_call(app, microphone_active, "Amazon Chime", "Amazon Chime", &["amazon chime", "chime"]),
            "ringcentral" | "glip" => Self::generic_native_call(app, microphone_active, "RingCentral", "RingCentral Meeting", &["ringcentral"]),
            "goto" | "g2mcomm" => Self::generic_native_call(app, microphone_active, "GoTo Meeting", "GoTo Meeting", &["goto", "gotomeeting"]),
            "skype" | "skypeforlinux" => Self::generic_native_call(app, microphone_active, "Skype", "Skype Call", &["skype"]),
            "around" => Self::generic_native_call(app, microphone_active, "Around", "Around Call", &["around"]),
            "tandem" => Self::generic_native_call(app, microphone_active, "Tandem", "Tandem Call", &["tandem"]),
            _ => None,
        }
    }

    fn generic_native_call(
        app: &AppSnapshot,
        microphone_active: bool,
        source: &str,
        fallback_title: &str,
        lobby: &[&str],
    ) -> Option<DetectedMeeting> {
        if !microphone_active {
            return None;
        }
        let specific = app
            .window_titles
            .iter()
            .map(|t| strip_leading_badge(t))
            .find(|t| !t.is_empty() && !lobby.contains(&t.to_lowercase().as_str()));
        let title = specific.clone().unwrap_or_else(|| fallback_title.into());
        Some(DetectedMeeting {
            id: format!("{}:{}", source.to_lowercase(), title.to_lowercase()),
            source: source.into(),
            title,
            is_generic_title: specific.is_none(),
            high_confidence: true,
        })
    }

    fn match_browser(app: &AppSnapshot) -> Option<DetectedMeeting> {
        let titles: Vec<String> = app
            .window_titles
            .iter()
            .map(|t| clean_browser_title(t))
            .filter(|t| !t.is_empty())
            .collect();

        // Muted in Google Meet: the browser releases the microphone while the call
        // keeps playing. Only a Meet call title counts then, never the Meet home page.
        if !app.has_microphone {
            if !app.has_output {
                return None;
            }
            return titles
                .iter()
                .filter_map(|t| match_known_web_platform(t))
                .find(|m| m.source == "Google Meet" && m.id != "google-meet:call")
                .map(|m| DetectedMeeting { high_confidence: false, ..m });
        }

        titles.iter().find_map(|t| match_known_web_platform(t))
    }

    /// Universal WebRTC fallback: the browser both records and plays.
    fn webrtc_fallback(browser_name: &str, app: &AppSnapshot) -> Option<DetectedMeeting> {
        if !app.has_microphone || !app.has_output {
            return None;
        }
        let titles: Vec<String> = app
            .window_titles
            .iter()
            .map(|t| clean_browser_title(t))
            .filter(|t| !t.is_empty())
            .collect();
        if titles.iter().any(|t| {
            let lower = t.to_lowercase();
            EXCLUDED_WEB_KEYWORDS.iter().any(|k| lower.contains(k))
        }) {
            return None;
        }
        let (title, is_generic_title) = match titles.first() {
            Some(title) => (title.clone(), false),
            // Pure Wayland: the compositor shows no window titles.
            None => (format!("{browser_name} Meeting"), true),
        };
        Some(DetectedMeeting {
            id: format!("web:{}:{}", browser_name.to_lowercase(), title.to_lowercase()),
            source: browser_name.into(),
            title,
            is_generic_title,
            high_confidence: false,
        })
    }
}

fn match_known_web_platform(title: &str) -> Option<DetectedMeeting> {
    let lower = title.to_lowercase();

    // 1. Google Meet: "Meet – abc-defg-hij" or "Meet - Weekly Standup"
    if let Some(rest) = strip_prefix_ignore_case(title, &["meet – ", "meet - ", "meet — ", "google meet – ", "google meet - "]) {
        let trimmed = rest.trim();
        let is_code = is_google_meet_code(trimmed);
        let display = if is_code || trimmed.is_empty() { "Google Meet".to_string() } else { trimmed.to_string() };
        return Some(DetectedMeeting {
            id: format!("google-meet:{}", trimmed.to_lowercase()),
            source: "Google Meet".into(),
            title: display,
            is_generic_title: is_code || trimmed.is_empty(),
            high_confidence: true,
        });
    }
    if lower == "google meet" || lower.ends_with(" - google meet") || lower.ends_with(" | google meet") {
        let topic = strip_suffix(title, &[" - Google Meet", " | Google Meet", " – Google Meet"]).unwrap_or_default();
        let is_generic = topic.is_empty() || topic.eq_ignore_ascii_case("google meet") || is_google_meet_code(&topic);
        return Some(DetectedMeeting {
            id: format!("google-meet:{}", if is_generic { "call".into() } else { topic.to_lowercase() }),
            source: "Google Meet".into(),
            title: if is_generic { "Google Meet".into() } else { topic },
            is_generic_title: is_generic,
            high_confidence: true,
        });
    }

    // 2. Microsoft Teams (Web)
    if lower.contains("microsoft teams") {
        const LOBBY: &[&str] = &["chat", "activity", "calendar", "teams", "calls", "files", "microsoft teams", ""];
        let topic = strip_suffix(title, &[" | Microsoft Teams", " - Microsoft Teams"]).unwrap_or_default();
        let is_generic = topic.is_empty() || LOBBY.contains(&topic.to_lowercase().as_str());
        return Some(DetectedMeeting {
            id: format!("teams-web:{}", if is_generic { "call".into() } else { topic.to_lowercase() }),
            source: "Microsoft Teams".into(),
            title: if is_generic { "Microsoft Teams".into() } else { topic },
            is_generic_title: is_generic,
            high_confidence: true,
        });
    }

    // 3. Zoom (Web)
    if lower.contains("zoom meeting") || lower.contains("zoom webinar") || lower.ends_with(" - zoom") || lower.ends_with(" | zoom") {
        let topic = strip_suffix(title, &[" - Zoom", " | Zoom", " - Zoom Meeting"]).unwrap_or_default();
        let is_generic = topic.is_empty() || topic.to_lowercase().contains("zoom");
        return Some(DetectedMeeting {
            id: format!("zoom-web:{}", if is_generic { "call".into() } else { topic.to_lowercase() }),
            source: "Zoom".into(),
            title: if is_generic { "Zoom Meeting".into() } else { topic },
            is_generic_title: is_generic,
            high_confidence: true,
        });
    }

    // 4. Slack Huddle (Web)
    if lower.contains("huddle") && lower.contains("slack") {
        let cleaned = clean_slack_title(title);
        let is_generic = cleaned.is_empty();
        return Some(DetectedMeeting {
            id: format!("slack-web:{}", if is_generic { "huddle".into() } else { cleaned.to_lowercase() }),
            source: "Slack Huddle".into(),
            title: if is_generic { "Slack Huddle".into() } else { cleaned },
            is_generic_title: is_generic,
            high_confidence: true,
        });
    }

    // 5. Other known web meeting platforms
    const PLATFORMS: &[(&[&str], &str, &str)] = &[
        (&["whereby"], "Whereby", "Whereby"),
        (&["jitsi meet", "meet.jit.si"], "Jitsi Meet", "Jitsi Meet"),
        (&["discord"], "Discord", "Discord Call"),
        (&["webex"], "Webex", "Webex Meeting"),
        (&["riverside"], "Riverside", "Riverside"),
        (&["daily.co", " | daily"], "Daily", "Daily Call"),
        (&["gather.town", " | gather", " - gather"], "Gather", "Gather"),
        (&["streamyard"], "StreamYard", "StreamYard"),
        (&["cal.com", "cal video"], "Cal Video", "Cal Video"),
        (&["butter.us", " | butter", " - butter"], "Butter", "Butter"),
        (&["livestorm"], "Livestorm", "Livestorm"),
        (&["ringcentral"], "RingCentral", "RingCentral"),
        (&["gotomeeting", "goto meeting"], "GoTo Meeting", "GoTo Meeting"),
        (&["amazon chime"], "Amazon Chime", "Amazon Chime"),
        (&["livekit meet", "meet.livekit"], "LiveKit Meet", "LiveKit Meet"),
        (&["8x8 meet", "8x8.vc"], "8x8 Meet", "8x8 Meet"),
        (&["bigbluebutton"], "BigBlueButton", "BigBlueButton"),
        (&["nextcloud talk"], "Nextcloud Talk", "Nextcloud Talk"),
        (&["element call"], "Element Call", "Element Call"),
        (&["zoho meeting"], "Zoho Meeting", "Zoho Meeting"),
        (&["bluejeans"], "BlueJeans", "BlueJeans"),
        (&["whatsapp"], "WhatsApp", "WhatsApp Call"),
        (&["messenger"], "Messenger", "Messenger Call"),
        (&["telegram web"], "Telegram", "Telegram Call"),
    ];

    for (keywords, source, fallback) in PLATFORMS {
        if keywords.iter().any(|k| lower.contains(k)) {
            let topic = strip_platform_brand(title, source);
            let is_generic = topic.is_empty() || topic.eq_ignore_ascii_case(source);
            return Some(DetectedMeeting {
                id: format!(
                    "{}:{}",
                    source.to_lowercase(),
                    if is_generic { "call".into() } else { topic.to_lowercase() }
                ),
                source: (*source).into(),
                title: if is_generic { (*fallback).into() } else { topic },
                is_generic_title: is_generic,
                high_confidence: true,
            });
        }
    }

    None
}

/* ----------------------------- title cleaning ----------------------------- */

pub fn clean_browser_title(raw: &str) -> String {
    let mut s = strip_leading_badge(raw);

    const BROWSER_SUFFIXES: &[&str] = &[
        " - Google Chrome",
        " — Google Chrome",
        " – Google Chrome",
        " - Chromium",
        " - Brave",
        " — Brave",
        " - Microsoft Edge",
        " - Microsoft\u{200b} Edge",
        " — Mozilla Firefox",
        " - Mozilla Firefox",
        " - Firefox",
        " — Zen Browser",
        " - Zen Browser",
        " — Zen",
        " - Zen",
        " - Opera",
        " - Vivaldi",
        " - Arc",
        " - Floorp",
        " - LibreWolf",
        " - Waterfox",
        " - Comet",
        " - Dia",
        " - Helium",
    ];
    const MEDIA_SUFFIXES: &[&str] = &[
        " - Audio playing",
        " – Audio playing",
        " — Audio playing",
        " - Audio muted",
        " - Using microphone",
        " - Using camera",
        " - Sharing this tab",
        " - Sharing your screen",
        " - High memory usage",
        " - Memory Saver",
        " (Private Browsing)",
        " (Incognito)",
        " [InPrivate]",
    ];

    loop {
        let before = s.clone();
        // Strip Chrome/Edge profile suffix like " - Google Chrome - Work"
        for marker in [" - Google Chrome - ", " - Brave - ", " - Microsoft Edge - "] {
            if let Some(idx) = s.find(marker) {
                s = s[..idx].trim().to_string();
            }
        }
        // Strip Chrome memory badge like " - Memory usage - 142 MB"
        for marker in [" - Memory usage", " – Memory usage"] {
            if let Some(idx) = s.find(marker) {
                s = s[..idx].trim().to_string();
            }
        }
        for suffix in BROWSER_SUFFIXES.iter().chain(MEDIA_SUFFIXES.iter()) {
            if let Some(stripped) = strip_suffix(&s, &[suffix]) {
                s = stripped;
            }
        }
        if s == before {
            break;
        }
    }

    strip_leading_badge(&s)
}

fn strip_leading_badge(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for prefix in ["• ", "● ", "🔴 ", "🎙️ ", "🔊 ", "🔇 ", "🎥 "] {
        while let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
        }
    }
    if s.starts_with('(') {
        if let Some(close) = s.find(')') {
            let inside = &s[1..close];
            if !inside.is_empty() && inside.chars().all(|c| c.is_ascii_digit() || c == '+') {
                s = s[close + 1..].trim().to_string();
            }
        }
    }
    s
}

fn strip_suffix(s: &str, suffixes: &[&str]) -> Option<String> {
    let lower = s.to_lowercase();
    for suffix in suffixes {
        let suffix_lower = suffix.to_lowercase();
        if lower.ends_with(&suffix_lower) && s.len() >= suffix.len() {
            let cut = s.len() - suffix.len();
            if s.is_char_boundary(cut) {
                return Some(s[..cut].trim().to_string());
            }
        }
    }
    None
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    let lower = s.to_lowercase();
    for prefix in prefixes {
        if lower.starts_with(prefix) && s.is_char_boundary(prefix.len()) {
            return Some(&s[prefix.len()..]);
        }
    }
    None
}

fn clean_slack_title(raw: &str) -> String {
    let mut s = strip_leading_badge(raw);
    for suffix in [" - Slack", " | Slack"] {
        if let Some(stripped) = strip_suffix(&s, &[suffix]) {
            s = stripped;
        }
    }
    if let Some(rest) = strip_prefix_ignore_case(&s, &["huddle in ", "huddle with ", "huddle - ", "huddle – ", "huddle: "]) {
        s = rest.trim().to_string();
    }
    if s.eq_ignore_ascii_case("huddle") || s.eq_ignore_ascii_case("slack") {
        return String::new();
    }
    s
}

fn strip_platform_brand(title: &str, source: &str) -> String {
    let mut s = title.trim().to_string();
    for sep in [" | ", " - ", " – ", " — "] {
        let suffix = format!("{sep}{source}");
        if let Some(stripped) = strip_suffix(&s, &[&suffix]) {
            s = stripped;
        }
        let prefix = format!("{}{}", source.to_lowercase(), sep);
        if let Some(rest) = strip_prefix_ignore_case(&s, &[&prefix]) {
            s = rest.trim().to_string();
        }
    }
    let trimmed = s.trim();
    if trimmed.eq_ignore_ascii_case("cal.com") {
        return String::new();
    }
    if let Some(stripped) = strip_suffix(trimmed, &[" | Cal.com", " - Cal.com"]) {
        return stripped;
    }
    trimmed.to_string()
}

/// Google Meet codes look like "abc-defg-hij" (3-4-3 lowercase ASCII letters).
pub fn is_google_meet_code(s: &str) -> bool {
    let parts: Vec<&str> = s.trim().split('-').collect();
    parts.len() == 3
        && parts[0].len() == 3
        && parts[1].len() == 4
        && parts[2].len() == 3
        && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_lowercase()))
}

/* -------------------------------- tracker --------------------------------- */

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrackerAction {
    None,
    Show(DetectedMeeting),
    Update(DetectedMeeting),
    Hide,
}

/// Polls without a meeting before a visible banner hides (~6 s).
const HIDE_AFTER_MISSES: u32 = 3;
/// Polls without a meeting before a closed banner may come back (~30 s), so a
/// short silence or a look at another tab does not bring it back.
const FORGET_DISMISS_AFTER_MISSES: u32 = 15;

#[derive(Default)]
pub struct MeetingTracker {
    pub active: Option<DetectedMeeting>,
    pending_id: Option<String>,
    pending_polls: u32,
    dismissed: bool,
    consecutive_misses: u32,
}

impl MeetingTracker {
    pub fn step(&mut self, detected: Option<DetectedMeeting>) -> TrackerAction {
        let Some(detected) = detected else {
            self.pending_id = None;
            self.pending_polls = 0;
            if self.active.is_none() && !self.dismissed {
                return TrackerAction::None;
            }
            self.consecutive_misses += 1;
            let limit = if self.active.is_some() { HIDE_AFTER_MISSES } else { FORGET_DISMISS_AFTER_MISSES };
            if self.consecutive_misses < limit {
                return TrackerAction::None;
            }
            let was_active = self.active.take().is_some();
            self.dismissed = false;
            self.consecutive_misses = 0;
            return if was_active { TrackerAction::Hide } else { TrackerAction::None };
        };

        self.consecutive_misses = 0;
        if self.dismissed {
            return TrackerAction::None;
        }

        if let Some(current) = &self.active {
            // A low-confidence match never replaces a high-confidence title (e.g. the user switched away from the Meet tab).
            let changed = current.title != detected.title || current.source != detected.source;
            if changed && (detected.high_confidence || !current.high_confidence) {
                self.active = Some(detected.clone());
                return TrackerAction::Update(detected);
            }
            return TrackerAction::None;
        }

        if self.pending_id.as_deref() == Some(detected.id.as_str()) {
            self.pending_polls += 1;
        } else {
            self.pending_id = Some(detected.id.clone());
            self.pending_polls = 1;
        }
        let required = if detected.high_confidence { 1 } else { 2 };
        if self.pending_polls < required {
            return TrackerAction::None;
        }
        self.pending_id = None;
        self.pending_polls = 0;
        self.active = Some(detected.clone());
        TrackerAction::Show(detected)
    }

    /// Silences the current call until it ends: after the user closes the banner,
    /// and on every poll while Transcriptor records.
    pub fn dismiss(&mut self) {
        self.active = None;
        self.pending_id = None;
        self.pending_polls = 0;
        self.consecutive_misses = 0;
        self.dismissed = true;
    }
}

/* ----------------------------- runtime state ------------------------------ */

/// Dismisses the current call; hides the banner when it was showing.
fn suppress_detection(app: &Arc<App>) {
    let was_active = {
        let mut tracker = app.meeting_tracker.lock().unwrap();
        let was_active = tracker.active.is_some();
        tracker.dismiss();
        was_active
    };
    if was_active {
        shell::hide_meeting_banner(&app.handle);
    }
}

pub fn start_monitor(app: Arc<App>) {
    if !cfg!(any(target_os = "windows", target_os = "linux")) {
        return;
    }
    spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(2));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Let startup settle before first probe.
        interval.tick().await;
        loop {
            interval.tick().await;
            if !app.config().detect_meetings {
                continue;
            }
            if app.meeting.lock().unwrap().is_active() {
                suppress_detection(&app);
                continue;
            }
            let snapshot = spawn_blocking(probe_system).await.unwrap_or_default();
            // A recording may have started, or detection been turned off, during the probe.
            if !app.config().detect_meetings {
                continue;
            }
            if app.meeting.lock().unwrap().is_active() {
                suppress_detection(&app);
                continue;
            }
            let action = app.meeting_tracker.lock().unwrap().step(MeetingMatcher::detect(&snapshot));
            match action {
                TrackerAction::Show(meeting) => shell::show_meeting_banner(&app.handle, &meeting),
                TrackerAction::Update(meeting) => shell::update_meeting_banner(&app.handle, &meeting),
                TrackerAction::Hide => shell::hide_meeting_banner(&app.handle),
                TrackerAction::None => {}
            }
        }
    });
}

pub fn apply_detection_setting(app: &Arc<App>) {
    if !app.config().detect_meetings {
        *app.meeting_tracker.lock().unwrap() = MeetingTracker::default();
        shell::hide_meeting_banner(&app.handle);
    }
}

pub fn dismiss_banner(app: &Arc<App>) {
    app.meeting_tracker.lock().unwrap().dismiss();
    shell::hide_meeting_banner(&app.handle);
}

pub fn start_detected_meeting(app: &Arc<App>) {
    let title = app.meeting_tracker.lock().unwrap().active.as_ref().map(|m| m.title.clone());
    dismiss_banner(app);
    meeting::start_with_title(app, title);
    shell::show_main(app, "meeting");
}

/* ----------------------------- Windows probe ------------------------------ */

#[cfg(target_os = "windows")]
fn probe_system() -> SystemSnapshot {
    use std::collections::{HashMap, HashSet};
    use windows::core::{BOOL, Interface, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows::Win32::Media::Audio::{
        eCapture, eRender, AudioSessionStateActive, EDataFlow, IAudioSessionControl2, IAudioSessionManager2,
        IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    };

    struct ComInitialization(bool);
    impl Drop for ComInitialization {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn process_name_for_pid(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buffer = [0u16; 1024];
            let mut length = buffer.len() as u32;
            let read = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length);
            let _ = CloseHandle(handle);
            read.ok()?;
            let path = String::from_utf16_lossy(&buffer[..length as usize]);
            Some(normalize_process_name(&path))
        }
    }

    /// Every active device counts: a call on a headset that is not the Windows default too.
    fn active_pids(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> HashSet<u32> {
        let mut pids = HashSet::new();
        let Ok(devices) = (unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }) else {
            return pids;
        };
        let count = unsafe { devices.GetCount() }.unwrap_or(0);
        for index in 0..count {
            let Ok(device) = (unsafe { devices.Item(index) }) else {
                continue;
            };
            let Ok(manager) = (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) }) else {
                continue;
            };
            let Ok(sessions) = (unsafe { manager.GetSessionEnumerator() }) else {
                continue;
            };
            let count = unsafe { sessions.GetCount() }.unwrap_or(0);
            for i in 0..count {
                let Ok(control) = (unsafe { sessions.GetSession(i) }) else {
                    continue;
                };
                if unsafe { control.GetState() }.ok() != Some(AudioSessionStateActive) {
                    continue;
                }
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if let Ok(pid) = unsafe { control2.GetProcessId() } {
                    if pid != 0 {
                        pids.insert(pid);
                    }
                }
            }
        }
        pids
    }

    let self_pid = std::process::id();
    let com_initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let _com_initialization = ComInitialization(com_initialized);

    let Ok(enumerator) = (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) }) else {
        return SystemSnapshot::default();
    };

    let mut apps_by_name: HashMap<String, AppSnapshot> = HashMap::new();
    let mut pid_cache: HashMap<u32, Option<String>> = HashMap::new();

    for (pids, is_microphone) in [(active_pids(&enumerator, eCapture), true), (active_pids(&enumerator, eRender), false)] {
        for pid in pids {
            if pid == self_pid {
                continue;
            }
            let name = pid_cache.entry(pid).or_insert_with(|| process_name_for_pid(pid)).clone();
            let Some(name) = name else {
                continue;
            };
            if !is_relevant_process(&name) {
                continue;
            }
            let entry = apps_by_name.entry(name.clone()).or_insert_with(|| AppSnapshot {
                process_name: name,
                ..AppSnapshot::default()
            });
            if is_microphone {
                entry.has_microphone = true;
            } else {
                entry.has_output = true;
            }
        }
    }

    // Fast path: no relevant call app or browser has active audio.
    if apps_by_name.is_empty() {
        return SystemSnapshot::default();
    }

    struct EnumWindowsContext<'a> {
        foreground: HWND,
        self_pid: u32,
        pid_cache: &'a mut HashMap<u32, Option<String>>,
        apps_by_name: &'a mut HashMap<String, AppSnapshot>,
    }

    unsafe extern "system" fn enum_windows_callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumWindowsContext<'_>);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.self_pid {
            return BOOL(1);
        }
        let name = ctx.pid_cache.entry(pid).or_insert_with(|| process_name_for_pid(pid)).clone();
        let Some(name) = name else {
            return BOOL(1);
        };
        let Some(app) = ctx.apps_by_name.get_mut(&name) else {
            return BOOL(1);
        };
        if hwnd == ctx.foreground {
            app.is_frontmost = true;
        }
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]).trim().to_string();
            if !title.is_empty() && !app.window_titles.contains(&title) {
                if hwnd == ctx.foreground {
                    app.window_titles.insert(0, title);
                } else {
                    app.window_titles.push(title);
                }
            }
        }
        BOOL(1)
    }

    let foreground = unsafe { GetForegroundWindow() };
    let mut ctx = EnumWindowsContext {
        foreground,
        self_pid,
        pid_cache: &mut pid_cache,
        apps_by_name: &mut apps_by_name,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_windows_callback), LPARAM(&mut ctx as *mut _ as isize));
    }

    SystemSnapshot { apps: apps_by_name.into_values().collect() }
}

/* ------------------------------ Linux probe ------------------------------- */

#[derive(Clone, Debug, PartialEq, Eq)]
struct PactlStream {
    pid: Option<u32>,
    binary: String,
    corked: bool,
}

/// Parses `pactl list source-outputs` or `pactl list sink-inputs` output (both PulseAudio and PipeWire-Pulse).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_pactl_streams(output: &str) -> Vec<PactlStream> {
    let mut streams = Vec::new();
    let mut current: Option<PactlStream> = None;

    let push_current = |streams: &mut Vec<PactlStream>, current: &mut Option<PactlStream>| {
        if let Some(stream) = current.take() {
            if !stream.corked && !stream.binary.is_empty() {
                streams.push(stream);
            }
        }
    };

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if (raw_line.starts_with("Source Output #") || raw_line.starts_with("Sink Input #")) && !raw_line.starts_with(' ') {
            push_current(&mut streams, &mut current);
            current = Some(PactlStream { pid: None, binary: String::new(), corked: false });
            continue;
        }
        let Some(stream) = current.as_mut() else {
            continue;
        };
        if let Some(value) = line.strip_prefix("Corked:") {
            stream.corked = value.trim().eq_ignore_ascii_case("yes");
        } else if let Some(value) = line.strip_prefix("application.process.id =") {
            stream.pid = value.trim().trim_matches('"').parse::<u32>().ok();
        } else if let Some(value) = line.strip_prefix("application.process.binary =") {
            stream.binary = normalize_process_name(value);
        } else if let Some(value) = line.strip_prefix("application.name =") {
            if stream.binary.is_empty() {
                stream.binary = normalize_process_name(value);
            }
        }
    }
    push_current(&mut streams, &mut current);
    streams
}

#[cfg(target_os = "linux")]
fn probe_system() -> SystemSnapshot {
    use std::collections::HashMap;
    use std::process::{Command, Stdio};

    /// A sound server that does not answer within a second is killed, so detection never stalls.
    fn run_pactl(kind: &str) -> Vec<PactlStream> {
        use std::io::Read;
        use std::time::Instant;
        static PACTL_MISSING_REPORTED: std::sync::Once = std::sync::Once::new();
        let child = Command::new("pactl")
            .args(["list", kind])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(err) => {
                PACTL_MISSING_REPORTED.call_once(|| eprintln!("meeting detection off: pactl did not start ({err}); install pulseaudio-utils"));
                return Vec::new();
            }
        };
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            text
        });
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return parse_pactl_streams(&reader.join().unwrap_or_default()),
                Ok(Some(_)) | Err(_) => return Vec::new(),
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Vec::new();
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    fn process_name_for_pid(pid: u32) -> Option<String> {
        if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
            if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
                return Some(normalize_process_name(name));
            }
        }
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()
            .map(|c| normalize_process_name(&c))
            .filter(|c| !c.is_empty())
    }

    let self_pid = std::process::id();
    let mut apps_by_name: HashMap<String, AppSnapshot> = HashMap::new();

    for (streams, is_microphone) in [(run_pactl("source-outputs"), true), (run_pactl("sink-inputs"), false)] {
        for stream in streams {
            if stream.pid == Some(self_pid) {
                continue;
            }
            let name = if is_relevant_process(&stream.binary) {
                stream.binary
            } else if let Some(pid) = stream.pid {
                process_name_for_pid(pid).unwrap_or(stream.binary)
            } else {
                stream.binary
            };
            if !is_relevant_process(&name) {
                continue;
            }
            let entry = apps_by_name.entry(name.clone()).or_insert_with(|| AppSnapshot {
                process_name: name,
                ..AppSnapshot::default()
            });
            if is_microphone {
                entry.has_microphone = true;
            } else {
                entry.has_output = true;
            }
        }
    }

    if apps_by_name.is_empty() {
        return SystemSnapshot::default();
    }

    // Collect window titles over X11 / XWayland when DISPLAY is available.
    collect_x11_windows(&mut apps_by_name, self_pid, process_name_for_pid);

    SystemSnapshot { apps: apps_by_name.into_values().collect() }
}

#[cfg(target_os = "linux")]
fn collect_x11_windows(
    apps_by_name: &mut std::collections::HashMap<String, AppSnapshot>,
    self_pid: u32,
    process_name_for_pid: fn(u32) -> Option<String>,
) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

    let Ok((connection, screen_num)) = x11rb::connect(None) else {
        return;
    };
    let root = connection.setup().roots[screen_num].root;

    let intern = |name: &[u8]| connection.intern_atom(false, name).ok().and_then(|c| c.reply().ok()).map(|r| r.atom);
    let Some(net_client_list) = intern(b"_NET_CLIENT_LIST") else { return };
    let Some(net_active_window) = intern(b"_NET_ACTIVE_WINDOW") else { return };
    let Some(net_wm_name) = intern(b"_NET_WM_NAME") else { return };
    let Some(net_wm_pid) = intern(b"_NET_WM_PID") else { return };
    let Some(utf8_string) = intern(b"UTF8_STRING") else { return };

    let active_window = connection
        .get_property(false, root, net_active_window, AtomEnum::WINDOW, 0, 1)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32()?.next());

    let Ok(list_cookie) = connection.get_property(false, root, net_client_list, AtomEnum::WINDOW, 0, 1024) else {
        return;
    };
    let Ok(list_reply) = list_cookie.reply() else {
        return;
    };
    let Some(windows) = list_reply.value32() else {
        return;
    };

    for window in windows {
        let Some(pid) = connection
            .get_property(false, window, net_wm_pid, AtomEnum::CARDINAL, 0, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32()?.next())
        else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let Some(name) = process_name_for_pid(pid) else {
            continue;
        };
        let Some(app) = apps_by_name.get_mut(&name) else {
            continue;
        };

        let is_active = active_window == Some(window);
        if is_active {
            app.is_frontmost = true;
        }

        let title = connection
            .get_property(false, window, net_wm_name, utf8_string, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
            .filter(|r| !r.value.is_empty())
            .map(|r| String::from_utf8_lossy(&r.value).trim().to_string())
            .or_else(|| {
                connection.get_property(false, window, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 1024)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .filter(|r| !r.value.is_empty())
                    .map(|r| String::from_utf8_lossy(&r.value).trim().to_string())
            });

        if let Some(title) = title.filter(|t| !t.is_empty()) {
            if !app.window_titles.contains(&title) {
                if is_active {
                    app.window_titles.insert(0, title);
                } else {
                    app.window_titles.push(title);
                }
            }
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn probe_system() -> SystemSnapshot {
    SystemSnapshot::default()
}

/* ---------------------------------- tests --------------------------------- */

#[cfg(test)]
mod tests {
    use super::*;

    fn system_snapshot(apps: Vec<AppSnapshot>) -> SystemSnapshot {
        SystemSnapshot { apps }
    }

    #[test]
    fn detects_google_meet_code_and_named_meeting_on_windows_and_linux() {
        let code_call = system_snapshot(vec![AppSnapshot {
            process_name: "chrome.exe".into(),
            window_titles: vec!["Meet – abc-defg-hij - Google Chrome".into()],
            is_frontmost: true,
            has_microphone: true,
            has_output: true,
        }]);
        let meeting = MeetingMatcher::detect(&code_call).unwrap();
        assert_eq!(meeting.source, "Google Meet");
        assert_eq!(meeting.title, "Google Meet");
        assert!(meeting.is_generic_title);
        assert!(meeting.high_confidence);

        let named_call = system_snapshot(vec![AppSnapshot {
            process_name: "google-chrome".into(),
            window_titles: vec!["Meet - Q4 Product Review - Google Chrome - Work".into()],
            is_frontmost: false,
            has_microphone: true,
            has_output: true,
        }]);
        let meeting = MeetingMatcher::detect(&named_call).unwrap();
        assert_eq!(meeting.source, "Google Meet");
        assert_eq!(meeting.title, "Q4 Product Review");
        assert!(!meeting.is_generic_title);
    }

    #[test]
    fn detects_native_call_apps_on_windows_and_linux() {
        let zoom = system_snapshot(vec![AppSnapshot {
            process_name: "Zoom.exe".into(),
            window_titles: vec!["Zoom Workplace".into(), "Weekly All-Hands".into()],
            is_frontmost: true,
            has_microphone: true,
            has_output: true,
        }]);
        let meeting = MeetingMatcher::detect(&zoom).unwrap();
        assert_eq!(meeting.source, "Zoom");
        assert_eq!(meeting.title, "Weekly All-Hands");

        let teams = system_snapshot(vec![AppSnapshot {
            process_name: "ms-teams.exe".into(),
            window_titles: vec!["Sprint Planning | Microsoft Teams".into()],
            is_frontmost: false,
            has_microphone: true,
            has_output: true,
        }]);
        let meeting = MeetingMatcher::detect(&teams).unwrap();
        assert_eq!(meeting.source, "Microsoft Teams");
        assert_eq!(meeting.title, "Sprint Planning");

        let slack = system_snapshot(vec![AppSnapshot {
            process_name: "slack".into(),
            window_titles: vec!["Huddle in #engineering - Slack".into()],
            is_frontmost: false,
            has_microphone: true,
            has_output: true,
        }]);
        let meeting = MeetingMatcher::detect(&slack).unwrap();
        assert_eq!(meeting.source, "Slack Huddle");
        assert_eq!(meeting.title, "#engineering");

        let discord = system_snapshot(vec![AppSnapshot {
            process_name: "discord".into(),
            window_titles: vec!["#standup | Team - Discord".into()],
            is_frontmost: false,
            has_microphone: true,
            has_output: true,
        }]);
        let meeting = MeetingMatcher::detect(&discord).unwrap();
        assert_eq!(meeting.source, "Discord");
        assert_eq!(meeting.title, "#standup | Team");
    }

    #[test]
    fn detects_known_web_platforms_across_browsers() {
        let cases = [
            ("msedge.exe", "Weekly Retro - Whereby - Microsoft Edge", "Whereby", "Weekly Retro"),
            ("firefox", "Design Sync | Jitsi Meet — Mozilla Firefox", "Jitsi Meet", "Design Sync"),
            ("brave-browser", "Podcast Ep 12 - Riverside - Brave", "Riverside", "Podcast Ep 12"),
            ("zen-bin", "Intro Call | Cal.com — Zen Browser", "Cal Video", "Intro Call"),
        ];
        for (process_name, title, expected_source, expected_title) in cases {
            let snapshot = system_snapshot(vec![AppSnapshot {
                process_name: process_name.into(),
                window_titles: vec![title.into()],
                is_frontmost: true,
                has_microphone: true,
                has_output: true,
            }]);
            let meeting = MeetingMatcher::detect(&snapshot).unwrap();
            assert_eq!(meeting.source, expected_source);
            assert_eq!(meeting.title, expected_title);
        }
    }

    #[test]
    fn universal_webrtc_fallback_and_exclusions() {
        let custom = system_snapshot(vec![AppSnapshot {
            process_name: "chrome".into(),
            window_titles: vec!["Investor Call - AcmeMeet - Google Chrome".into()],
            is_frontmost: true,
            has_microphone: true,
            has_output: true,
        }]);
        let meeting = MeetingMatcher::detect(&custom).unwrap();
        assert_eq!(meeting.source, "Google Chrome");
        assert_eq!(meeting.title, "Investor Call - AcmeMeet");
        assert!(!meeting.high_confidence);

        for excluded in ["ChatGPT - Google Chrome", "Claude - Brave", "YouTube - Music Mix - Firefox", "Loom Recording - Microsoft Edge"] {
            let snapshot = system_snapshot(vec![AppSnapshot {
                process_name: "chrome".into(),
                window_titles: vec![excluded.into()],
                is_frontmost: true,
                has_microphone: true,
                has_output: true,
            }]);
            assert!(MeetingMatcher::detect(&snapshot).is_none(), "should exclude {excluded}");
        }
    }

    #[test]
    fn pure_wayland_browser_fallback_when_no_x11_titles() {
        let snapshot = system_snapshot(vec![AppSnapshot {
            process_name: "firefox".into(),
            window_titles: vec![],
            is_frontmost: false,
            has_microphone: true,
            has_output: true,
        }]);
        let meeting = MeetingMatcher::detect(&snapshot).unwrap();
        assert_eq!(meeting.source, "Firefox");
        assert_eq!(meeting.title, "Firefox Meeting");
        assert!(meeting.is_generic_title);
        assert!(!meeting.high_confidence);
    }

    #[test]
    fn parses_pactl_pipewire_and_pulseaudio_streams() {
        let sample = r#"
Source Output #42
	Driver: PipeWire
	Owner Module: n/a
	Client: 38
	Source: 1
	Corked: no
	Properties:
		media.name = "RecordStream"
		application.name = "Google Chrome input"
		application.process.id = "12345"
		application.process.binary = "chrome"

Source Output #43
	Driver: PipeWire
	Corked: yes
	Properties:
		application.process.id = "9999"
		application.process.binary = "discord"
"#;
        let streams = parse_pactl_streams(sample);
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].pid, Some(12345));
        assert_eq!(streams[0].binary, "chrome");
        assert!(!streams[0].corked);
    }

    #[test]
    fn tracker_debounce_update_dismiss_reset_and_suppression() {
        let mut tracker = MeetingTracker::default();
        let generic = DetectedMeeting {
            id: "google-meet:abc-defg-hij".into(),
            source: "Google Meet".into(),
            title: "Google Meet".into(),
            is_generic_title: true,
            high_confidence: true,
        };
        let named = DetectedMeeting {
            id: "google-meet:standup".into(),
            source: "Google Meet".into(),
            title: "Standup".into(),
            is_generic_title: false,
            high_confidence: true,
        };
        assert_eq!(tracker.step(Some(generic.clone())), TrackerAction::Show(generic.clone()));
        assert_eq!(tracker.step(Some(named.clone())), TrackerAction::Update(named.clone()));
        assert_eq!(tracker.step(None), TrackerAction::None);
        assert_eq!(tracker.step(None), TrackerAction::None);
        tracker.dismiss();
        assert_eq!(tracker.step(Some(named.clone())), TrackerAction::None);
        // A short silence or another tab in front does not bring a closed banner back.
        for _ in 0..FORGET_DISMISS_AFTER_MISSES - 1 {
            assert_eq!(tracker.step(None), TrackerAction::None);
        }
        assert_eq!(tracker.step(Some(named.clone())), TrackerAction::None);
        // The call ended: the next one is offered again.
        for _ in 0..FORGET_DISMISS_AFTER_MISSES {
            assert_eq!(tracker.step(None), TrackerAction::None);
        }
        assert_eq!(tracker.step(Some(named.clone())), TrackerAction::Show(named.clone()));
        // A recording silences the call it records, also after it ends.
        tracker.dismiss();
        assert_eq!(tracker.step(Some(named.clone())), TrackerAction::None);
        assert!(tracker.active.is_none());
    }

    #[test]
    fn tracker_keeps_high_confidence_title_over_later_low_confidence_match() {
        let mut tracker = MeetingTracker::default();
        let meet = DetectedMeeting {
            id: "google-meet:sync".into(),
            source: "Google Meet".into(),
            title: "Sync".into(),
            is_generic_title: false,
            high_confidence: true,
        };
        let docs = DetectedMeeting {
            id: "web:chrome:q3 plan - google docs".into(),
            source: "Google Chrome".into(),
            title: "Q3 Plan - Google Docs".into(),
            is_generic_title: false,
            high_confidence: false,
        };
        assert_eq!(tracker.step(Some(meet.clone())), TrackerAction::Show(meet.clone()));
        assert_eq!(tracker.step(Some(docs)), TrackerAction::None);
        assert_eq!(tracker.active, Some(meet));
    }

    #[test]
    fn browser_without_microphone_is_no_meeting() {
        let snapshot = system_snapshot(vec![AppSnapshot {
            process_name: "chrome".into(),
            window_titles: vec![
                "WhatsApp - Google Chrome".into(),
                "Chat | Ana Novak | Microsoft Teams - Google Chrome".into(),
                "Google Meet - Google Chrome".into(),
            ],
            is_frontmost: true,
            has_microphone: false,
            has_output: true,
        }]);
        assert_eq!(MeetingMatcher::detect(&snapshot), None);

        let muted_meet = system_snapshot(vec![AppSnapshot {
            process_name: "chrome".into(),
            window_titles: vec!["Meet – Weekly Sync - Google Chrome".into()],
            is_frontmost: true,
            has_microphone: false,
            has_output: true,
        }]);
        let meeting = MeetingMatcher::detect(&muted_meet).unwrap();
        assert_eq!(meeting.title, "Weekly Sync");
        assert!(!meeting.high_confidence);
    }

    #[test]
    fn tracker_requires_two_polls_for_low_confidence() {
        let mut tracker = MeetingTracker::default();
        let low_confidence = DetectedMeeting {
            id: "web:chrome:call".into(),
            source: "Google Chrome".into(),
            title: "Custom Call".into(),
            is_generic_title: false,
            high_confidence: false,
        };
        assert_eq!(tracker.step(Some(low_confidence.clone())), TrackerAction::None);
        assert_eq!(tracker.step(Some(low_confidence.clone())), TrackerAction::Show(low_confidence));
    }
}
