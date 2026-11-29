const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const selectAll = (selector, root = document) => [...root.querySelectorAll(selector)];
const show = (element, visible) => { element.hidden = !visible; };

let snapshot;
let history = [];

/* -------------------------------- appearance ------------------------------- */

function applyAppearance() {
  const { platform } = snapshot;
  const root = document.documentElement;
  root.dataset.os = platform.os;
  if (platform.mica) root.dataset.mica = "";
  if (platform.accent) root.style.setProperty("--accent", platform.accent);
  const system = matchMedia("(prefers-color-scheme: dark)");
  const setTheme = () => { root.dataset.theme = (platform.dark ?? system.matches) ? "dark" : "light"; };
  system.addEventListener("change", setTheme);
  setTheme();
}

/* ---------------------------------- hotkey --------------------------------- */

const keyNames = { ArrowUp: "Up", ArrowDown: "Down", ArrowLeft: "Left", ArrowRight: "Right", Backquote: "`", Minus: "-", Equal: "=" };

/** A key press as the accelerator the core stores: modifiers first, one key last. */
function accelerator(event) {
  if (["Control", "Shift", "Alt", "Meta", "OS"].includes(event.key)) return null;
  const code = event.code;
  const key = code.startsWith("Key") ? code.slice(3) : code.startsWith("Digit") ? code.slice(5) : keyNames[code] ?? code;
  const parts = [];
  if (event.ctrlKey) parts.push("Control");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  if (event.metaKey) parts.push("Super");
  return [...parts, key].join("+");
}

let hotkeyRefused = "";

/** Click, press the combination, done. Escape leaves it as it was. */
function hotkeyRecorder(button) {
  const render = () => {
    button.textContent = snapshot.hotkeyLabel || "Set in system settings";
    button.classList.remove("recording");
    button.disabled = snapshot.desktopOwnsHotkey || !snapshot.hotkeyLabel;
  };
  const stop = () => {
    removeEventListener("keydown", onKey, true);
    button.removeEventListener("blur", stop);
    render();
  };
  const onKey = async (event) => {
    event.preventDefault();
    event.stopPropagation();
    if (event.key === "Escape") return stop();
    const hotkey = accelerator(event);
    if (!hotkey) return;
    stop();
    try {
      await invoke("save_config", { config: { ...snapshot.config, hotkey } });
      hotkeyRefused = "";
    } catch (message) {
      hotkeyRefused = message;
    }
    await refresh();
  };
  button.addEventListener("click", () => {
    if (button.classList.contains("recording")) return stop();
    button.classList.add("recording");
    button.textContent = "Press keys…";
    addEventListener("keydown", onKey, true);
    button.addEventListener("blur", stop);
  });
  return render;
}

const renderHotkeys = [];

function renderHotkey() {
  renderHotkeys.forEach((render) => render());
  selectAll(".hotkey-label").forEach((label) => { label.textContent = snapshot.hotkeyLabel || "your shortcut"; });
  const wayland = snapshot.hotkeyProblem === "wayland";
  const note = $("wayland-note");
  if (wayland) {
    note.innerHTML = "This desktop keeps global hotkeys to itself. In your system's keyboard settings, add a custom shortcut that runs:<code></code>";
    note.querySelector("code").textContent = snapshot.toggleCommand;
  } else if (snapshot.desktopOwnsHotkey) {
    note.textContent = "Your desktop manages this shortcut. Change it in the system's keyboard settings.";
  }
  show(note, wayland || snapshot.desktopOwnsHotkey);
  show($("onboarding-hotkey"), !wayland);
  show($("onboarding-hotkey-hint"), !wayland && !snapshot.desktopOwnsHotkey);
  const problem = wayland ? `Bind a key to: ${snapshot.toggleCommand}` : hotkeyRefused || snapshot.hotkeyProblem;
  for (const id of ["hotkey-problem", "onboarding-hotkey-problem"]) {
    $(id).textContent = problem ?? "";
    show($(id), Boolean(problem) && !(wayland && id.startsWith("onboarding")));
  }
}

/* -------------------------------- onboarding ------------------------------- */

const steps = ["key", "hotkey", "trial", "done"];

