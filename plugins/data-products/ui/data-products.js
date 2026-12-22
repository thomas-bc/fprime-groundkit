// The Data Products tab: the indexed products with their header fields, the decoded header
// and records of the selected one, and its file and JSON export to save (DP-2..5).
import { LitElement, html, nothing } from "/ui/lit.js";

const KIND = "fprime.data_product";
const SHOWN = 500; // records drawn at once; the others are reached with the filter or `Show all`
// The time of the header as the other tables write a flight time; `format` is the one of the page.
let format = null;
const time = (p) => (format ? format.flightTime(p.time) : "");
const flagged = (text, bad) => (bad ? html`<span class="bad error-text">${text}</span>` : text);
const COLUMNS = [
  // A button, so that a product is also chosen from the keyboard; a click anywhere in its row does the same.
  { key: "container", title: "Container", text: (p) => p.container ?? "", cell: (p) => html`<button type="button" class="choose">${p.container}</button>` },
  { key: "container_id", title: "Id", class: "nowrap", text: (p) => p.container_id ?? "" },
  { key: "time", title: "Flight time", class: "nowrap", text: time },
  { key: "priority", title: "Priority", class: "nowrap", text: (p) => p.priority ?? "" },
  { key: "size", title: "Size", class: "nowrap", text: (p) => p.size ?? "" },
  { key: "source", title: "Source", text: (p) => (p.missing ? "missing" : p.sources.map((s) => `${s.source}: ${s.path}`).join(", ")),
    cell: (p) => flagged(COLUMNS[5].text(p), p.missing) },
  { key: "validation", title: "Validation", text: (p) => (p.valid ? "valid" : p.error || "invalid"),
    cell: (p) => flagged(COLUMNS[6].text(p), !p.valid) },
];

// A decoded value as rows of [label, text]: nested members and elements are indented.
function rows(value, label, depth, out) {
  if (value !== null && typeof value === "object") {
    if (label !== null) out.push([depth, label, Array.isArray(value) ? `${value.length} elements` : ""]);
    for (const [key, item] of Object.entries(value)) rows(item, Array.isArray(value) ? `[${key}]` : key, depth + 1, out);
  } else {
    // A record that is one scalar has no label.
    out.push([Math.max(depth, 0), label ?? "", String(value)]);
  }
  return out;
}

class DataProductsTab extends LitElement {
  static properties = {
    products: { state: true },
    selected: { state: true },
    detail: { state: true },
    failure: { state: true },
    recordFilter: { state: true },
    all: { state: true },
  };

  createRenderRoot() { return this; }

  constructor() {
    super();
    this.products = new Map();
    this.selected = null;
    this.detail = null;
    this.failure = null;
    this.recordFilter = "";
    this.all = false;
  }

  connectedCallback() {
    super.connectedCallback();
    format = this.gds.format;
    // Replay the index of this run, then follow it: each record replaces its entity.
    this.stop = this.gds.records.follow({ kinds: [KIND], afterSeq: 0 }, (records) => {
      this.products = new Map([...this.products, ...records.map((record) => [record.entity, record.body])]);
      if (records.some((record) => record.entity === this.selected)) this.select(this.selected);
    });
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    if (this.stop) this.stop();
  }

  async select(hash) {
    if (this.selected !== hash) Object.assign(this, { recordFilter: "", all: false });
    this.selected = hash;
    this.detail = null;
    this.failure = null;
    try {
      const detail = await this.gds.api.get(`/data-products/${encodeURIComponent(hash)}`);
      if (this.selected === hash) this.detail = detail;
    } catch (error) {
      if (this.selected === hash) this.failure = error.message;
    }
  }

  render() {
    const choose = (event) => {
      const row = event.target.closest("tr[data-row]");
      if (!row) return;
      // A click on the product shown closes it.
      if (row.dataset.row === this.selected) this.selected = null;
      else this.select(row.dataset.row);
    };
    return html`
      <h2>Data Products</h2>
      <gds-table id="products-table" name="products" .columns=${COLUMNS} .rows=${[...this.products.values()]}
        .rowId=${(p) => p.hash} .rowClass=${(p) => (p.hash === this.selected ? "choice selected" : "choice")}
        @click=${choose}></gds-table>
      ${this.selected ? this.renderDetail() : nothing}`;
  }

  renderDetail() {
    if (this.failure) return html`<div class="panel bad error-text" role="alert">${this.failure}</div>`;
    if (!this.detail) return html`<div class="panel muted">Decoding…</div>`;
    const { product, decoded, error } = this.detail;
    const lines = (value) => rows(value, null, -1, []);
    const address = `/api/v1/data-products/${encodeURIComponent(product.hash)}`;
    return html`
      <div class="panel">
        <h3>${product.name}</h3>
        <div class="toolbar">
          ${product.missing ? nothing : html`<a class="action secondary raw" download href="${address}/raw">Download file</a>`}
          ${decoded ? html`<a class="action secondary export" download href="${address}/export">Export JSON</a>` : nothing}
        </div>
        ${product.error ? html`<p class="bad error-text">Validation: ${product.error}</p>` : nothing}
        ${error ? html`<p class="bad error-text">${error.code === "missing" ? "Missing" : "Not decoded"}: ${error.message}</p>` : nothing}
        ${decoded ? html`
          <h3>Header</h3>
          <table class="gds tree"><tbody>${lines(decoded.Header).map(([depth, label, text]) =>
            html`<tr><td class="mono pre">${"  ".repeat(depth)}${label}</td><td class="mono">${text}</td></tr>`)}</tbody></table>
          ${this.renderRecords(decoded.Records, lines)}` : nothing}
      </div>`;
  }

  // One row per record: its place in the product, its name and identifier, and its value (a structure
  // or an array one member per line).
  renderRecords(records, lines) {
    const wanted = this.recordFilter.toLowerCase();
    const listed = records.map((record, index) => ({
      index, name: record.Record.record_name, id: record.Record.record_id,
      value: lines(record.Data).map(([depth, label, text]) => `${"  ".repeat(depth)}${label}${label && text ? ": " : ""}${text}`).join("\n"),
    })).filter((r) => `${r.name}\n${r.id}\n${r.value}`.toLowerCase().includes(wanted));
    const shown = this.all ? listed : listed.slice(0, SHOWN);
    return html`
      <h3>Records (${records.length})</h3>
      <div class="toolbar">
        <label>Filter <input type="search" class="record-filter" placeholder="filter records" .value=${this.recordFilter}
          @input=${(event) => { this.recordFilter = event.target.value; }}></label>
      </div>
      <table class="gds records">
        <thead><tr><th>#</th><th>Record</th><th>Id</th><th>Value</th></tr></thead>
        <tbody>${shown.map((r) => html`<tr>
          <td class="nowrap mono">${r.index}</td><td class="mono">${r.name}</td><td class="nowrap mono">${r.id}</td><td class="mono pre value">${r.value}</td></tr>`)}</tbody>
      </table>
      ${shown.length < listed.length ? html`<p>${shown.length} of ${listed.length} records shown.
        <button class="all" @click=${() => { this.all = true; }}>Show all</button></p>` : nothing}`;
  }
}
customElements.define("data-products-tab", DataProductsTab);

export default { element: "data-products-tab" };
