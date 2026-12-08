// agya web: shows the sessions agya holds, live, and sends what you type to them.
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
let sending = Promise.resolve();

const term = new Terminal({
  cursorBlink: true,
  convertEol: false,
  scrollback: 5000,
  fontFamily: '"JetBrains Mono", "Fira Code", "Cascadia Code", ui-monospace, monospace',
  fontSize: 14,
  theme: {
    background: "#0d1117", foreground: "#e6e9ef", cursor: "#7aa2ff", selectionBackground: "#2a3550",
    black: "#1b1f27", red: "#f87171", green: "#4ade80", yellow: "#fbbf24", blue: "#7aa2ff",
    magenta: "#b58cff", cyan: "#67e8f9", white: "#e6e9ef",
    brightBlack: "#5b6478", brightRed: "#fca5a5", brightGreen: "#86efac", brightYellow: "#fde68a",
    brightBlue: "#a5c0ff", brightMagenta: "#d3b8ff", brightCyan: "#a5f3fc", brightWhite: "#ffffff",
  },
});
term.open($("term"));
term.onData((data) => send(data));

function toast(text) {
  const t = $("toast");
  t.textContent = text;
  t.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => (t.hidden = true), 3500);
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

// Make the session's whole screen fit the space we have.
function fit() {
  const wrap = $("termWrap");
  const width = wrap.clientWidth - 16;
  const height = wrap.clientHeight - 16;
  const byWidth = width / (size.cols * 0.602);
  const byHeight = height / (size.rows * 1.2);
  const fontSize = Math.max(8, Math.min(16, Math.floor(Math.min(byWidth, byHeight) * 2) / 2));
  if (term.options.fontSize !== fontSize) term.options.fontSize = fontSize;
  if (term.cols !== size.cols || term.rows !== size.rows) term.resize(size.cols, size.rows);
}
new ResizeObserver(fit).observe($("termWrap"));

function decode(base64) {
  const text = atob(base64);
  const bytes = new Uint8Array(text.length);
  for (let i = 0; i < text.length; i++) bytes[i] = text.charCodeAt(i);
  return bytes;
}

function watch(id) {
  if (source) source.close();
  current = id;
  term.reset();
  $("ended").hidden = true;
  const live = sessions.find((s) => s.id === id);
  $("tAccount").textContent = live ? live.account : id;
  $("tDir").textContent = live ? live.dir : "";
  setState("connecting…", "");
  source = new EventSource("/api/stream?id=" + encodeURIComponent(id));
  source.addEventListener("s", (e) => {
    const [cols, rows] = e.data.split(" ").map(Number);
    size = { cols, rows };
    fit();
  });
  source.addEventListener("o", (e) => {
    setState("● live", "live");
    term.write(decode(e.data));
  });
  source.addEventListener("end", () => {
    source.close();
    $("ended").hidden = false;
    setState("ended", "");
    refresh();
  });
  source.onerror = () => {
    if (source.readyState === EventSource.CLOSED) setState("disconnected", "");
  };
  showSessions();
  closeMenu();
  term.focus();
}

function setState(text, kind) {
  const s = $("tState");
  s.textContent = text;
  s.className = "badge " + kind;
}

