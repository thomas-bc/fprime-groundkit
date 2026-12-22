// The Channels tab: the latest sample of every channel, as the Python GDS shows it.
// The latest values come from the record API, later ones from the stream.
import { LitElement, html } from "/ui/lit.js";

const KIND = "fprime.channel";
const STALE = 60000; // milliseconds after which the sample shown is marked as old

// Whether a sample is old: the GDS received it more than a minute ago (`now` is the time of the GDS). A channel sent on change only
// grows old while its value holds; one sent periodically grows old when it stops arriving.
export function stale(record, now = Date.now()) {
  return now - Date.parse(record.ground_time) > STALE;
}

// The row colour of the Python GDS page: none for a channel without limits; otherwise the
// first limit the value is beyond ("red", "orange", "yellow"), or "ok" inside all of them.
function beyond(limits, value) {
  const set = (side, level) => {
    const limit = limits && limits[side] && limits[side][level];
    return limit === undefined ? null : limit;
  };
  const levels = ["red", "orange", "yellow"];
  if (levels.every((level) => set("low", level) === null && set("high", level) === null)) return "";
  for (const level of levels) {
    const low = set("low", level);
    const high = set("high", level);
    if ((low !== null && value < low) || (high !== null && value > high)) return level;
  }
  return "ok";
}

class ChannelsTab extends LitElement {
  static properties = {
    packet: { state: true }, component: { state: true }, all: { state: true }, version: { state: true },
    editing: { state: true }, view: { state: true }, error: { state: true },
  };

  constructor() {
    super();
    this.latest = new Map(); // channel identifier -> record
    this.packet = "";
    this.component = "";
    this.all = false;
    this.lastReceived = true;
    this.version = 0;
    this.editing = false;
    this.view = []; // channel names of "Edit View"; empty: every channel
    this.error = ""; // why the latest values were not read
  }

  createRenderRoot() { return this; }

  connectedCallback() {
    super.connectedCallback();
    const dictionary = this.gds.dictionary;
    this.definitions = (dictionary.telemetryChannels || []).slice().sort((a, b) => a.id - b.id);
    // What the browser keeps is taken as a view only when it is a list of names.
    const stored = this.gds.settings.get("channels.view", []);
    this.view = Array.isArray(stored) && stored.every((name) => typeof name === "string") ? stored : [];
    const format = this.gds.format;
    // A row is a channel `d` with its latest sample `r`, if it has one.
    this.columns = [
      { key: "time", title: "Last Sample Time", class: "nowrap mono", text: ({ r }) => (r ? format.flightTime(r.flight_time) : "") },
      { key: "ground", title: "Ground time", class: "nowrap mono", text: ({ r }) => (r ? format.groundTime(r.ground_time) : "") },
      // How long ago the GDS received the sample shown: a channel that stopped arriving grows old.
      // An old sample is marked, in the live run: in a stored run every sample is old.
      { key: "age", title: "Age", class: "nowrap mono", text: ({ r }) => (r ? format.age(r.ground_time) : ""),
        cell: ({ r }) => (!r ? "" : this.gds.run.live && stale(r, this.gds.clock.now())
          ? html`<span class="stale" title="No sample of this channel for more than a minute">${format.age(r.ground_time)} · stale</span>`
          : format.age(r.ground_time)),
        rank: ({ r }) => (r ? -Date.parse(r.ground_time) : -Infinity) },
      { key: "id", title: "Channel Id", class: "nowrap mono", text: ({ d }) => format.hexId(d.id) },
      { key: "name", title: "Channel Name", class: "nowrap", text: ({ d }) => d.name },
      { key: "value", title: "Channel Value", text: (row) => format.value(this.shown(row)),
        cell: (row) => html`<gds-value .value=${this.shown(row)}></gds-value>` },
    ];
    this.packets = (dictionary.telemetryPacketSets || [])
      .flatMap((set) => set.members.map((p) => ({ name: `${set.name}.${p.name}`, id: p.id, members: new Set(p.members) })));
    this.start();
    this.clock = setInterval(() => { this.version += 1; }, 1000); // the ages
  }

  async start() {
    const accept = (records) => {
      // Ticked, a sample received replaces the value shown; not ticked, only a sample whose flight time
      // is not before that of the one shown does.
      const always = this.lastReceived;
      const micros = (r) => (r.flight_time ? BigInt(r.flight_time.seconds) * 1000000n + BigInt(r.flight_time.microseconds) : 0n);
      for (const record of records) {
        const shown = this.latest.get(record.id);
        if (always || !shown || micros(record) >= micros(shown)) this.latest.set(record.id, record);
      }
      this.version += 1;
    };
    // The stream starts after the newest record the latest values hold: a later sample
    // is delivered by it, an earlier one is in the latest values or superseded by them.
    // Without the latest values it starts at the present.
    let after;
    try {
      const latest = (await this.gds.records.latest(KIND)).records;
      accept(latest);
      after = latest.reduce((max, r) => (BigInt(r.seq) > max ? BigInt(r.seq) : max), 0n).toString();
    } catch (error) {
      this.error = `The latest values could not be read (${error.message}): only samples received from now on are shown. Load the page again to read them.`;
    }
    if (!this.isConnected) return;
    this.stop = this.gds.records.follow({ kinds: [KIND], afterSeq: after }, accept);
    if (!this.error) this.dataset.history = "loaded";
  }

