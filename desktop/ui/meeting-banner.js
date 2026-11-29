const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

const systemDark = matchMedia("(prefers-color-scheme: dark)");
let platformDark = null;

function applyTheme() {
  document.documentElement.dataset.theme = (platformDark ?? systemDark.matches) ? "dark" : "light";
}

systemDark.addEventListener("change", applyTheme);
applyTheme();

function render(meeting) {
  const title = meeting.title || meeting.source || "Meeting";
  const titleIsSource = title.trim().toLowerCase() === (meeting.source || "").trim().toLowerCase();
  $("title").textContent = title;
  $("source").textContent = titleIsSource ? "Meeting detected" : (meeting.source || "Meeting detected");
}

function applyPayload(payload) {
  const banner = $("banner");
  if (typeof payload.dark === "boolean") {
    platformDark = payload.dark;
    applyTheme();
  }
  if (payload.edge) {
    document.documentElement.dataset.edge = payload.edge;
  }
  if (payload.state === "show" || payload.state === "update") {
    render(payload.meeting);
    requestAnimationFrame(() => banner.classList.remove("hidden"));
  } else if (payload.state === "hide") {
    banner.classList.add("hidden");
  }
}

listen("meeting-banner", ({ payload }) => applyPayload(payload));
// A banner shown before this page loaded missed its event.
invoke("meeting_banner_current").then((payload) => payload && applyPayload(payload));

$("start").addEventListener("click", () => invoke("meeting_banner_start"));
$("dismiss").addEventListener("click", () => invoke("meeting_banner_dismiss"));
