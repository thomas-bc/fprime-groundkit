// The Events tab: every event of the run, oldest first, coloured by severity as in the
// Python GDS. Data comes from the record API (history) and the stream (live).
import { LitElement, html } from "/ui/lit.js";

const KIND = "fprime.event";
const SEVERITIES = ["FATAL", "WARNING_HI", "WARNING_LO", "ACTIVITY_HI", "ACTIVITY_LO", "COMMAND", "DIAGNOSTIC"];
const OPCODE = /Opcode (0x[0-9a-fA-F]+)/;
const KEEP = 200000; // events kept in the page; older ones stay in the record API

class EventsTab extends LitElement {
  static properties = { severities: { state: true }, component: { state: true }, version: { state: true } };

  constructor() {
    super();
    this.events = [];
    this.component = "";
    this.severities = new Set(SEVERITIES);
    this.version = 0;
  }

  createRenderRoot() { return this; }

  connectedCallback() {
    super.connectedCallback();
    const format = this.gds.format;
    this.commands = new Map((this.gds.dictionary.commands || []).map((c) => [c.opcode, c.name]));
    this.columns = [
      { key: "time", title: "Event Time", class: "nowrap mono", text: (r) => format.flightTime(r.flight_time) },
      { key: "ground", title: "Ground time", class: "nowrap mono", text: (r) => format.groundTime(r.ground_time) },
      { key: "id", title: "Event Id", class: "nowrap mono", text: (r) => format.hexId(r.id) },
      { key: "name", title: "Event Name", class: "nowrap", text: (r) => r.body.name },
      { key: "severity", title: "Event Severity", class: "nowrap", text: (r) => r.body.severity },
      { key: "text", title: "Event Description", text: (r) => this.flat(r), cell: (r) => this.message(r) },
    ];
    // With `keep`, the reading the header counts its severities from: the run is read once for both.
    this.stop = this.gds.records.follow({ kinds: [KIND], afterSeq: 0, keep: KEEP }, (records) => {
      this.events.push(...records);
      if (this.events.length > KEEP) this.events.splice(0, this.events.length - KEEP);
      this.version += 1;
    });
    this.stop.ready.then(() => { this.dataset.history = "loaded"; });
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    if (this.stop) this.stop();
  }

  // The message as one text, the mnemonic in place of the opcode: the filter and the sorting read it.
  flat(r) {
    const [before, name, after] = this.parts(r);
    return name === undefined ? before : `${before}${name}${after}`;
  }

  // The message, with the opcode of a command event followed by its mnemonic as the
  // Python GDS shows it. Everything is text: nothing from the link is parsed as HTML.
  parts(record) {
    const text = record.body.display_text;
    const found = record.body.severity === "COMMAND" ? text.match(OPCODE) : null;
    if (!found) return [text];
    const name = this.commands.get(parseInt(found[1], 16)) || "UNKNOWN";
    return [text.slice(0, found.index), name, text.slice(found.index + found[0].length), found[0]];
  }

  // The message; the opcode and the arguments of the event are in its tooltip.
  message(record) {
    const [before, name, after, opcode] = this.parts(record);
    const args = this.gds.format.value(record.body.args);
    return name === undefined ? html`<span title=${args}>${before}</span>` : html`<span title=${`${opcode} ${args}`}>${before}${name}${after}</span>`;
  }

  // As "Clear All" of the Python GDS page: the events of the page are dropped; the GDS keeps its records.
  clear() {
    this.events.splice(0, this.events.length);
    this.version += 1;
  }

  toggleSeverity(severity, on) {
    const next = new Set(this.severities);
    if (on) next.add(severity); else next.delete(severity);
    this.severities = next;
  }

  // The filter of the tab is made when it changes, not at each event: the table makes its view again for another one.
  willUpdate(changed) {
    if (!changed.has("severities") && !changed.has("component")) return;
    const format = this.gds.format;
    const every = this.severities.size === SEVERITIES.length && !this.component;
    this.accept = every ? null
      : (r) => this.severities.has(r.body.severity) && (!this.component || format.component(r.body.name) === this.component);
  }

  render() {
    const format = this.gds.format;
    const components = [...new Set((this.gds.dictionary.events || []).map((e) => format.component(e.name)))].sort();
    return html`
      <h2>Events</h2>
      <gds-table id="events-table" name="events" latest="last" .columns=${this.columns} .rows=${this.events} .version=${this.version}
        .accept=${this.accept} .rowClass=${(r) => `sev-${r.body.severity}`} .rowId=${(r) => r.seq}
        .controls=${html`
          <label>Component
            <select id="events-component" @change=${(e) => { this.component = e.target.value; }}>
              <option value="">all</option>
              ${components.map((c) => html`<option value=${c}>${c}</option>`)}
            </select>
          </label>
          <span class="severities">${SEVERITIES.map((s) => html`<label class="sev-${s}"><input type="checkbox" data-severity=${s}
            .checked=${this.severities.has(s)} @change=${(e) => this.toggleSeverity(s, e.target.checked)}>${s}</label>`)}</span>
          <button id="events-clear" title="Empty the table; the GDS keeps its records" @click=${() => this.clear()}>Clear All</button>`}></gds-table>`;
  }
}
customElements.define("events-tab", EventsTab);

export default { element: "events-tab" };
