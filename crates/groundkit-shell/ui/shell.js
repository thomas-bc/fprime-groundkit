// The page shell: navigation, status bar, and the `gds` object every tab receives.
// Tabs reach the GDS only through `gds`, which uses the public API (/api/v1) alone.
import { html, render } from "/ui/lit.js";

let leaving = false;
addEventListener("pagehide", () => { leaving = true; });

const api = {
  async get(path) { return request(path); },
  // `body` is sent as JSON, or as it is when it is bytes (a `Blob`, a `File`, an `ArrayBuffer`, a typed
  // array); `query` is an object of the parameters of the address.
  // A command of any tab is given the time this page waits for its answer: the GDS drops one it could not
  // write to the link by then, and does not send it after the page said it did not know.
  async post(path, body, query) {
    if (path === "/commands") query = { deadline: SEND_WAIT / 1000, ...query };
    const bytes = body instanceof Blob || body instanceof ArrayBuffer || ArrayBuffer.isView(body);
    const address = query ? `${path}?${new URLSearchParams(query)}` : path;
    return request(address, bytes
      ? { method: "POST", body }
      : { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
  },
};

// The run the GDS wrote when the page was loaded. Every request names it, and a GDS that writes another
// run refuses it (`run_changed`): the GDS was restarted. The page is then loaded again and says so: on the
// new live run when it showed the live one, so that nothing is sent while a run that is over is shown as
// the live one; on the same stored run when it showed one, which stays read only until the operator
// chooses another. A GDS without `--database` writes run 1 at every start: every request names the time the
// run started as well, and the page compares that of each `/status` answer with the first it read.
let liveRun = null;
let liveStarted = null;
let kinds = new Set(); // the record kinds the plugins of this GDS registered
const NOTICE = "gds.notice";

// The clock of the GDS, for what is compared with a ground time (the age of a sample, the present of a
// chart): the clock of this computer may differ from it, and may be set while the page is open. The
// difference is measured from the `Date` of each `/status` answer that came within a second, so about
// every second; a slower answer is not used. The header counts whole seconds: a first difference under
// 2 s is taken as none, and a later one replaces the one kept only when they are 2 s apart or more.
const clock = {
  offset: null, // milliseconds to add to the clock of this computer; null until measured
  now() { return Date.now() + (this.offset || 0); },
  measure(sent, received, date) {
    const time = Date.parse(date);
    if (Number.isNaN(time) || received - sent > 1000) return;
    const offset = time + 500 - (sent + received) / 2;
    if (this.offset === null) this.offset = Math.abs(offset) < 2000 ? 0 : offset;
    else if (Math.abs(offset - this.offset) >= 2000) this.offset = offset;
  },
};

// How long an answer is waited for: the state of the GDS, asked every second, and what is sent as JSON (a
// command among them). A GDS that is running but frozen accepts the request and answers nothing; without
// a limit the header kept its last state and a send showed nothing. A file and a read have no limit.
const STATUS_WAIT = 3000;
const SEND_WAIT = 5000;

// The GDS writes another run than the one this page took for the live one: the page is loaded again, on
// the new live run, or on the stored run it shows.
function restarted() {
  if (leaving) return;
  leaving = true;
  const address = new URL(location.href);
  if (gds.run.live) {
    // The run is named with the time it started: a GDS without `--database` writes run 1 again.
    const started = liveStarted ? `, started ${liveStarted.slice(0, 19).replace("T", " ")},` : "";
    sessionStorage.setItem(NOTICE, `The GDS was restarted: run ${liveRun}${started} is over. The page now shows the new live run.`);
    address.searchParams.delete("run");
  } else {
    sessionStorage.setItem(NOTICE, `The GDS was restarted: a new live run is in the run selector. The page still shows stored run ${gds.run.number}.`);
  }
  history.replaceState(null, "", address);
  // A tab keeps what was being written (in sessionStorage) for the page that comes next.
  window.dispatchEvent(new Event("gds-reload"));
  location.reload();
}

async function request(path, options = {}) {
  const headers = liveRun === null ? options.headers : { ...options.headers, "x-groundkit-run": liveRun, "x-groundkit-started": liveStarted };
  const wait = path === "/status" ? STATUS_WAIT : typeof options.body === "string" ? SEND_WAIT : null;
  const sent = Date.now();
  let response;
  try {
    response = await fetch("/api/v1" + path, { ...options, headers, signal: wait === null ? undefined : AbortSignal.timeout(wait) });
  } catch (cause) {
    if (cause.name !== "TimeoutError") throw cause;
    // The request may have reached the GDS, which may act on it when it goes on.
    const error = new Error(`the GDS did not answer within ${wait / 1000} s`);
    error.code = "no_answer";
    throw error;
  }
  if (path === "/status" && response.ok) clock.measure(sent, Date.now(), response.headers.get("date"));
  let body = null;
  try { body = await response.json(); } catch { /* an answer without JSON */ }
  if (!response.ok) {
    const error = new Error(body && body.error ? body.error.message : response.statusText);
    error.status = response.status;
    error.code = body && body.error ? body.error.code : String(response.status);
    if (error.code === "run_changed") restarted();
    throw error;
  }
  if (path === "/status" && body) {
    if (liveStarted === null) liveStarted = body.started;
    else if (body.started !== liveStarted) restarted();
  }
  return body;
}

function params(query = {}) {
  const out = new URLSearchParams();
  for (const kind of query.kinds || []) out.append("kind", kind);
  if (query.afterSeq !== undefined) out.set("after_seq", query.afterSeq);
  if (query.beforeSeq !== undefined) out.set("before_seq", query.beforeSeq);
  // A stored run is read with its number; the live run is the one the GDS writes.
  if (!gds.run.live) out.set("run", gds.run.number);
  if (query.limit !== undefined) out.set("limit", query.limit);
  if (query.text) out.set("text", query.text);
  for (const filter of query.filters || []) out.append("filter", filter);
  return out.toString();
}

const PAGE = 5000;
const EVENTS_KEPT = 200000; // the events a page keeps; older ones stay in the record API

// The streams of this page that the GDS refused: it serves a set number at once (`too_many_streams`).
const refused = new Set();
function showRefused() { document.querySelector("#streams-refused").hidden = !refused.size; }

// The readings that followers share: one for each set of kinds read from the first record with `keep`.
const feeds = new Map();

// One reading of the stored records for every follower that asks the same: the records are read and
// streamed once, the last `keep` of them are held, and a follower that comes later is given those first.
function shared(query, callback) {
  const key = `${query.keep} ${query.kinds.join(" ")}`;
  let feed = feeds.get(key);
  if (!feed) {
    feed = { kept: [], followers: new Set() };
    feeds.set(key, feed);
    feed.stop = records.follow({ kinds: query.kinds, afterSeq: 0 }, (list) => {
      feed.kept.push(...list);
      if (feed.kept.length > query.keep) feed.kept.splice(0, feed.kept.length - query.keep);
      for (const follower of [...feed.followers]) follower(list);
    });
  }
  let stopped = false;
  const follower = (list) => { if (!stopped) callback(list); };
  // In arrays no longer than a page of the record API, as a reading of its own delivers them.
  const kept = feed.kept.slice();
  for (let at = 0; at < kept.length; at += PAGE) callback(kept.slice(at, at + PAGE));
  feed.followers.add(follower);
  const stop = () => {
    stopped = true;
    feed.followers.delete(follower);
    if (feed.followers.size || feeds.get(key) !== feed) return;
    feeds.delete(key);
    feed.stop();
  };
  stop.ready = feed.stop.ready;
  return stop;
}

const records = {
  query(query) { return api.get("/records?" + params(query)); },
  latest(kind) { return api.get("/records/latest?" + params({ kinds: [kind] })); },

  // The records of the run shown, each once and in order; `callback` receives arrays of records.
  // With `afterSeq` the stored records after it are read first, page by page through the record API
  // (a stored run ends there); without it only what arrives from now on is delivered. The stream is
  // then opened after the last record read, so the server replays whatever arrived in between; a
  // dropped or lagging stream is opened again after the last record delivered. One that delivered none
  // and was asked for what is new only is opened again for what is new only: the `seq` of `live` is "0"
  // on such a stream, not a record to continue after.
  // Returns the function that ends it; its `ready` resolves when the stored records have been delivered.
  // With `keep` and `afterSeq: 0`, the followers of the same kinds share one reading of the run: the page
  // holds the last `keep` records of it, and a follower that starts later receives those, then what follows.
  follow(query, callback) {
    if (query.keep !== undefined && BigInt(query.afterSeq) === 0n) return shared(query, callback);
    let last = query.afterSeq === undefined ? null : BigInt(query.afterSeq);
    let stopped = false;
    let socket = null;
    let timer = null;
    let wait = 1000;
    const self = {};
    // A kind no plugin of this GDS registers (its plugin is disabled) has no record to read or to wait
    // for: the others are followed, and nothing is asked when none is left.
    const wanted = query.kinds.filter((kind) => kinds.has(kind));
    const deliver = (list) => {
      // The stream replays what is after a record whatever its run: only the run shown is delivered.
      // It also carries the gaps of storage whatever the kinds asked: a gap is delivered to who asked the
      // gaps only (the status and the Advanced tab show it).
      const fresh = list.filter((r) => (last === null || BigInt(r.seq) > last) && r.run === gds.run.number
        && (r.kind !== "gds.storage_gap" || wanted.includes(r.kind)));
      if (!fresh.length || stopped) return;
      last = BigInt(fresh[fresh.length - 1].seq);
      callback(fresh);
    };
    const open = () => {
      if (stopped || !gds.run.live) return;
      const scheme = location.protocol === "https:" ? "wss" : "ws";
      const q = params({ kinds: wanted, afterSeq: last === null ? undefined : last.toString() });
      socket = new WebSocket(`${scheme}://${location.host}/api/v1/stream?${q}`);
      socket.onmessage = (message) => {
        const data = JSON.parse(message.data);
        if (data.type === "record") deliver([data.record]);
      };
      let opened = false;
      socket.onopen = () => {
        opened = true;
        wait = 1000;
        if (refused.delete(self)) showRefused();
      };
      socket.onclose = async () => {
        if (stopped) return;
        timer = setTimeout(open, wait);
        if (opened) return;
        // A stream that never opened is tried again less and less often. The GDS is gone, which the header
        // says, or it answers and refused the stream, which the page says: its views miss what is new.
        wait = Math.min(wait * 2, 10000);
        try { await api.get("/status"); } catch { return; }
        if (!stopped) refused.add(self);
        showRefused();
      };
    };
    const history = async () => {
      while (last !== null && !stopped) {
        const page = await records.query({ kinds: wanted, afterSeq: last.toString(), limit: PAGE });
        deliver(page.records);
        if (page.next === null || page.next === undefined) break;
        // A page may end on records this query does not deliver; never move backwards.
        if (BigInt(page.next) > last) last = BigInt(page.next);
      }
      open();
    };
    // A page that is being left has its requests cut: that is not an error.
    const done = !wanted.length ? Promise.resolve() : history().catch((error) => { if (!leaving) { console.error("history", error); open(); } });
    const stop = () => {
      stopped = true;
      if (refused.delete(self)) showRefused();
      clearTimeout(timer);
      if (socket) socket.close();
    };
    stop.ready = done;
    return stop;
  },
};

// ---- formatting -----------------------------------------------------------------------

const pad = (n, width) => String(n).padStart(width, "0");

const format = {
  // The filter of the tables: the text is cut at each run of spaces or tabs,
  // every word must be in the line (the column texts joined by spaces), case ignored; `a -or- b` takes either.
  // Quotes are characters like any other. Returns the test of a line.
  filter(text) {
    const all = [];
    let either = false;
    for (const word of text.toLowerCase().split(/\s+/).filter(Boolean)) {
      if (word === "-or-") either = true;
      else if (either && all.length) { all[all.length - 1].push(word); either = false; }
      else { all.push([word]); either = false; }
    }
    return (line) => {
      const row = line.toLowerCase();
      return all.every((words) => words.some((word) => row.includes(word)));
    };
  },
  // Flight time, always with the six digits of its microseconds: a calendar time when the time base is
  // the workstation clock (2), seconds otherwise.
  flightTime(time) {
    if (!time) return "";
    // Microseconds of a second or more are carried into the seconds.
    const seconds = time.seconds + Math.floor(time.microseconds / 1000000);
    const micros = String(time.microseconds % 1000000).padStart(6, "0");
    if (time.base === 2) {
      return `${new Date(seconds * 1000).toISOString().slice(0, 19)}.${micros}Z`;
    }
    return `${seconds}.${micros}`;
  },
  groundTime(iso) { return iso || ""; },
  hexId(id) { return id === null || id === undefined ? "" : "0x" + BigInt(id).toString(16); },
  // A decoded value as one line of text: arrays as [a, b], structures as {name: value}.
  value(value) {
    if (value === null || value === undefined) return "";
    if (Array.isArray(value)) return "[" + value.map(format.value).join(", ") + "]";
    if (typeof value === "object") {
      return "{" + Object.entries(value).map(([k, v]) => `${k}: ${format.value(v)}`).join(", ") + "}";
    }
    return String(value);
  },
  // The time since an ISO time, in the largest unit that fits: "4 s", "12 min", "3 h", "2 d".
  age(iso, now = clock.now()) {
    const seconds = Math.max(0, Math.floor((now - Date.parse(iso)) / 1000));
    if (seconds < 120) return `${seconds} s`;
    if (seconds < 7200) return `${Math.floor(seconds / 60)} min`;
    if (seconds < 172800) return `${Math.floor(seconds / 3600)} h`;
    return `${Math.floor(seconds / 86400)} d`;
  },
  component(name) {
    const at = String(name).lastIndexOf(".");
    return at < 0 ? "" : name.slice(0, at);
  },
};

// ---- dictionary types -----------------------------------------------------------------

// The types of the dictionary, resolved for display and for input: aliases and qualified
// names are followed to integer, float, bool, string, enum, array or struct.
function typeResolver(dictionary) {
  const named = new Map((dictionary.typeDefinitions || []).map((t) => [t.qualifiedName, t]));
  const resolve = (type, depth = 0) => {
    if (!type || depth > 32) return { kind: "unknown", name: type ? type.name : "?" };
    switch (type.kind) {
      case "integer": return { kind: "integer", name: type.name, bits: type.size, signed: type.signed };
      case "float": return { kind: "float", name: type.name, bits: type.size };
      case "bool": return { kind: "bool", name: "bool" };
      case "string": return { kind: "string", name: "string", max: type.size };
      case "qualifiedIdentifier": {
        const found = named.get(type.name);
        return found ? resolve(found, depth + 1) : { kind: "unknown", name: type.name };
      }
      case "alias": return { ...resolve(type.underlyingType || type.type, depth + 1), alias: type.qualifiedName };
      case "enum":
        return {
          kind: "enum", name: type.qualifiedName,
          constants: type.enumeratedConstants.map((c) => ({ name: c.name, value: c.value })),
          default: String(type.default || "").split(".").pop(),
        };
      case "array":
        return {
          kind: "array", name: type.qualifiedName, size: type.size,
          element: resolve(type.elementType, depth + 1), default: type.default,
        };
      case "struct":
        return {
          kind: "struct", name: type.qualifiedName, default: type.default,
          members: Object.entries(type.members)
            .sort((a, b) => a[1].index - b[1].index)
            .map(([name, m]) => ({ name, type: resolve(m.type, depth + 1), count: m.size ?? null, annotation: m.annotation || "" })),
        };
      default: return { kind: "unknown", name: type.name || type.kind };
    }
  };
  return { resolve, named };
}

// ---- status ---------------------------------------------------------------------------

const status = {
  current: null,
  error: null,
  listeners: new Set(),
  subscribe(callback) {
    this.listeners.add(callback);
    if (this.current) callback(this.current);
    return () => this.listeners.delete(callback);
  },
  asked: 0,
  shown: 0,
  async refresh() {
    // A request waits longer than the time to the next one: an answer, or the lack of one, that comes
    // after that of a later request is not shown.
    const order = ++this.asked;
    let current = null, failure = null;
    try { current = await api.get("/status"); } catch (error) { failure = error; }
    if (order < this.shown) return;
    this.shown = order;
    if (current) this.current = current;
    this.error = failure;
    renderStatus();
    if (!this.current || this.error) return;
    for (const listener of this.listeners) {
      // The callback of one tab that throws does not keep the status from the others.
      try { listener(this.current); } catch (error) { console.error("status subscriber", error); }
    }
  },
};

function renderStatus() {
  const s = status.current;
  const counters = (s && s.counters) || {};
  const silent = status.error && status.error.code === "no_answer";
  const link = silent ? "unknown" : status.error ? "unreachable" : s ? s.link.state : "…";
  const badge = (text, good) => html`<span class="badge ${good ? "good" : "bad"}">${text}</span>`;
  const item = (label, value) => html`<span><span class="label">${label}</span> ${value}</span>`;
  const errors = (counters["kind.gds.decode_error"] || 0) + (counters["kind.gds.unknown_packet"] || 0)
    + (counters["kind.raw.discarded"] || 0) + (counters["kind.gds.plugin_fault"] || 0);
  // The last answer of a GDS that no longer answers is not shown as its state: the foot is about the GDS
  // (the run it writes, the last sequence number it gave), whatever run the page shows.
  const gone = Boolean(status.error);
  const known = (value) => (gone ? "unknown" : value);
  // `projectVersion` and `frameworkVersion` of the metadata, `unknown` without.
  const metadata = (gds.dictionary && gds.dictionary.metadata) || {};
  // The application the GDS started ended by itself: why no flight software is connected.
  const app = !status.error && s && s.application && s.application.state === "ended" ? s.application : null;
  const ended = !app ? "" : `application ended (${app.signal !== null ? `signal ${app.signal}`
    : app.exit_code !== null ? `exit code ${app.exit_code}` : "status unknown"})`;
  // In the header, always in sight: is the GDS answering, and is the flight software connected to it.
  render(html`
    <span id="gds-state" title=${silent ? "The GDS is running but does not answer: what is shown is not current" : "The GDS answers this page"}>GDS ${badge(silent ? "not answering" : status.error ? "unreachable" : "running", !status.error)}</span>
    <span id="link-state" title=${(s && (s.link.error || s.link.peer)) || ""}>Link ${badge(link, link === "connected")} <span id="app-state">${ended}</span></span>
  `, document.querySelector("#health"));
  render(html`
    ${item("Link peer", known((s && s.link.peer) || "none"))}
    ${item("Storage", gone ? badge("unknown", false) : s ? badge(s.storage.state, s.storage.state === "ok") : "")}
    ${item("Run", known(s ? s.run : ""))}
    ${item("Last record", known(s ? s.cursor : ""))}
    ${item("Received", known(`${counters.bytes_received || 0} B / ${counters.packets_received || 0} packets`))}
    ${item("Decode problems", gone ? "unknown" : errors ? badge(errors, false) : "0")}
    <span id="dictionary-versions">${`Dictionary Version: ${metadata.projectVersion || "unknown"} Framework Version: ${metadata.frameworkVersion || "unknown"}`}</span>
  `, document.querySelector("#status"));
}

// ---- settings (kept in the browser) ---------------------------------------------------

const settings = {
  get(name, fallback) {
    try {
      const stored = localStorage.getItem("gds." + name);
      return stored === null ? fallback : JSON.parse(stored);
    } catch { return fallback; }
  },
  set(name, value) {
    // Whether it was kept: not in private mode, nor when the browser has no room left for it.
    try { localStorage.setItem("gds." + name, JSON.stringify(value)); return true; } catch { return false; }
  },
};

export const gds = { api, records, format, status, clock, settings, run: { number: null, live: true }, dictionary: null, types: null, version: null, tabs: [] };
window.gds = gds;

// ---- shared elements ------------------------------------------------------------------

// <gds-value>: a decoded value, shown as text whatever it contains.
// An array or a structure is one line that opens into its members, each under its index or its name.
class GdsValue extends HTMLElement {
  set value(value) {
    const composite = typeof value === "object" && value !== null;
    render(composite ? html`<details><summary>${format.value(value)}</summary>${members(value)}</details>` : format.value(value), this);
  }
}
function members(value) {
  return html`<div class="members">${Object.entries(value).map(([key, member]) => html`<span class="key">${key}</span>
    ${typeof member === "object" && member !== null ? members(member) : html`<span>${format.value(member)}</span>`}`)}</div>`;
}
customElements.define("gds-value", GdsValue);

// ---- tabs -----------------------------------------------------------------------------

const tabs = []; // {id, title, module, button, panel, definition, error, unavailable}

function errorPanel(tab, error) {
  const panel = document.createElement("div");
  panel.className = "error-panel";
  panel.dataset.plugin = tab.id;
  render(html`
    <h2>The tab “${tab.title}” failed</h2>
    <div>Plugin <b class="plugin">${tab.id}</b> (${tab.module}) could not be shown. The other tabs keep working.</div>
    <pre class="mono">${String((error && (error.stack || error.message)) || error)}</pre>
  `, panel);
  return panel;
}

// A tab that works on the live GDS only (`live: true` in its module) is not shown with a stored run:
// what it would show and do is of the live run.
const UNAVAILABLE = "Not available while a stored run is shown";
function unavailablePanel(tab) {
  const panel = document.createElement("div");
  panel.className = "unavailable-panel";
  panel.dataset.unavailable = tab.id;
  render(html`
    <h2>${tab.title}</h2>
    <div>${UNAVAILABLE}: this tab works on the live GDS only, and run ${gds.run.number} is read from the database.
      ${gds.run.replay ? "There is none to choose: this GDS only serves a database (--replay) and has no live run."
        : "Choose the live run in the run selector of the header to use it."}</div>
  `, panel);
  return panel;
}

function fail(tab, error) {
  console.error(`tab ${tab.id}`, error);
  tab.error = error;
  tab.button.classList.add("failed");
  const panel = errorPanel(tab, error);
  panel.hidden = tab.panel ? tab.panel.hidden : true;
  if (tab.panel) tab.panel.replaceWith(panel); else document.querySelector("#tab").append(panel);
  tab.panel = panel;
}

function mount(tab) {
  if (tab.panel) return;
  const main = document.querySelector("#tab");
  try {
    if (tab.error) throw tab.error;
    if (tab.unavailable) {
      tab.panel = unavailablePanel(tab);
      main.append(tab.panel);
      return;
    }
    if (!customElements.get(tab.definition.element)) {
      throw new Error(`custom element <${tab.definition.element}> is not defined by the module`);
    }
    // An exception in the constructor or in connectedCallback is reported to the window,
    // not to createElement() or append().
    let thrown = null;
    const catcher = (event) => { thrown = event.error || new Error(event.message); event.preventDefault(); };
    window.addEventListener("error", catcher);
    try {
      const element = document.createElement(tab.definition.element);
      if (!thrown && !(element instanceof customElements.get(tab.definition.element))) {
        thrown = new Error(`<${tab.definition.element}> could not be created`);
      }
      if (!thrown) {
        element.gds = gds;
        main.append(element);
        tab.panel = element;
      }
    } finally { window.removeEventListener("error", catcher); }
    if (thrown) throw thrown;
  } catch (error) {
    fail(tab, error);
  }
}

// The tab named in the address: the fragment is the name the tab shows (`#Channels`);
// the identifier of a tab is taken too. With no fragment the first tab is shown and the address is left as it is.
let loaded = false; // the tab modules are read, or given up
// A module is a file the GDS holds in memory: 10 s without it is a request that is lost, not a slow one.
const MODULE_WAIT = 10000;
function within(work, what) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`${what} was not read in ${MODULE_WAIT / 1000} seconds`)), MODULE_WAIT);
  });
  return Promise.race([work, late]).finally(() => clearTimeout(timer));
}