function showStep(name) {
  selectAll(".step").forEach((step) => show(step, step.dataset.step === name));
  selectAll(".steps i").forEach((dot, index) => dot.classList.toggle("active", index === steps.indexOf(name)));
  if (name === "key") $("key-input").focus();
  if (name === "trial") $("trial-text").focus();
}

function setUpOnboarding() {
  $("key-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    const button = event.target.querySelector("button");
    button.disabled = true;
    button.textContent = "Checking…";
    try {
      await invoke("save_key", { key: $("key-input").value });
      await refresh();
      showStep("hotkey");
    } catch (message) {
      $("key-problem").textContent = message;
      show($("key-problem"), true);
    }
    button.disabled = false;
    button.textContent = "Continue";
  });
  selectAll("[data-next]").forEach((button) => button.addEventListener("click", () => {
    showStep(steps[steps.indexOf(button.closest(".step").dataset.step) + 1]);
  }));
  $("trial-text").addEventListener("input", () => {
    const textEntered = $("trial-text").value.trim().length > 0;
    show($("trial-success"), textEntered);
    $("trial-next").textContent = textEntered ? "Continue" : "Skip for now";
  });
  $("onboarding-finish").addEventListener("click", async () => {
    await invoke("finish_onboarding");
    await refresh();
    show($("onboarding"), false);
    show($("shell"), true);
  });
  selectAll(".tray-name").forEach((name) => {
    name.textContent = snapshot.platform.os === "windows" ? "notification area, next to the clock" : "system tray";
  });
}

/* --------------------------------- history --------------------------------- */

const PAGE_SIZE = 80;
let filter = "all";
let visibleCount = PAGE_SIZE;
const dateTime = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
const day = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });
const time = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });

/** "Oct 13 · 14:05 – 15:12" */
const timeRange = (start, end) => `${day.format(start)} · ${time.format(start)} – ${time.format(end)}`;

function duration(ms) {
  const seconds = Math.round(ms / 1000);
  const [h, m, s] = [Math.floor(seconds / 3600), Math.floor((seconds % 3600) / 60), seconds % 60];
  return h ? `${h}h ${m}m` : m ? `${m}m ${s}s` : `${s}s`;
}

