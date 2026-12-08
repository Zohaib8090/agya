// agya console: shows the sessions agya holds, live, and sends what you type to them.
"use strict";

const $ = (id) => document.getElementById(id);
const KEYS = {
  esc: "\x1b", tab: "\t", up: "\x1b[A", down: "\x1b[B", right: "\x1b[C", left: "\x1b[D",
  ctrlc: "\x03", enter: "\r",
};

let current = null;      // id of the session on screen
let source = null;       // its EventSource
let size = { cols: 100, rows: 30 };
let sessions = [];
let accounts = [];
let convs = null;
let sending = Promise.resolve();

const term = new Terminal({
  cursorBlink: true,
  scrollback: 5000,
  fontFamily: '"Plex Mono", ui-monospace, Menlo, Consolas, monospace',
  fontSize: 14,
  lineHeight: 1.15,
  theme: {
    background: "#0b0b0d", foreground: "#e6e3de", cursor: "#ff8a4c", cursorAccent: "#0b0b0d",
    selectionBackground: "#3a2a20",
    black: "#1c1c20", red: "#ff6b6b", green: "#5fd39a", yellow: "#f2c94c", blue: "#7fa7ff",
    magenta: "#d59cff", cyan: "#6fd6e0", white: "#e6e3de",
    brightBlack: "#5d5a55", brightRed: "#ff9090", brightGreen: "#8ae6b8", brightYellow: "#f7dc85",
    brightBlue: "#a9c4ff", brightMagenta: "#e5bfff", brightCyan: "#9fe7ee", brightWhite: "#ffffff",
  },
});
term.open($("term"));
term.onData((data) => send(data));
document.fonts.ready.then(() => fit(true));

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function toast(text) {
  const t = $("toast");
  t.textContent = text;
  t.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => (t.hidden = true), 4000);
}

async function api(path, options = {}) {
  const response = await fetch(path, { credentials: "same-origin", ...options });
  if (response.status === 401) {
    $("locked").hidden = false;
    throw new Error("locked");
  }
  const body = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(body.error || response.statusText);
  return body;
}

// Keys go out one after another, in order.
function send(text) {
  if (!current) return;
  const id = current;
  const bytes = new TextEncoder().encode(text);
  sending = sending.then(() =>
    api("/api/input?id=" + encodeURIComponent(id), { method: "POST", headers: { "X-Agya": "1" }, body: bytes })
      .catch((e) => toast("Could not send: " + e.message)));
}

// The session has one size (the terminal's); scale the font so all of it fits.
function fit(force) {
  const wrap = $("termWrap");
  const style = getComputedStyle(wrap);
  const width = wrap.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
  const height = wrap.clientHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom);
  const byWidth = width / (size.cols * 0.6);
  const byHeight = height / (size.rows * 1.15 * 1.2);
  const fontSize = Math.max(8, Math.min(15, Math.floor(Math.min(byWidth, byHeight) * 2) / 2));
  if (force || term.options.fontSize !== fontSize) term.options.fontSize = fontSize;
  if (term.cols !== size.cols || term.rows !== size.rows) term.resize(size.cols, size.rows);
}
new ResizeObserver(() => fit()).observe($("termWrap"));

function decode(base64) {
  const text = atob(base64);
  const bytes = new Uint8Array(text.length);
  for (let i = 0; i < text.length; i++) bytes[i] = text.charCodeAt(i);
  return bytes;
}

// "acc07" -> "07"; other names -> first two letters.
function badge(name) {
  const digits = name.match(/\d+$/);
  return digits ? digits[0].slice(-2).padStart(2, "0") : name.slice(0, 2).toUpperCase();
}

function folderName(path) {
  const parts = path.split("/").filter(Boolean);
  return parts.length ? parts[parts.length - 1] : "/";
}

function duration(seconds) {
  seconds = Math.max(0, Math.floor(seconds));
  if (seconds < 60) return seconds + "s";
  const m = Math.floor(seconds / 60);
  if (m < 60) return m + "m";
  const h = Math.floor(m / 60);
  if (h < 24) return h + "h " + String(m % 60).padStart(2, "0") + "m";
  return Math.floor(h / 24) + "d " + (h % 24) + "h";
}

// Saved times are UTC, either ISO or "YYYY-MM-DD HH:MM".
function utcTime(text) {
  if (!text) return NaN;
  return Date.parse(text.includes("T") ? text : text.replace(" ", "T") + "Z");
}