function fromAddress() {
  let name = location.hash.slice(1);
  try { name = decodeURIComponent(name); } catch { /* shown as the first tab */ }
  const tab = tabs.find((t) => t.title === name) || tabs.find((t) => t.id === name);
  select(tab ? tab.id : "", name !== "");
}

function select(id, address = true) {
  const tab = tabs.find((t) => t.id === id) || tabs[0];
  if (!tab) return;
  // A tab pressed before the modules are read is kept in the address and shown once they are.
  if (loaded) mount(tab);
  for (const other of tabs) {
    other.button.setAttribute("aria-selected", String(other === tab));
    if (other.panel) other.panel.hidden = other !== tab;
  }
  const fragment = "#" + encodeURIComponent(tab.title);
  if (address && location.hash !== fragment) history.replaceState(null, "", fragment);
  document.title = `${tab.title} - F Prime GroundKit`;
}

// Errors thrown later by a tab's own code (rendering, callbacks) are traced to the tab by
// the address of its module.
function blame(error) {
  const stack = String((error && error.stack) || "");
  const tab = tabs.find((t) => stack.includes(`/ui/plugins/${t.id}/`));
  if (tab && !tab.error) fail(tab, error);
}
// The events of these two severities the page received, and the errors of the page itself. A GDS
// without events (their plugin is disabled) has no count of them to show.
const counts = { WARNING_HI: 0, FATAL: 0, GDS_Errors: 0 };
function showCounts() {
  const shown = Object.entries(counts).filter(([name]) => name === "GDS_Errors" || kinds.has("fprime.event"));
  document.querySelector("#counters").replaceChildren(...shown.map(([name, count]) => {
    const counter = document.createElement("span");
    counter.dataset.counter = name;
    counter.className = count ? "raised" : ""; // the colour of an alarm, for a count that is one
    counter.textContent = `${name.replace("_", " ")}: ${count}`;
    return counter;
  }));
}
function pageError(error) {
  counts.GDS_Errors += 1;
  showCounts();
  blame(error);
}
window.addEventListener("error", (event) => pageError(event.error));
window.addEventListener("unhandledrejection", (event) => pageError(event.reason));