  setView(names) {
    this.view = names;
    this.gds.settings.set("channels.view", names);
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    if (this.stop) this.stop();
    clearInterval(this.clock);
  }

  // The value of a row. With a format string: the formatted text. Without: an array or a structure
  // with each leaf as formatted text, or the scalar itself.
  shown({ d, r }) {
    if (!r) return "";
    if (d.format) return r.body.display_text;
    return r.body.display_members !== undefined ? r.body.display_members : r.body.value;
  }

  // The column of "Edit View": a box per channel, and one in the header for every channel listed.
  boxes() {
    const listed = () => this.querySelector("gds-table").view.map(({ d }) => d.name);
    return {
      key: "view", fixed: true,
      title: html`<input type="checkbox" id="view-all" aria-label="Every channel listed in the view" .checked=${this.view.length === this.definitions.length}
        @input=${(e) => this.setView(e.target.checked
          ? [...new Set([...this.view, ...listed()])]
          : this.view.filter((name) => !listed().includes(name)))}>`,
      cell: ({ d }) => html`<input type="checkbox" class="in-view" aria-label=${`${d.name} in the view`} .checked=${this.view.includes(d.name)}
        @input=${(e) => this.setView(e.target.checked ? [...this.view, d.name] : this.view.filter((name) => name !== d.name))}>`,
    };
  }

  edit(on) {
    this.editing = on;
    this.querySelector("gds-table").text = "";
  }

  render() {
    const format = this.gds.format;
    const packet = this.packets.find((p) => p.name === this.packet);
    const components = [...new Set(this.definitions.map((d) => format.component(d.name)))].sort();
    const rows = this.definitions.filter((d) => {
      // "Edit View" of the Python GDS page: while editing every channel is listed; with a view, its channels
      // are listed whether they have a value or not, and no others.
      if (this.editing) { /* every channel */ }
      else if (this.view.length) { if (!this.view.includes(d.name)) return false; }
      else if (!this.latest.has(d.id) && !this.all) return false;
      if (this.component && format.component(d.name) !== this.component) return false;
      return !packet || packet.members.has(d.name);
    }).map((d) => ({ d, r: this.latest.get(d.id) }));
    // A view of another dictionary, or a file that was not a view: the table would be empty without a word.
    const unknown = !this.editing && this.definitions.length > 0 && this.view.length > 0
      && !this.definitions.some((d) => this.view.includes(d.name));
    return html`
      <h2>Channels</h2>
      ${this.error ? html`<p id="channels-error" class="error-text" role="alert">${this.error}</p>` : ""}
      ${unknown ? html`<p id="channels-view-unknown" role="status">The view names no channel of this dictionary
        (${this.view.slice(0, 3).join(", ")}${this.view.length > 3 ? ", …" : ""}): nothing is listed.
        <code>Edit View</code> then <code>Clear View</code> lists every channel again.</p>` : ""}
      <gds-table id="channels-table" name="channels" .columns=${this.editing ? [this.boxes(), ...this.columns] : this.columns} .rows=${rows}
        .rowClass=${({ d, r }) => { const limit = r ? beyond(d.limits, r.body.value) : ""; return limit ? `limit-${limit}` : ""; }}
        .rowId=${({ r }) => (r ? r.seq : "")}
        .controls=${html`
          <label>Component
            <select id="channels-component" @change=${(e) => { this.component = e.target.value; }}>
              <option value="">all</option>
              ${components.map((c) => html`<option value=${c}>${c}</option>`)}
            </select>
          </label>
          <label>Telemetry packet
            <select id="channels-packet" @change=${(e) => { this.packet = e.target.value; }}>
              <option value="">all channels</option>
              ${this.packets.map((p) => html`<option value=${p.name}>${p.name} (${p.id})</option>`)}
            </select>
          </label>
          <label><input type="checkbox" id="channels-all" .checked=${this.all}
            @change=${(e) => { this.all = e.target.checked; }}>Channels without a value</label>
          <label title="Ticked: any sample received replaces the value shown. Not ticked: only a sample with a later flight time does.">
            <input type="checkbox" id="channels-last-received" .checked=${this.lastReceived}
            @change=${(e) => { this.lastReceived = e.target.checked; }}>Show the last sample received</label>
          ${this.editing ? html`
            <button id="view-clear" title="Take every channel out of the view" @click=${() => this.setView([])}>Clear View</button>
            <button id="view-open" @click=${() => this.querySelector("#view-load").click()}>Load</button>
            <input type="file" id="view-load" hidden @input=${async (e) => {
              this.setView((await e.target.files[0].text()).split(/\s/).filter(Boolean));
              e.target.value = "";
            }}>
            <a class="action secondary" id="view-save" download="current-view.txt"
              href=${"data:text/plain;charset=utf-8," + encodeURIComponent(this.view.join("\n"))}>Save</a>
            <button class="action" id="view-done" @click=${() => this.edit(false)}>Done</button>`
          : html`<button id="view-edit" @click=${() => this.edit(true)}>Edit View</button>`}
          <button id="channels-clear" title="Empty the table; the GDS keeps its records" @click=${() => { this.latest.clear(); this.version += 1; }}>Clear All</button>`}></gds-table>`;
  }
}
customElements.define("channels-tab", ChannelsTab);

export default { element: "channels-tab" };
