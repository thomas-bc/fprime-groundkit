// The widgets of a dashboard. A widget type `name` is the custom element `gds-widget-name`: any module of the
// page that defines such an element adds a type (see docs/dashboard.md). Before it is put in the page the
// element receives `gds`, the object every tab receives, and `options`, its object of the definition file.
// This file holds the types that come with the Dashboard tab.
import { LitElement, html } from "/ui/lit.js";

const TYPE = /^[a-z][a-z0-9-]*$/;

function problem(text) {
  const box = document.createElement("div");
  box.className = "widget-problem";
  box.textContent = text;
  return box;
}

// The element of one widget of a definition; a box naming what is wrong for one that cannot be shown.
export function widget(gds, options) {
  const type = options !== null && typeof options === "object" ? options.type : undefined;
  if (typeof type !== "string" || !TYPE.test(type)) return problem(`A widget needs a "type": ${JSON.stringify(options)}`);
  if (!customElements.get(`gds-widget-${type}`)) return problem(`Unknown widget type "${type}": no plugin of this GDS provides it.`);
  const element = document.createElement(`gds-widget-${type}`);
  element.gds = gds;
  element.options = options;
  return element;
}

// The widgets of a list of the definition, one under the other.
export function widgets(gds, list) {
  const box = document.createElement("div");
  box.className = "widgets";
  if (Array.isArray(list)) box.append(...list.map((options) => widget(gds, options)));
  else box.append(problem('"widgets" must be a list of widgets'));
  return box;
}

const text = (value) => (typeof value === "string" ? value : "");
const title = (options) => (text(options.title) ? html`<div class="widget-title">${options.title}</div>` : "");

class Widget extends LitElement {
  createRenderRoot() { return this; }
}

// ---- layout ---------------------------------------------------------------------------

// {"type": "text", "text": "..."}
customElements.define("gds-widget-text", class extends Widget {
  render() { return text(this.options.text); }
});

// {"type": "box", "title": "...", "widgets": [...]}: a frame with a title around its widgets.
customElements.define("gds-widget-box", class extends Widget {
  render() { return html`${title(this.options)}${widgets(this.gds, this.options.widgets)}`; }
});

// {"type": "row", "widgets": [...]}: its widgets side by side, as wide as each other.
customElements.define("gds-widget-row", class extends Widget {
  render() { return widgets(this.gds, this.options.widgets); }
});

// {"type": "tabs", "tabs": [{"title": "...", "widgets": [...]}]}: one list of widgets shown at a time.
// The widgets of a tab are made when it is first shown and stay live after.
customElements.define("gds-widget-tabs", class extends Widget {
  static properties = { shown: { state: true } };

  constructor() {
    super();
    this.shown = 0;
    this.made = new Map(); // index of a tab -> its widgets
  }

  render() {
    const tabs = Array.isArray(this.options.tabs) ? this.options.tabs.filter((tab) => tab !== null && typeof tab === "object") : [];
    if (!tabs.length) return problem('"tabs" must be a list of {"title", "widgets"}');
    if (!this.made.has(this.shown)) this.made.set(this.shown, widgets(this.gds, tabs[this.shown].widgets));
    for (const [index, made] of this.made) made.hidden = index !== this.shown;
    return html`
      <div class="subtabs" role="tablist">${tabs.map((tab, index) => html`<button role="tab"
        aria-selected=${index === this.shown ? "true" : "false"} @click=${() => { this.shown = index; }}>${text(tab.title) || index + 1}</button>`)}</div>
      ${[...this.made.values()]}`;
  }
});

// ---- records --------------------------------------------------------------------------

const CHANNEL = "fprime.channel";
const EVENT = "fprime.event";

// One stream of channel samples and events for every widget of the page, open while a widget listens.
const feed = {
  listeners: new Set(),
  stop: null,
  listen(gds, callback) {
    this.listeners.add(callback);
    if (!this.stop) {
      this.stop = gds.records.follow({ kinds: [CHANNEL, EVENT] }, (records) => {
        for (const record of records) for (const listener of this.listeners) listener(record);
      });
    }
    return () => {
      this.listeners.delete(callback);
      if (!this.listeners.size && this.stop) {
        this.stop();
        this.stop = null;
      }
    };
  },
};