function element(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

const icon = (name) => `<svg><use href="#i-${name}" /></svg>`;

function entryDetails(entry) {
  const parts = [entry.startedAt ? timeRange(entry.startedAt, entry.at) : dateTime.format(entry.at)];
  if (entry.app) parts.push(entry.app);
  if (entry.words != null) parts.push(`${entry.words} words`);
  if (entry.durationMs != null) parts.push(duration(entry.durationMs));
  return parts.join(" · ");
}

/** The copy icon turns into a check for a moment. */
function copyButton(text) {
  const button = element("button", "icon-copy");
  button.title = "Copy";
  button.innerHTML = icon("copy") + icon("check");
  let timer;
  button.addEventListener("click", async (event) => {
    event.stopPropagation();
    await invoke("copy", { text });
    button.classList.add("copied");
    clearTimeout(timer);
    timer = setTimeout(() => button.classList.remove("copied"), 1400);
  });
  return button;
}

function entryRow(entry) {
  const row = element("div", "entry");
  const body = element("div", "body");
  if (entry.title) {
    const name = element("div", `name ${entry.kind}`);
    name.innerHTML = icon(entry.kind === "meeting" ? "record" : "file");
    name.append(element("span", "", entry.title));
    body.append(name);
  }
  body.append(element("div", "text", entry.text), element("div", "meta", entryDetails(entry)));
  const deleteButton = element("button", "delete");
  deleteButton.title = "Delete";
  deleteButton.innerHTML = icon("trash");
  deleteButton.addEventListener("click", async (event) => {
    event.stopPropagation();
    await invoke("delete_entry", { id: entry.id });
    await loadHistory();
  });
  row.append(body, copyButton(entry.text), deleteButton);
  row.addEventListener("click", () => {
    if (!getSelection().toString()) openViewer(entry);
  });
  return row;
}

/* --------------------------------- viewer ---------------------------------- */

let viewedEntry;

/** In a meeting, "Speaker 1: Hello" paragraphs get the speaker as a label, said once per turn. */
function transcriptNodes(text, meeting) {
  const speakers = [];
  let last;
  return text.trim().split(/\n\s*\n/).map((paragraph) => {
    const turn = meeting && paragraph.match(/^([^\n:]{1,32}):\s+([\s\S]*)$/);
    const node = element("p");
    if (!turn) {
      last = undefined;
      node.textContent = paragraph;
      return node;
    }
    const [, speaker, speech] = turn;
    if (!speakers.includes(speaker)) speakers.push(speaker);
    if (speaker !== last) {
      const label = element("b", "", speaker);
      label.dataset.speaker = speakers.indexOf(speaker) % 5;
      node.append(label);
      node.classList.add("turn");
    }
    node.append(element("span", "", speech));
    last = speaker;
    return node;
  });
}

const fileName = (entry) => {
  const name = entry.title || `Transcription ${dateTime.format(entry.at)}`;
  return name.replace(/[\\/:*?"<>|\n]+/g, "-").trim();
};

function openViewer(entry) {
  viewedEntry = entry;
  $("viewer-title").textContent = entry.title || (entry.app ? `Dictation in ${entry.app}` : "Dictation");
  $("viewer-meta").textContent = entryDetails(entry);
  const text = $("viewer-text");
  text.replaceChildren(...transcriptNodes(entry.text, entry.kind === "meeting"));
  text.scrollTop = 0;
  $("viewer").showModal();
  text.focus();
}

async function saveViewing() {
  const entry = viewedEntry;
  const path = await window.__TAURI__.dialog.save({
    defaultPath: `${fileName(entry)}.txt`,
    filters: [{ name: "Text", extensions: ["txt"] }],
  });
  if (!path) return;
  const header = [entry.title, entryDetails(entry)].filter(Boolean).join("\n");
  try {
    await invoke("save_text", { path, text: `${header}\n\n${entry.text.trim()}\n` });
    showTemporaryLabel($("viewer-save"), "Saved", "Save as…");
  } catch (message) {
    showTemporaryLabel($("viewer-save"), "Could not save", "Save as…");
    banner(message);
  }
}

function showTemporaryLabel(button, temporaryLabel, label) {
  button.textContent = temporaryLabel;
  clearTimeout(button.timer);
  button.timer = setTimeout(() => { button.textContent = label; }, 1400);
}

function setUpViewer() {
  const viewer = $("viewer");
  viewer.addEventListener("click", (event) => { if (event.target === viewer) viewer.close(); });
  viewer.querySelector("[data-close]").addEventListener("click", () => viewer.close());
  $("viewer-save").addEventListener("click", saveViewing);
  $("viewer-copy").addEventListener("click", async () => {
    await invoke("copy", { text: viewedEntry.text });
    showTemporaryLabel($("viewer-copy"), "Copied", "Copy");
  });
  addEventListener("keydown", (event) => {
    if (!(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== "s") return;
    event.preventDefault();
    if (viewer.open) saveViewing();
  });
  // The webview's own menu offers Back, Reload and "Save as" a web page; text fields keep theirs.
  addEventListener("contextmenu", (event) => {
    if (!event.target.closest("input, textarea, .selectable")) event.preventDefault();
  });
}

function renderHistory() {
  const query = $("history-search").value.trim().toLowerCase();
  const filtered = history.filter((entry) => filter === "all" || entry.kind === filter);
  const matches = query
    ? filtered.filter((entry) => entry.text.toLowerCase().includes(query) || entry.title?.toLowerCase().includes(query))
    : filtered;
  const list = $("history-list");
  list.replaceChildren(...matches.slice(0, visibleCount).map(entryRow));
  show(list, matches.length > 0);
  show($("history-empty"), matches.length === 0);
  if (matches.length) return;
  const [title, text] = query ? [`No results for “${query}”`, "Check the spelling or try another word."]
    : filter === "meeting" ? ["No meetings", "Start one from Meeting in the sidebar."]
    : ["No transcriptions", `Press ${snapshot.hotkeyLabel || "your shortcut"} and start talking.`];
  $("history-empty").querySelector("h3").textContent = title;
  $("history-empty").querySelector("p").textContent = text;
}

async function loadHistory() {
  history = await invoke("history");
  renderHistory();
  renderUsage();
}

function setUpHistory() {
  $("history-search").addEventListener("input", () => { visibleCount = PAGE_SIZE; renderHistory(); });
  selectAll("#history-filter button").forEach((button) => button.addEventListener("click", () => {
    filter = button.dataset.filter;
    visibleCount = PAGE_SIZE;
    selectAll("#history-filter button").forEach((other) => other.classList.toggle("selected", other === button));
    renderHistory();
  }));
  const list = $("history-list");
  list.addEventListener("scroll", () => {
    if (list.scrollTop + list.clientHeight < list.scrollHeight - 400 || visibleCount >= history.length) return;
    visibleCount += PAGE_SIZE;
    renderHistory();
  });
}

/* --------------------------------- meeting --------------------------------- */

let meeting;
const wordCount = (text) => `${text.split(/\s+/).filter(Boolean).length} words`;

function renderMeetingClock() {
  if (!meeting) return;
  const ms = meeting.elapsedMs + (meeting.runningSince ? Date.now() - meeting.runningSince : 0);
  const seconds = Math.floor(ms / 1000);
  const twoDigits = (n) => String(n).padStart(2, "0");
  $("meeting-clock").textContent = `${Math.floor(seconds / 3600)}:${twoDigits(Math.floor(seconds / 60) % 60)}:${twoDigits(seconds % 60)}`;
}

function renderMeeting(next) {
  meeting = next;
  const { status } = meeting;
  const live = ["recording", "paused", "finishing"].includes(status);
  show($("meeting-idle"), status === "idle");
  show($("meeting-live"), live);
  show($("meeting-done"), status === "done");
  show($("nav-meeting-dot"), status === "recording");
  if (document.activeElement !== $("meeting-title")) $("meeting-title").value = meeting.title;
  if (live) {
    $("meeting-dot").classList.toggle("active", status === "recording");
    $("meeting-state").textContent = { recording: "Recording meeting", paused: "Paused", finishing: "Finishing…" }[status];
    const text = $("meeting-text");
    const atBottom = text.scrollTop + text.clientHeight > text.scrollHeight - 40;
    text.textContent = meeting.transcript || "Words appear here as people speak.";
    text.classList.toggle("placeholder", !meeting.transcript);
    if (atBottom) text.scrollTop = text.scrollHeight;
    $("meeting-pause").textContent = status === "paused" ? "Continue" : "Pause";
    $("meeting-pause").disabled = $("meeting-end").disabled = status === "finishing";
    $("meeting-problem").textContent = meeting.problem ?? "";
    show($("meeting-problem"), Boolean(meeting.problem));
    renderMeetingClock();
  }
  if (status === "done") {
    $("meeting-time-range").textContent = timeRange(meeting.startedAt, meeting.endedAt);
    $("meeting-transcript").textContent = meeting.transcript || "No speech was captured.";
    $("meeting-transcript").classList.toggle("placeholder", !meeting.transcript);
    $("meeting-words").textContent = wordCount(meeting.transcript);
  }
}

function setUpMeeting() {
  selectAll("[data-meeting]").forEach((button) => button.addEventListener("click", () => {
    invoke("meeting_action", { action: button.dataset.meeting });
  }));
  $("meeting-title").addEventListener("change", (event) => invoke("meeting_action", { action: "title", title: event.target.value }));
  $("meeting-title").addEventListener("keydown", (event) => { if (event.key === "Enter") event.target.blur(); });
  $("meeting-sources").textContent = snapshot.systemAudio
    ? "Your microphone and everything the computer plays, with or without headphones."
    : "Your microphone. This system has no way to record what the computer plays.";
  setInterval(renderMeetingClock, 500);
  listen("meeting", (event) => renderMeeting(event.payload));
}

/* ----------------------------------- file ---------------------------------- */

function renderFile(file) {
  show($("file-drop"), file.status === "idle");
  show($("file-working"), file.status === "working");
  show($("file-done"), file.status === "done");
  show($("file-failed"), file.status === "failed");
  if (file.status === "working") {
    $("file-name").textContent = file.name;
    $("file-stage").textContent = file.stage;
  }
  if (file.status === "done") {
    $("file-text").textContent = file.text;
    $("file-words").textContent = wordCount(file.text);
  }
  if (file.status === "failed") $("file-problem").textContent = file.message;
}

function setUpFile() {
  $("file-drop").addEventListener("click", async () => {
    const path = await window.__TAURI__.dialog.open({
      multiple: false,
      filters: [{ name: "Audio or video", extensions: ["mp3", "wav", "m4a", "flac", "ogg", "aac", "aiff", "amr", "mp4", "mov", "webm", "mkv", "opus", "wma"] }],
    });
    if (path) invoke("file_start", { path });
  });
  selectAll("[data-file]").forEach((button) => button.addEventListener("click", () => invoke("file_reset")));
  listen("file", (event) => renderFile(event.payload));
  window.__TAURI__.webview.getCurrentWebview().onDragDropEvent(({ payload }) => {
    const dropAreaVisible = !$("file-drop").hidden && !$("shell").hidden;
    $("file-drop").classList.toggle("drag-over", payload.type === "over" || payload.type === "enter");
    if (payload.type !== "drop" || !payload.paths.length) return;
    if (!dropAreaVisible) navigate("file");
    invoke("file_start", { path: payload.paths[0] });
  });
}

/* --------------------------------- settings -------------------------------- */

const languages = ["af", "sq", "ar", "az", "eu", "be", "bn", "bs", "bg", "ca", "zh", "hr", "cs", "da", "nl", "en", "et", "fi",
  "fr", "gl", "de", "el", "gu", "he", "hi", "hu", "id", "it", "ja", "kn", "kk", "ko", "lv", "lt", "mk", "ms",
  "ml", "mr", "no", "fa", "pl", "pt", "pa", "ro", "ru", "sr", "sk", "sl", "es", "sw", "sv", "tl", "ta", "te",
  "th", "tr", "uk", "ur", "vi", "cy"];
const languageNames = new Intl.DisplayNames(undefined, { type: "language" });
const languageName = (code) => {
  const name = languageNames.of(code) ?? code.toUpperCase();
  return name[0].toUpperCase() + name.slice(1);
};
languages.sort((a, b) => languageName(a).localeCompare(languageName(b)));

async function saveConfig(change) {
  snapshot.config = { ...snapshot.config, ...change };
  try {
    await invoke("save_config", { config: snapshot.config });
  } catch (message) {
    banner(message);
  }
}

function renderLanguages() {
  const hints = snapshot.config.languageHints;
  const languageButtons = hints.map((code) => {
    const languageButton = element("button", "", languageName(code));
    languageButton.title = `Remove ${languageName(code)}`;
    languageButton.insertAdjacentHTML("beforeend", icon("close"));
    languageButton.addEventListener("click", async () => {
      await saveConfig({ languageHints: hints.filter((hint) => hint !== code) });
      renderLanguages();
    });
    return languageButton;
  });
  const languageSelect = element("select");
  languageSelect.append(new Option("Add…", ""), ...languages.filter((code) => !hints.includes(code)).map((code) => new Option(languageName(code), code)));
  languageSelect.addEventListener("change", async () => {
    await saveConfig({ languageHints: [...hints, languageSelect.value] });
    renderLanguages();
  });
  $("languages").replaceChildren(...languageButtons, languageSelect);
}

function renderSettings() {
  const { config } = snapshot;
  selectAll("[data-config]").forEach((input) => {
    if (document.activeElement === input) return;
    const value = config[input.dataset.config];
    if (input.type === "checkbox") input.checked = value;
    else input.value = value;
  });
  renderLanguages();
  show($("settings-key-saved"), snapshot.hasKey && !$("settings-key").value);
  $("key-footnote").textContent = snapshot.platform.os === "windows"
    ? "Stored in Windows Credential Manager, never in a file."
    : "Stored in your system keyring, never in the settings file.";
  $("about").textContent = `Transcriptor ${snapshot.version}. Audio goes to Soniox and nowhere else.`;
}

function renderUsage() {
  const totalWords = history.reduce((sum, entry) => sum + (entry.words ?? 0), 0);
  const seconds = history.reduce((sum, entry) => sum + (entry.durationMs ?? 0), 0) / 1000;
  const startOfDay = new Date().setHours(0, 0, 0, 0);
  const number = new Intl.NumberFormat();
  const tiles = [
    [number.format(history.length), "Transcriptions"],
    [number.format(totalWords), "Words"],
    [`${Math.floor(seconds / 3600)}h ${Math.floor((seconds % 3600) / 60)}m`, "Spoken"],
    [seconds ? Math.round(totalWords / seconds * 60) : 0, "Words / min"],
    [number.format(history.filter((entry) => entry.at >= startOfDay).length), "Today"],
    // Soniox real-time list price: $0.12 per streamed hour.
    [`$${(seconds / 3600 * 0.12).toFixed(2)}`, "Soniox spend (est.)"],
  ];
  $("usage").replaceChildren(...tiles.map(([value, label]) => {
    const tile = element("div", "tile");
    tile.append(element("b", "", value), element("span", "", label));
    return tile;
  }));
}

function setUpSettings() {
  $("translate-to").append(new Option("Off", ""), ...languages.map((code) => new Option(languageName(code), code)));
  selectAll("[data-config]").forEach((input) => input.addEventListener("change", () => {
    const value = input.type === "checkbox" ? input.checked : input.type === "number" ? Math.max(0, Number(input.value) || 0) : input.value;
    saveConfig({ [input.dataset.config]: value });
  }));
  $("settings-key").addEventListener("input", () => {
    show($("settings-key-save"), $("settings-key").value.length > 0);
    show($("settings-key-saved"), snapshot.hasKey && !$("settings-key").value);
  });
  $("settings-key-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    const saveButton = $("settings-key-save");
    saveButton.disabled = true;
    saveButton.textContent = "Checking…";
    try {
      await invoke("save_key", { key: $("settings-key").value });
      $("settings-key").value = "";
      show($("settings-key-problem"), false);
      show(saveButton, false);
    } catch (message) {
      $("settings-key-problem").textContent = message;
      show($("settings-key-problem"), true);
    }
    saveButton.disabled = false;
    saveButton.textContent = "Save";
    await refresh();
  });
}

/* ---------------------------------- shell ---------------------------------- */

function navigate(view) {
  if (!$(`view-${view}`)) return;
  selectAll(".view").forEach((section) => show(section, section.id === `view-${view}`));
  selectAll("nav [data-view]").forEach((button) => button.classList.toggle("selected", button.dataset.view === view));
}

function banner(message) {
  $("banner").textContent = message;
  show($("banner"), Boolean(message));
}

function renderPhase(phase) {
  $("dictation-toggle").classList.toggle("active", phase !== "idle");
  $("dictation-toggle").disabled = phase === "finishing";
  $("dictation-toggle-label").textContent = { idle: "Start Dictation", recording: "Stop Dictation", finishing: "Finishing…" }[phase];
}

async function refresh() {
  snapshot = await invoke("snapshot");
  renderHotkey();
  renderSettings();
  renderPhase(snapshot.phase);
}

async function initialize() {
  snapshot = await invoke("snapshot");
  applyAppearance();
  renderHotkeys.push(hotkeyRecorder($("settings-hotkey")), hotkeyRecorder($("onboarding-hotkey")));
  setUpOnboarding();
  setUpHistory();
  setUpViewer();
  setUpMeeting();
  setUpFile();
  setUpSettings();
  await refresh();
  await loadHistory();
  renderMeeting(await invoke("meeting_get"));
  renderFile(await invoke("file_get"));

  selectAll("nav [data-view]").forEach((button) => button.addEventListener("click", () => navigate(button.dataset.view)));
  $("dictation-toggle").addEventListener("click", () => invoke("toggle"));
  selectAll("[data-url]").forEach((link) => link.addEventListener("click", () => window.__TAURI__.opener.openUrl(link.dataset.url)));
  selectAll("[data-copy]").forEach((button) => button.addEventListener("click", async () => {
    await invoke("copy", { text: $(button.dataset.copy).textContent });
    showTemporaryLabel(button, "Copied", "Copy");
  }));
  listen("navigate", (event) => navigate(event.payload));
  listen("history", loadHistory);
  listen("hotkey", refresh);
  listen("state", (event) => renderPhase(event.payload.phase));
  addEventListener("focus", refresh);

  if (snapshot.unreadable.length) {
    banner(`Your ${snapshot.unreadable.join(" and ")} file could not be read. It is kept as it is and will not be overwritten.`);
  }
  navigate(snapshot.view);
  const onboarding = !snapshot.config.onboarded;
  show($("onboarding"), onboarding);
  show($("shell"), !onboarding);
  if (onboarding) showStep(snapshot.hasKey ? "hotkey" : "key");
}

initialize();
