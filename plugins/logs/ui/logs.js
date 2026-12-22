// The Logs tab: the text logs the logs plugin serves, one per record kind and one for
// the GDS itself, read from `/api/v1/logs` and followed while the tab is open.
import { LitElement, html } from "/ui/lit.js";

const KEEP = 20000; // lines kept in the page; the download holds a page from the server
const PERIOD = 1000;
const COLUMNS = [{ key: "line", title: "Line", class: "mono pre", text: (line) => line.text }];

class LogsTab extends LitElement {
  static properties = {
    logs: { state: true }, selected: { state: true }, version: { state: true }, problem: { state: true },
  };

  constructor() {
    super();
    this.logs = [];
    this.selected = "";
    this.lines = [];
    this.after = "0";
    this.version = 0;
    this.problem = "";
  }

  createRenderRoot() { return this; }

  async connectedCallback() {
    super.connectedCallback();
    this.timer = setInterval(() => (this.logs.length ? this.read() : this.list()), PERIOD);
    await this.list();
  }

  // The list of logs, asked again each period until it is had.
  async list() {
    if (this.listing) return;
    this.listing = true;
    try {
      this.logs = await this.gds.api.get("/logs");
      this.problem = "";
      this.choose(this.logs.length ? this.logs[0].name : "");
    } catch (error) {
      this.problem = error.message;
    } finally {
      this.listing = false;
    }
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    clearInterval(this.timer);
  }

  choose(name) {
    this.selected = name;
    this.lines = []; // a new array: the table then shows the log chosen from its start
    this.after = "0";
    this.generation = (this.generation || 0) + 1;
    delete this.dataset.loaded;
    this.read();
  }

  // Lines after the last one read: each line once, in order. One read at a time for the log chosen;
  // the answer of a log left is dropped, and does not hold the read of the next.
  async read() {
    const generation = this.generation;
    if (this.reading === generation || !this.selected) return;
    this.reading = generation;
    try {
      for (;;) {
        const page = await this.gds.api.get(`/logs/${encodeURIComponent(this.selected)}?after_seq=${this.after}&limit=5000`);
        if (generation !== this.generation) break;
        this.lines.push(...page.lines);
        if (this.lines.length > KEEP) this.lines.splice(0, this.lines.length - KEEP);
        if (page.lines.length) this.after = page.lines[page.lines.length - 1].seq;
        if (page.next === null) break;
        this.after = page.next;
      }
      if (generation !== this.generation) return;
      this.problem = "";
      this.dataset.loaded = this.selected;
    } catch (error) {
      if (generation === this.generation) this.problem = error.message;
    } finally {
      if (this.reading === generation) this.reading = 0;
      this.version += 1;
    }
  }

  render() {
    const log = this.logs.find((l) => l.name === this.selected);
    return html`
      <h2>Logs</h2>
      <gds-table id="logs-text" name="logs" latest="last" .columns=${COLUMNS} .rows=${this.lines} .version=${this.version}
        .controls=${html`
          <label>Log
            <select id="logs-select" @change=${(e) => this.choose(e.target.value)}>
              ${this.logs.map((l) => html`<option value=${l.name} ?selected=${l.name === this.selected}>${l.name}</option>`)}
            </select>
          </label>
          <a class="action secondary" id="logs-download" href=${`/api/v1/logs/${encodeURIComponent(this.selected)}?format=text&limit=10000`}
            download=${`${this.selected}.log`} title=${log ? log.description : ""}>Download</a>
          <span class="error-text" role="alert">${this.problem}</span>`}></gds-table>`;
  }
}
customElements.define("logs-tab", LogsTab);

export default { element: "logs-tab", live: true };
