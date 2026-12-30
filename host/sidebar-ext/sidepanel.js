const logEl = document.getElementById("log");
const scopeEl = document.getElementById("scope");
const levelEl = document.getElementById("level");
const manualEl = document.getElementById("manual");
const clearEl = document.getElementById("clear");

const FEED_BASE = "http://127.0.0.1:9445";
const MAX_DOM_ENTRIES = 500;
const MANUAL_OPS = new Set([
  "human_click",
  "input_change",
  "key_press",
  "mouse_move",
  "mouse_over",
  "scroll",
  "tab_open",
  "tab_switch",
  "tab_close",
]);

let lastSeq = 0;
let currentSessionId = "";
let events = [];

function escapeHtml(s) {
  return String(s)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
}

function formatTs(ev) {
  const ms = ev.ts_ms || (ev.ts || 0) * 1000;
  const d = new Date(ms);
  const base = d.toTimeString().slice(0, 8);
  const milli = String(d.getMilliseconds()).padStart(3, "0");
  return `${base}.${milli}`;
}

function formatLine(ev, level) {
  const ts = formatTs(ev);
  const op = ev.op || "?";
  const scope = ev.scope || "general";
  const findings = ev.scanner_findings || 0;
  const preview = ev.preview || "";
  const sha = (ev.payload_sha256 || "").slice(0, 12);

  let html = `<span class="ts">[${ts}]</span> <span class="scope">${escapeHtml(scope)}</span> <span class="op">${escapeHtml(op)}</span>`;
  if (level === "minimal") {
    if (preview) html += ` ${escapeHtml(preview.slice(0, 72))}`;
  } else if (level === "standard") {
    if (findings) html += ` <span class="warn">[findings=${findings}]</span>`;
    if (preview) html += `\n  ${escapeHtml(preview.slice(0, 180))}`;
  } else {
    html += ` <span class="${findings ? "warn" : "ts"}">[seq=${ev.seq || 0} findings=${findings} sha=${sha}]</span>`;
    if (preview) html += `\n  ${escapeHtml(preview)}`;
  }
  return html;
}

function matchesFilter(ev) {
  if (manualEl && manualEl.checked && !MANUAL_OPS.has(ev.op)) {
    return false;
  }
  return true;
}

function makeEntryNode(ev, level) {
  const div = document.createElement("div");
  div.className = "entry";
  div.innerHTML = formatLine(ev, level);
  return div;
}

function appendIncremental(newEvents) {
  if (!newEvents.length) return;
  const lvl = levelEl.value;
  const atBottom = logEl.scrollTop + logEl.clientHeight >= logEl.scrollHeight - 24;
  const frag = document.createDocumentFragment();
  for (const ev of newEvents) {
    if (matchesFilter(ev)) {
      frag.appendChild(makeEntryNode(ev, lvl));
    }
  }
  logEl.appendChild(frag);
  while (logEl.children.length > MAX_DOM_ENTRIES) {
    logEl.removeChild(logEl.firstChild);
  }
  if (atBottom) {
    logEl.scrollTop = logEl.scrollHeight;
  }
}

function rerenderAll() {
  const lvl = levelEl.value;
  const atBottom = logEl.scrollTop + logEl.clientHeight >= logEl.scrollHeight - 24;
  logEl.innerHTML = "";
  const frag = document.createDocumentFragment();
  const visible = events.filter(matchesFilter).slice(-MAX_DOM_ENTRIES);
  for (const ev of visible) {
    frag.appendChild(makeEntryNode(ev, lvl));
  }
  logEl.appendChild(frag);
  if (atBottom) {
    logEl.scrollTop = logEl.scrollHeight;
  }
}

async function poll() {
  try {
    const scope = encodeURIComponent(scopeEl.value || "all");
    const r = await fetch(`${FEED_BASE}/events?scope=${scope}&after_seq=${lastSeq}`, { cache: "no-store" });
    if (!r.ok) return;
    const sid = r.headers.get("X-Session-Id") || "";
    if (sid && currentSessionId && sid !== currentSessionId) {
      events = [];
      lastSeq = 0;
      logEl.innerHTML = "";
    }
    if (sid) currentSessionId = sid;
    const text = await r.text();
    if (!text.trim()) return;
    const fresh = [];
    for (const line of text.split("\n")) {
      if (!line.trim()) continue;
      try {
        const ev = JSON.parse(line);
        if (typeof ev.seq === "number" && ev.seq > lastSeq) {
          lastSeq = ev.seq;
        } else if (typeof ev.seq !== "number") {
          lastSeq += 1;
        }
        fresh.push(ev);
      } catch {}
    }
    if (fresh.length) {
      events.push(...fresh);
      if (events.length > MAX_DOM_ENTRIES * 2) {
        events = events.slice(-MAX_DOM_ENTRIES);
      }
      appendIncremental(fresh);
    }
  } catch {}
}

scopeEl.addEventListener("change", () => {
  events = [];
  lastSeq = 0;
  logEl.innerHTML = "";
  poll();
});
levelEl.addEventListener("change", rerenderAll);
manualEl.addEventListener("change", rerenderAll);
clearEl.addEventListener("click", () => {
  events = [];
  logEl.innerHTML = "";
});

poll();
setInterval(poll, 300);