function setState(text, state) {
  const pill = $("wState");
  pill.textContent = text;
  pill.dataset.state = state;
}

function watch(id) {
  if (source) source.close();
  current = id;
  term.reset();
  $("ended").hidden = true;
  showHead();
  setState("Connecting", "idle");
  source = new EventSource("/api/stream?id=" + encodeURIComponent(id));
  source.addEventListener("s", (e) => {
    const [cols, rows] = e.data.split(" ").map(Number);
    size = { cols, rows };
    fit();
  });
  source.addEventListener("o", (e) => {
    setState("Live", "live");
    term.write(decode(e.data));
  });
  source.addEventListener("end", () => {
    source.close();
    $("ended").hidden = false;
    setState("Ended", "warn");
    refresh();
  });
  source.onerror = () => {
    if (source.readyState === EventSource.CLOSED) setState("Disconnected", "bad");
  };
  showSessions();
  closeMenu();
  term.focus();
}

function showHead() {
  const live = sessions.find((s) => s.id === current);
  $("wBadge").textContent = live ? badge(live.account) : "–";
  $("wBadge").className = "badge" + (live ? " live" : "");
  $("wAccount").textContent = live ? live.account : current ? "Session" : "No session open";
  $("wDir").textContent = live ? live.dir : "";
  $("wUptime").textContent = live ? duration(Date.now() / 1000 - live.started) : "";
}

function showSessions() {
  const list = $("sessions");
  list.replaceChildren();
  $("countSessions").textContent = sessions.length;
  $("statLive").textContent = sessions.length;
  if (!sessions.length) list.append(el("div", "none", "Nothing running right now."));
  for (const s of sessions) {
    const row = el("button", "row" + (s.id === current ? " active" : ""));
    const name = el("span", "name", s.account);
    name.append(el("small", "", folderName(s.dir)));
    row.append(el("span", "badge live", badge(s.account)), name, el("span", "side", duration(Date.now() / 1000 - s.started)));
    row.append(el("span", "meta", s.dir));
    row.onclick = () => watch(s.id);
    list.append(row);
  }
  $("empty").hidden = !!current;
}

function accountState(a) {
  if (a.busy) return ["In use", "busy"];
  if (a.status === "ready") return ["Ready", "ok"];
  if (a.status === "quota used up") return ["Used up", "warn"];
  if (a.status === "sign-in needed") return ["Sign in", "bad"];
  return ["Not checked", "idle"];
}

function showAccounts() {
  const list = $("accounts");
  list.replaceChildren();
  $("countAccounts").textContent = accounts.length;
  $("statAll").textContent = accounts.length;
  $("statReady").textContent = accounts.filter((a) => a.status === "ready").length;
  const best = accounts.filter((a) => a.left != null).sort((a, b) => b.left - a.left)[0];
  $("statBest").textContent = best ? best.name + " " + Math.round(best.left * 100) + "%" : "–";
  if (!accounts.length) list.append(el("div", "none", "No accounts yet. Add one with agya add."));
  for (const a of accounts) {
    const live = sessions.find((s) => s.account === a.name);
    const row = el("div", "row" + (live ? " clickable" : ""));
    const [label, state] = accountState(a);
    const name = el("span", "name", a.name + (a.preferred ? " ★" : ""));
    if (a.note) name.append(el("small", "", a.note));
    const pill = el("span", "pill", label);
    pill.dataset.state = state;
    row.append(el("span", "badge", badge(a.name)), name, pill);
    const quota = el("div", "quota");
    if (a.left != null) {
      const pct = Math.round(a.left * 100);
      const track = el("span", "track");
      const bar = el("i");
      bar.style.width = pct + "%";
      bar.dataset.level = pct < 15 ? "low" : pct < 40 ? "mid" : "high";
      track.append(bar);
      quota.append(track, el("span", "pct", pct + "%"));
    }
    const reset = utcTime(a.resets);
    let when = a.left == null ? "Quota not checked yet" : "";
    if (!isNaN(reset)) {
      const left = reset / 1000 - Date.now() / 1000;
      when = left > 0 ? "Resets in " + duration(left) : "Reset time passed, check again";
    }
    if (when) quota.append(el("span", "when", when));
    row.append(quota);
    if (live) {
      row.title = "Show its live session";
      row.onclick = () => watch(live.id);
    }
    list.append(row);
  }
  const pick = $("newAccount");
  const keep = pick.value;
  pick.replaceChildren(...accounts.map((a) => new Option(a.name + (a.busy ? " (in use)" : ""), a.name)));
  if (keep) pick.value = keep;
}

