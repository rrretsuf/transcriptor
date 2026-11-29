const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const MAX_TEXT_WIDTH = 410;
const barProfile = [0.45, 0.75, 1, 0.75, 0.45];
const bars = [...$("bars").children];

function setText(final, partial) {
  $("final").textContent = final;
  $("partial").textContent = partial;
  const width = final || partial ? $("line").offsetWidth : 0;
  $("text").style.width = `${Math.min(width, MAX_TEXT_WIDTH)}px`;
  $("text").classList.toggle("clipped", width > MAX_TEXT_WIDTH);
}

function setLevel(rms) {
  const amplitude = Math.min(1, rms * 9);
  bars.forEach((bar, index) => { bar.style.height = `${5 + amplitude * 21 * barProfile[index]}px`; });
}

listen("indicator", ({ payload }) => {
  const indicator = $("indicator");
  switch (payload.state) {
    case "recording":
      indicator.className = "";
      setText("", "");
      setLevel(0);
      break;
    case "transcript":
      setText(payload.final, payload.partial);
      break;
    case "level":
      setLevel(payload.level);
      break;
    case "finishing":
      indicator.className = "finishing";
      bars.forEach((bar) => { bar.style.height = ""; });
      break;
    case "fail":
      indicator.className = "fail";
      setText(payload.message, "");
      break;
    case "idle":
    case "hidden":
      indicator.classList.add("hidden");
      break;
  }
});
