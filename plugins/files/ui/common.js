// What the Uplink and Downlink tabs share. Every value is rendered by Lit as text (UI-4).
import { LitElement, html } from "/ui/lit.js";

export { html };

// A tab that keeps `this.data` equal to one GET, refreshed when a record of `kind` arrives.
export class FilesTab extends LitElement {
  static properties = { gk: {}, data: { state: true }, error: { state: true }, readError: { state: true } };

  createRenderRoot() { return this; }

  connectedCallback() {
    super.connectedCallback();
    this.refresh();
    // Records tell when something changed; the route gives the whole state.
    this.unsubscribe = this.gk.records.follow({ kinds: [this.kind] }, () => this.refresh());
    this.timer = setInterval(() => this.refresh(), 2000);
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    if (this.unsubscribe) this.unsubscribe();
    clearInterval(this.timer);
  }

  // `readError` is of the last read alone; `error` is of an action and stays until the next one.
  async refresh() {
    try {
      this.data = await this.gk.api.get(this.path);
      this.readError = "";
    } catch (e) {
      this.readError = e.message;
    }
  }

  async act(action) {
    this.error = "";
    try {
      await action();
    } catch (e) {
      this.error = e.message;
    }
    this.refresh();
  }
}

// The percentage of the Python GDS page: whole percent, rounded down; a file without bytes is whole.
export function percent(t) {
  return t.size ? Math.floor((t.done * 100) / t.size) : 100;
}

// A time as the Python GDS page shows it: "Sat, 21 Nov 2026 22:53:23 GMT".
export function when(time) {
  return time ? new Date(time).toUTCString() : "";
}

export function progress(t) {
  return html`<progress max=${t.size || 1} value=${t.size ? t.done : (t.state === "finished" ? 1 : 0)}></progress>
      ${t.done} / ${t.size} bytes (${percent(t)}%)`;
}

// The columns of a transfer, as the Python GDS page: Start Time, End Time, Source, Destination, State, Control,
// Progress. `control(t)` is what the Control column holds.
export function columns(control) {
  return [
    // A time wraps between its words when the window is narrow (`words`: not `text`, which breaks inside a word).
    // Sorted by the time itself: the text shows whole seconds, and its order is not that of the days.
    { key: "started", title: "Start Time", class: "words", text: (t) => when(t.started), rank: (t) => Date.parse(t.started) || 0 },
    { key: "ended", title: "End Time", class: "words", text: (t) => when(t.ended), rank: (t) => Date.parse(t.ended) || 0 },
    { key: "source", title: "Source", text: (t) => `${t.source}${t.packets && t.packets.length ? ` [${t.packets.join(", ")}]` : ""}` },
    { key: "destination", title: "Destination", text: (t) => t.destination },
    // The state stays whole; the reason of a failure, a sentence, wraps.
    { key: "state", title: "State", text: (t) => `${t.state}${t.reason ? ": " + t.reason : ""}`,
      cell: (t) => html`<span class="nowrap">${t.state}</span>${t.reason ? ": " + t.reason : ""}` },
    { key: "control", title: "Control", fixed: true, class: "nowrap", cell: control },
    { key: "progress", title: "Progress", class: "nowrap", rank: (t) => (t.staged ? 0 : percent(t)), text: (t) => (t.staged ? "0%" : `${t.done} / ${t.size} bytes (${percent(t)}%)`), cell: (t) => (t.staged ? "0%" : progress(t)) },
  ];
}

// The class of the row of a transfer: one that failed is coloured.
export function rowClass(t) {
  return t.state === "failed" ? "outcome-failed" : "";
}