function showConvs() {
  const list = $("convs");
  if (!convs) return;
  const words = $("filter").value.trim().toLowerCase();
  const shown = convs.filter((c) => !words || (c.title + " " + c.id).toLowerCase().includes(words));
  list.replaceChildren();
  if (!shown.length) list.append(el("div", "none", convs.length ? "No conversation matches." : "No saved conversations yet."));
  for (const c of shown.slice(0, 60)) {
    const card = el("div", "conv");
    card.append(el("div", "title", c.title || "Untitled conversation"), el("div", "meta", c.modified + " · " + c.id.slice(0, 8) + " · " + c.size));
    const go = el("div", "go");
    const pick = el("select");
    pick.setAttribute("aria-label", "Account to continue on");
    pick.append(...accounts.map((a) => new Option(a.name, a.name)));
    const ready = accounts.filter((a) => a.status === "ready" && !a.busy).sort((a, b) => (b.left || 0) - (a.left || 0))[0];
    if (ready) pick.value = ready.name;
    const button = el("button", "btn small", "Continue");
    button.onclick = () => openWindow(pick.value, c.id);
    go.append(pick, button);
    card.append(go);
    list.append(card);
  }
}

async function loadConversations() {
  if (convs) return showConvs();
  $("convs").replaceChildren(el("div", "none", "Loading conversations…"));
  try {
    convs = await api("/api/conversations");
    showConvs();
  } catch (e) {
    $("convs").replaceChildren(el("div", "none", "Could not load them: " + e.message));
  }
}

async function refresh() {
  try {
    const state = await api("/api/state");
    $("link").dataset.state = "on";
    $("link").lastElementChild.textContent = "Connected";
    sessions = state.sessions;
    accounts = state.accounts;
    showSessions();
    showAccounts();
    showHead();
    if (!current && sessions.length) watch(sessions[0].id);
  } catch (e) {
    $("link").dataset.state = "off";
    $("link").lastElementChild.textContent = "Offline";
  }
}

async function openWindow(account, conversation) {
  if (!account) return;
  try {
    await api("/api/open", {
      method: "POST",
      headers: { "X-Agya": "1", "Content-Type": "application/json" },
      body: JSON.stringify({ account, conversation: conversation || "" }),
    });
    toast("Opening " + account + " in a new terminal window. It appears here in a moment.");
    setTimeout(refresh, 1500);
  } catch (e) {
    toast(e.message);
  }
}

// Tabs in the rail.
document.querySelectorAll(".tab").forEach((tab) =>
  tab.addEventListener("click", () => {
    document.querySelectorAll(".tab").forEach((t) => {
      t.setAttribute("aria-selected", String(t === tab));
      $(t.dataset.panel).hidden = t !== tab;
    });
    if (tab.id === "tabHistory") loadConversations();
  }));
$("filter").addEventListener("input", showConvs);

// Message box: Enter sends, Shift+Enter makes a new line.
const text = $("text");
text.addEventListener("input", () => {
  text.style.height = "auto";
  text.style.height = Math.min(text.scrollHeight, 160) + "px";
});
text.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    $("say").requestSubmit();
  }
});
$("say").addEventListener("submit", (e) => {
  e.preventDefault();
  const value = text.value;
  if (!value) return;
  if (!current) return toast("Open a session first.");
  // Several lines go as one paste, so AGY does not send each line on its own.
  send(value.includes("\n") ? "\x1b[200~" + value + "\x1b[201~" : value);
  setTimeout(() => send("\r"), 60);
  text.value = "";
  text.style.height = "auto";
});
document.querySelectorAll("[data-key]").forEach((b) =>
  b.addEventListener("click", () => send(KEYS[b.dataset.key])));

function closeMenu() { $("app").classList.remove("open"); }
$("menu").onclick = () => $("app").classList.toggle("open");
$("scrim").onclick = closeMenu;
$("openNew").onclick = () => openWindow($("newAccount").value, "");

// Install as an app.
let installPrompt = null;
window.addEventListener("beforeinstallprompt", (e) => {
  e.preventDefault();
  installPrompt = e;
  $("install").hidden = false;
});
$("install").onclick = async () => {
  if (!installPrompt) return;
  installPrompt.prompt();
  await installPrompt.userChoice;
  installPrompt = null;
  $("install").hidden = true;
};
if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js").catch(() => {});

refresh();
setInterval(refresh, 3000);