function ago(seconds) {
  const s = Math.max(0, Date.now() / 1000 - seconds);
  if (s < 60) return "just now";
  if (s < 3600) return Math.floor(s / 60) + " min ago";
  return Math.floor(s / 3600) + " h ago";
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function showSessions() {
  const list = $("sessions");
  list.replaceChildren();
  if (!sessions.length) list.append(el("div", "none", "None running."));
  for (const s of sessions) {
    const item = el("div", "item" + (s.id === current ? " active" : ""));
    const top = el("div", "top");
    top.append(el("span", "live"), el("span", "", s.account), el("span", "tag", ago(s.started)));
    item.append(top, el("div", "sub", s.dir));
    item.onclick = () => watch(s.id);
    list.append(item);
  }
  $("empty").hidden = !!current;
}

function statusTag(a) {
  if (a.status === "ready") return ["ready", "good"];
  if (a.status === "quota used up") return ["used up", "warn"];
  if (a.status === "sign-in needed") return ["sign in", "bad"];
  return [a.status || "?", ""];
}

function showAccounts() {
  const list = $("accounts");
  list.replaceChildren();
  if (!accounts.length) list.append(el("div", "none", "No accounts yet. Add them with agya."));
  for (const a of accounts) {
    const item = el("div", "item");
    const top = el("div", "top");
    const [label, kind] = statusTag(a);
    top.append(el("span", "", a.name + (a.preferred ? " ★" : "")), el("span", "tag " + kind, a.busy ? "in use" : label));
    item.append(top);
    item.append(el("div", "sub", (a.note ? a.note + " · " : "") + (a.left != null ? Math.round(a.left * 100) + "% left" : "quota not checked")));
    if (a.left != null) {
      const meter = el("div", "meter");
      const bar = el("i");
      bar.style.width = Math.round(a.left * 100) + "%";
      meter.append(bar);
      item.append(meter);
    }
    item.title = a.resets ? "Resets " + a.resets + " UTC" : "";
    item.onclick = () => {
      const live = sessions.find((s) => s.account === a.name);
      if (live) watch(live.id);
    };
    list.append(item);
  }
  const pick = $("newAccount");
  const keep = pick.value;
  pick.replaceChildren(...accounts.map((a) => new Option(a.name, a.name)));
  if (keep) pick.value = keep;
}

async function refresh() {
  try {
    const state = await api("/api/state");
    $("link").className = "dot on";
    sessions = state.sessions;
    accounts = state.accounts;
    showSessions();
    showAccounts();
    if (!current && sessions.length) watch(sessions[0].id);
  } catch (e) {
    $("link").className = "dot off";
  }
}

async function openWindow(account, conversation) {
  try {
    await api("/api/open", {
      method: "POST",
      headers: { "X-Agya": "1", "Content-Type": "application/json" },
      body: JSON.stringify({ account, conversation: conversation || "" }),
    });
    toast("Opened a new window for " + account + ". It appears here in a moment.");
    setTimeout(refresh, 1500);
  } catch (e) {
    toast(e.message);
  }
}

async function loadConversations() {
  const list = $("convs");
  list.replaceChildren(el("div", "none", "Loading…"));
  try {
    const convs = await api("/api/conversations");
    list.replaceChildren();
    if (!convs.length) list.append(el("div", "none", "No saved conversations."));
    for (const c of convs.slice(0, 40)) {
      const item = el("div", "item conv");
      item.append(el("div", "top", c.title || "(no title)"), el("div", "sub", c.modified + " · " + c.id.slice(0, 8)));
      const actions = el("div", "actions");
      const pick = el("select");
      pick.append(...accounts.map((a) => new Option(a.name, a.name)));
      const go = el("button", "small", "Continue");
      go.onclick = (e) => { e.stopPropagation(); openWindow(pick.value, c.id); };
      pick.onclick = (e) => e.stopPropagation();
      actions.append(pick, go);
      item.append(actions);
      list.append(item);
    }
  } catch (e) {
    list.replaceChildren(el("div", "none", "Could not load: " + e.message));
  }
}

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
  if (!value || !current) return;
  // Several lines go as one paste, so AGY does not send each line on its own.
  send(value.includes("\n") ? "\x1b[200~" + value + "\x1b[201~" : value);
  setTimeout(() => send("\r"), 60);
  text.value = "";
  text.style.height = "auto";
});
document.querySelectorAll("[data-key]").forEach((b) =>
  b.addEventListener("click", () => { send(KEYS[b.dataset.key]); }));

function closeMenu() { $("app").classList.remove("open"); }
$("menu").onclick = () => $("app").classList.toggle("open");
$("scrim").onclick = closeMenu;
$("loadConvs").onclick = loadConversations;
$("openNew").onclick = () => $("newAccount").value && openWindow($("newAccount").value, "");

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