// {"type": "channels", "title": "...", "channels": ["name", ...]}: the latest sample of each channel named.
customElements.define("gds-widget-channels", class extends Widget {
  static properties = { version: { state: true }, error: { state: true } };

  connectedCallback() {
    super.connectedCallback();
    this.error = ""; // why the latest values were not read
    this.names = Array.isArray(this.options.channels) ? this.options.channels.filter((name) => typeof name === "string") : [];
    this.known = new Set((this.gds.dictionary.telemetryChannels || []).map((c) => c.name));
    this.latest = new Map(); // channel name -> record
    const accept = (record) => {
      if (record.kind !== CHANNEL || !this.names.includes(record.body.name)) return;
      this.latest.set(record.body.name, record);
      this.version = record.seq;
    };
    // Live first: a sample that arrives while the latest values are read is not lost.
    this.stop = feed.listen(this.gds, accept);
    this.gds.records.latest(CHANNEL).then((page) => {
      for (const record of page.records) if (!this.latest.has(record.body.name)) accept(record);
    }).catch((error) => {
      this.error = `The latest values could not be read (${error.message}): only samples received from now on are shown.`;
    });
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    this.stop();
  }

  render() {
    const format = this.gds.format;
    const shown = (record) => (record.body.display_text !== undefined ? record.body.display_text : format.value(record.body.value));
    return html`${title(this.options)}
      <table class="gds">
        <thead><tr><th>Channel</th><th>Time</th><th>Value</th></tr></thead>
        <tbody>${this.names.map((name) => {
          const record = this.latest.get(name);
          return html`<tr data-channel=${name}><td class="nowrap">${name}</td>
            <td class="nowrap mono">${record ? format.flightTime(record.flight_time) : ""}</td>
            <td class="text">${record ? shown(record) : this.known.has(name) ? "" : html`<span class="error-text">no such channel in the dictionary</span>`}</td></tr>`;
        })}</tbody>
      </table>
      ${this.error ? html`<p class="error-text" role="alert">${this.error}</p>` : ""}`;
  }
});

// {"type": "events", "title": "...", "rows": 10, "severities": ["WARNING_HI", ...], "component": "..."}:
// the last events, newest first; all severities and components unless some are named.
customElements.define("gds-widget-events", class extends Widget {
  static properties = { version: { state: true } };

  connectedCallback() {
    super.connectedCallback();
    const { rows, severities, component } = this.options;
    this.rows = Number.isInteger(rows) && rows > 0 ? Math.min(rows, 1000) : 10;
    this.events = [];
    this.stop = feed.listen(this.gds, (record) => {
      if (record.kind !== EVENT) return;
      if (Array.isArray(severities) && !severities.includes(record.body.severity)) return;
      if (text(component) && this.gds.format.component(record.body.name) !== component) return;
      this.events.unshift(record);
      this.events.length = Math.min(this.events.length, this.rows);
      this.version = record.seq;
    });
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    this.stop();
  }

  render() {
    const format = this.gds.format;
    return html`${title(this.options)}
      <table class="gds">
        <thead><tr><th>Time</th><th>Event</th><th>Severity</th><th>Description</th></tr></thead>
        <tbody>${this.events.map((r) => html`<tr class="sev-${r.body.severity}">
          <td class="nowrap mono">${format.flightTime(r.flight_time)}</td><td class="nowrap">${r.body.name}</td>
          <td class="nowrap">${r.body.severity}</td><td class="text">${r.body.display_text}</td></tr>`)}</tbody>
      </table>
      ${this.events.length ? "" : html`<div class="muted empty">No events since the dashboard was shown.</div>`}`;
  }
});

// ---- commands -------------------------------------------------------------------------

// {"type": "command", "command": "name", "label": "...", "args": [...]}: a button that sends the command.
// With "args" these are sent; without, the widget has one input per argument of the command.
customElements.define("gds-widget-command", class extends Widget {
  static properties = { message: { state: true }, failed: { state: true }, sending: { state: true } };

  constructor() {
    super();
    this.message = "";
    this.failed = false;
    this.sending = false;
  }

  async send(event, command) {
    event.preventDefault();
    const fixed = Array.isArray(this.options.args);
    const args = fixed ? this.options.args : [...event.target.querySelectorAll("[data-arg]")].map((input) => input.value);
    this.sending = true;
    try {
      const sent = await this.gds.api.post("/commands", { name: command.name, args });
      Object.assign(this, { failed: false, message: `sent (record ${sent.seq})` });
    } catch (error) {
      Object.assign(this, { failed: true, message: error.code === "no_answer" ? `${error.message}; not known whether it was sent` : `not sent: ${error.message}` });
    }
    this.sending = false;
  }

  input(param) {
    const type = this.gds.types.resolve(param.type);
    const values = type.kind === "enum" ? type.constants.map((c) => c.name) : type.kind === "bool" ? ["true", "false"] : null;
    return html`<label>${param.name} ${values
      ? html`<select data-arg=${param.name}>${values.map((value) => html`<option value=${value}>${value}</option>`)}</select>`
      : html`<input type="text" data-arg=${param.name} placeholder=${type.kind === "array" || type.kind === "struct" ? `${type.name}, as JSON` : type.name} ?required=${type.kind !== "string"}>`}</label>`;
  }

  render() {
    const name = text(this.options.command);
    const command = (this.gds.dictionary.commands || []).find((c) => c.name === name);
    if (!command) return problem(`No such command in the dictionary: ${JSON.stringify(this.options.command)}`);
    return html`<form @submit=${(event) => this.send(event, command)}>
      ${Array.isArray(this.options.args) ? "" : command.formalParams.map((param) => this.input(param))}
      <button class="action" ?disabled=${this.sending || !this.gds.run.live} title=${command.name}>${text(this.options.label) || command.name}</button>
      <span class=${this.failed ? "error-text" : "sent"} role="status">${this.message}</span>
    </form>`;
  }
});