// The light and the dark look; the choice is kept in the browser.
function theme(name) {
  document.documentElement.dataset.theme = name;
  settings.set("theme", name);
  const button = document.querySelector("#theme");
  button.textContent = name === "dark" ? "Light" : "Dark";
  button.title = `Switch to the ${name === "dark" ? "light" : "dark"} theme`;
  button.onclick = () => theme(name === "dark" ? "light" : "dark");
}

// The run shown: the live one, or with `?run=<number>` in the address a stored one, which is read only.
// Choosing another loads the page again, so every tab starts from the records and the dictionary of that run.
// `missing` is a run asked for that the database does not hold: listed as such, so that another can be chosen.
function runSelector(runs, live, missing = null) {
  const select = document.querySelector("#run-select");
  render([missing === null ? "" : html`<option selected disabled>Run ${missing} (not stored)</option>`,
    ...runs.slice().reverse().map((r) => html`<option value=${r.run} ?selected=${missing === null && r.run === gds.run.number}>
    Run ${r.run}${r.run === live ? " (live)" : ` – ${r.started.slice(0, 19).replace("T", " ")}`}</option>`)], select);
  select.onchange = () => {
    const address = new URL(location.href);
    if (Number(select.value) === live) address.searchParams.delete("run"); else address.searchParams.set("run", select.value);
    location.assign(address);
  };
  document.querySelector("#stored-run").hidden = gds.run.live;
}

async function start() {
  const nav = document.querySelector("#tabs");
  theme(settings.get("theme", "light"));
  try {
    const [current, runs] = await Promise.all([api.get("/status"), api.get("/runs")]);
    const asked = new URLSearchParams(location.search).get("run");
    const number = asked === null ? current.run : Number(asked);
    // A GDS that only serves a database (`--replay`) has no live run: its last run is a stored one too.
    const live = current.storage.state === "read-only" ? null : current.run;
    const shown = runs.find((r) => r.run === number);
    if (!shown) {
      runSelector(runs, live, asked);
      // Not a failure of the page: the address names a run the database does not hold.
      const panel = document.createElement("div");
      panel.className = "error-panel";
      render(html`<h2>Run ${asked} is not stored</h2>
        <div>the database holds no run ${asked}: choose one in the run selector of the header.</div>`, panel);
      document.querySelector("#tab").append(panel);
      return;
    }
    gds.run = { number, started: shown.started, live: number === live, replay: live === null };
    liveRun = current.run;
    runSelector(runs, live);
    [gds.dictionary, gds.version] = await Promise.all([api.get(`/dictionary?run=${number}`), api.get("/version")]);
    kinds = new Set((await api.get("/kinds")).map((kind) => kind.id));
    gds.types = typeResolver(gds.dictionary);
  } catch (error) {
    document.querySelector("#tab").append(errorPanel({ id: "shell", title: "GDS", module: "/api/v1" }, error));
    return;
  }
  showCounts();
  const notice = document.querySelector("#notice");
  // Said once, by the page loaded because of the restart: kept, it was said again over the run chosen next,
  // after a reload, and in a window opened from this one (which starts with a copy of sessionStorage).
  notice.querySelector("span").textContent = sessionStorage.getItem(NOTICE) || "";
  notice.hidden = !sessionStorage.getItem(NOTICE);
  sessionStorage.removeItem(NOTICE);
  notice.querySelector("button").onclick = () => { notice.hidden = true; };
  // A button that opens the page in a new window, and an indicator that is on while
  // events or channels arrive and goes off 5 s after the last of them.
  document.querySelector("#new-window").onclick = () => window.open(window.location);
  const flow = document.querySelector("#data-flow");
  let quiet = null;
  gds.records.follow({ kinds: ["fprime.event", "fprime.channel"] }, (records) => {
    if (!records.length) return;
    flow.dataset.flow = "on";
    flow.title = "Data is arriving";
    clearTimeout(quiet);
    quiet = setTimeout(() => { flow.dataset.flow = "off"; flow.title = "No data for 5 seconds"; }, 5000);
  });
  // With `keep`, the reading the Events tab asks for: the events of the run are read once for both.
  gds.records.follow({ kinds: ["fprime.event"], afterSeq: 0, keep: EVENTS_KEPT }, (records) => {
    for (const record of records) if (record.body.severity in counts) counts[record.body.severity] += 1;
    showCounts();
  });
  status.refresh();
  setInterval(() => status.refresh(), 1000);

  let listed;
  try {
    listed = await (await fetch("/ui/tabs")).json();
  } catch (error) {
    document.querySelector("#tab").append(errorPanel({ id: "shell", title: "GDS", module: "/ui/tabs" }, error));
    return;
  }
  const modules = []; // without a title: loaded for `setup` only (a renderer, an input)
  for (const entry of listed) {
    const tab = { id: entry.id, title: entry.title, module: entry.module, panel: null, error: null, unavailable: false, definition: {} };
    if (!entry.title) { modules.push(tab); continue; }
    tab.button = document.createElement("button");
    tab.button.textContent = entry.title;
    tab.button.setAttribute("role", "tab");
    tab.button.dataset.tab = entry.id;
    tab.button.onclick = () => select(entry.id);
    nav.append(tab.button);
    tabs.push(tab);
  }
  await Promise.all(modules.map(async (entry) => {
    try {
      await within((async () => {
        const module = (await import(entry.module)).default || {};
        if (module.setup) await module.setup(gds);
      })(), entry.module);
    } catch (error) {
      console.error(`module ${entry.id}`, error);
    }
  }));
  gds.tabs = tabs.map((t) => ({ id: t.id, title: t.title, module: t.module }));
  // One module failing to load or to set up must not stop the others (UI-3).
  await Promise.all(tabs.map(async (tab) => {
    try {
      await within((async () => {
        const module = await import(tab.module);
        tab.definition = module.default || {};
        if (!tab.definition.element) throw new Error("the module has no default export naming its element");
        if (tab.definition.setup) await tab.definition.setup(gds);
      })(), tab.module);
      tab.unavailable = !gds.run.live && tab.definition.live === true;
      tab.button.classList.toggle("unavailable", tab.unavailable);
      if (tab.unavailable) tab.button.title = UNAVAILABLE;
    } catch (error) {
      tab.error = error;
      tab.button.classList.add("failed");
    }
  }));
  loaded = true;
  window.addEventListener("hashchange", fromAddress);
  fromAddress();
  document.body.dataset.ready = "true";
}

start();
