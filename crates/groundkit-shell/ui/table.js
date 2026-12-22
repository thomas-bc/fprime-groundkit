// <gds-table>: the one table of the page. Every tabular view gives it its rows and its
// columns and gets the text filter, the sorting, the paging, "follow latest", the column
// chooser and the CSV export. Only the rows of the page shown are in the document, so a
// table of hundreds of thousands of rows stays fast.
//
//   name      prefix of the identifiers of its controls and of its settings in the browser
//   columns   [{ key, title, text(row), cell(row)?, rank(row)?, class?, fixed? }]: `text` is what the
//             filter, the sorting and the export read; `cell` is what is shown when that is
//             not the text; `rank` is a number to sort by when the text does not sort well; a `fixed`
//             column (buttons, boxes) is only shown. One of these that throws for a row does not end
//             the tab: the cell reads `(cannot be shown)` and the console has the error once
//   rows      the rows, in the order received. A row is not changed once given: the table
//             remembers its texts
//   version   changed by the owner when it added rows to, or removed rows from, the same array
//   accept    (row) => boolean, the filters of the tab itself; the same function for as long as they are the same
//   rowClass  (row) => the class of the row
//   rowId     (row) => what names the row, in its `data-row`
//   controls  what the tab adds to the toolbar
//   latest    "first" or "last": where the newest rows are; gives the "Follow latest" switch
//   plain     no toolbar: a short table that is only sorted
import { LitElement, html, nothing } from "/ui/lit.js";
import { gds } from "/ui/shell.js";

const SIZES = [50, 200, 1000];
const UNSHOWN = "(cannot be shown)";
const collator = new Intl.Collator(undefined, { numeric: true });

// The order of two texts of a column: the empty ones, then the numbers by their value (negative, decimal,
// with an exponent, `0x` identifiers), then the other texts as the collator orders them.
function sortKey(text) {
  if (text.trim() === "") return { group: 0 };
  const number = Number(text);
  return Number.isNaN(number) ? { group: 2 } : { group: 1, number };
}

function compareTexts(a, b) {
  const x = sortKey(a);
  const y = sortKey(b);
  if (x.group !== y.group) return x.group - y.group;
  // Numbers that are equal as numbers (64-bit integers beyond what a number holds) fall to their texts.
  return (x.group === 1 && (x.number > y.number) - (x.number < y.number)) || collator.compare(a, b);
}

// A field of the export. One that a spreadsheet would take for a formula (it starts with = + - @, a tab or a
// carriage return, and is not a number or `Infinity` with a sign) gets an apostrophe before it: text of the
// flight side is not run by the program that opens the file.
function csvField(text) {
  if (/^[=+\-@\t\r]/.test(text) && !/^[+-]?(\d+(\.\d+)?(e[+-]?\d+)?|Infinity)$/i.test(text)) text = "'" + text;
  return /[",\r\n]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

class GdsTable extends LitElement {
  static properties = {
    name: {}, latest: {}, plain: { type: Boolean },
    columns: { attribute: false }, rows: { attribute: false }, version: { attribute: false },
    accept: { attribute: false }, rowClass: { attribute: false }, rowId: { attribute: false }, controls: { attribute: false },
    text: { attribute: false },
    order: { state: true }, hidden: { state: true }, size: { state: true }, start: { state: true },
    held: { state: true },
  };

  constructor() {
    super();
    this.rows = [];
    this.columns = [];
    this.text = "";
    this.order = null; // { key, ascending }
    this.start = 0; // first row shown, when the latest rows are not followed
    this.held = null; // the rows as they were when "Follow latest" was switched off
    this.cache = new WeakMap();
    this.view = []; // the rows the filters keep, in the order asked for
    this.failed = new Set(); // the columns already reported to the console
  }

  createRenderRoot() { return this; }

  connectedCallback() {
    super.connectedCallback();
    // What the browser stored is used only when it is what the table stores.
    const hidden = gds.settings.get(`${this.name}.hidden`, []);
    const size = gds.settings.get(`${this.name}.rows`, 200);
    this.hidden = new Set(Array.isArray(hidden) ? hidden : []);
    this.size = SIZES.includes(size) ? size : 200;
  }

  get following() { return !!this.latest && !this.held; }

  // What a column gives for a row, or `instead` when it throws: the error goes to the console once per column.
  guard(column, give, instead = UNSHOWN) {
    try {
      return give();
    } catch (error) {
      if (!this.failed.has(column.key)) {
        this.failed.add(column.key);
        console.error(`table ${this.name}: column ${column.key} threw for a row`, error);
      }
      return instead;
    }
  }

  // The texts of a row, column by column, and all of them in one line for the filter.
  texts(row) {
    let texts = this.cache.get(row);
    if (!texts) {
      const cells = this.columns.map((c) => (c.fixed ? "" : this.guard(c, () => String(c.text(row) ?? ""))));
      texts = { cells, line: cells.join(" ") };
      this.cache.set(row, texts);
    }
    return texts;
  }

  willUpdate(changed) {
    if (changed.has("columns")) this.cache = new WeakMap();
    // Rows were cleared while the table was held: nothing older is left to hold.
    const cleared = this.held && this.rows.length < this.held.length;
    if (cleared) this.held = this.rows.slice();
    // The view is made again when what it is made of changed. Rows that arrive do not change a held table:
    // filtering and sorting what it holds again for each of them keeps the page busy.
    const arrived = !this.held && (changed.has("rows") || changed.has("version"));
    if (!cleared && !arrived && !["held", "text", "accept", "order", "columns"].some((name) => changed.has(name))) return;
    const matches = gds.format.filter(this.text);
    let view = this.held || this.rows;
    if (this.accept || this.text) {
      view = view.filter((row) => (!this.accept || this.accept(row)) && matches(this.texts(row).line));
    }
    const column = this.order ? this.columns.findIndex((c) => c.key === this.order.key) : -1;
    if (column >= 0) {
      const direction = this.order.ascending ? 1 : -1;
      const rank = this.columns[column].rank;
      // A row whose rank throws is before the others.
      const ranked = (row) => this.guard(this.columns[column], () => rank(row), -Infinity);
      const compare = rank ? (a, b) => { const x = ranked(a), y = ranked(b); return x === y ? 0 : x - y; }
        : (a, b) => compareTexts(this.texts(a).cells[column], this.texts(b).cells[column]);
      view = view.slice().sort((a, b) => direction * compare(a, b));
    }
    this.view = view;
  }

  // The first row of the page shown.
  first() {
    const end = Math.max(0, this.view.length - this.size);
    if (this.following) return this.latest === "last" ? end : 0;
    return Math.min(Math.max(0, this.start), end);
  }

  go(start) {
    if (this.following) this.follow(false);
    this.start = start;
  }

  // The newest rows are at one end of the table only in the order received: following drops the sort.
  follow(on) {
    this.start = this.first();
    this.held = on ? null : this.rows.slice();
    if (on) this.order = null;
  }

  // A sorted table is read from its top: it is held there.
  sort(key) {
    this.go(0);
    const order = this.order;
    // Ascending, then descending, then the order received again.
    this.order = !order || order.key !== key ? { key, ascending: true } : order.ascending ? { key, ascending: false } : null;
  }

  show(key, on) {
    const hidden = new Set(this.hidden);
    if (on) hidden.delete(key); else hidden.add(key);
    this.hidden = hidden;
    gds.settings.set(`${this.name}.hidden`, [...hidden]);
  }

  // The rows the filters keep, every page of them, in the columns shown.
  csv() {
    const shown = this.columns.map((c, i) => i).filter((i) => !this.columns[i].fixed && !this.hidden.has(this.columns[i].key));
    const lines = [shown.map((i) => csvField(String(this.columns[i].title)))];
    for (const row of this.view) lines.push(shown.map((i) => csvField(this.texts(row).cells[i])));
    return lines.map((line) => line.join(",")).join("\r\n") + "\r\n";
  }

  export() {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([this.csv()], { type: "text/csv" }));
    link.download = `${this.name}.csv`;
    link.click();
    URL.revokeObjectURL(link.href);
  }

  // The rows that arrived since the table was held: those newer than the newest row held. The lengths do not
  // tell it, as the owner may remove as many old rows as it adds.
  fresh() {
    if (!this.held) return 0;
    if (!this.held.length) return this.rows.length;
    if (this.latest === "first") {
      const at = this.rows.indexOf(this.held[0]);
      return at < 0 ? this.rows.length : at;
    }
    return this.rows.length - 1 - this.rows.lastIndexOf(this.held.at(-1));
  }

  toolbar(first, last) {
    const { name, size, view } = this;
    const total = (this.held || this.rows).length;
    const fresh = this.fresh();
    const button = (id, label, start, title) => html`<button type="button" id="${name}-${id}" title=${title}
      ?disabled=${start === first} @click=${() => this.go(start)}>${label}</button>`;
    const end = Math.max(0, view.length - size);
    return html`<div class="toolbar">
      <label>Filter <input type="search" id="${name}-filter" placeholder="words, -or-" .value=${this.text}
        title="Rows that hold every word; a -or- b takes either" @input=${(e) => { this.text = e.target.value; }}></label>
      ${this.controls ?? nothing}
      <details class="columns" id="${name}-columns">
        <summary>Columns</summary>
        <div>${this.columns.filter((c) => !c.fixed).map((c) => html`<label><input type="checkbox" id="${name}-${c.key}"
          .checked=${!this.hidden.has(c.key)} @change=${(e) => this.show(c.key, e.target.checked)}>${c.title}</label>`)}</div>
      </details>
      <span class="pager">
        ${button("first", "First", 0, "The first rows")}${button("previous", "<", Math.max(0, first - size), "The rows before")}
        <span class="position" id="${name}-position">${view.length ? first + 1 : 0}–${last} of ${view.length}</span>
        ${button("next", ">", Math.min(end, first + size), "The rows after")}${button("last", "Last", end, "The last rows")}
        <select id="${name}-rows" title="Rows on a page" @change=${(e) => {
          this.size = Number(e.target.value);
          gds.settings.set(`${name}.rows`, this.size);
        }}>${SIZES.map((n) => html`<option value=${n} ?selected=${n === size}>${n} rows</option>`)}</select>
      </span>
      ${this.latest ? html`<button type="button" class="action ${this.following ? "" : "secondary"}" id="${name}-follow"
        aria-pressed=${String(this.following)} title="Keep showing the latest rows as they arrive"
        @click=${() => this.follow(!this.following)}>${this.following ? "Following latest" : `Follow latest (${fresh} new)`}</button>` : nothing}
      <button type="button" class="action secondary" id="${name}-export" title="The rows the filters keep, as a CSV file"
        @click=${() => this.export()}>Export CSV</button>
      ${view.length === total ? nothing : html`<span class="muted" id="${name}-count">filtered from ${total}</span>`}
    </div>`;
  }

  render() {
    const columns = this.columns.filter((c) => !this.hidden.has(c.key));
    const first = this.plain ? 0 : this.first();
    const page = this.plain ? this.view : this.view.slice(first, first + this.size);
    const order = this.order;
    return html`
      ${this.plain ? nothing : this.toolbar(first, first + page.length)}
      <table class="gds">
        <thead><tr>${columns.map((c) => (c.fixed ? html`<th data-col=${c.key}>${c.title}</th>`
          : html`<th class="sortable" data-col=${c.key} tabindex="0" title="Sort by this column"
            aria-sort=${order && order.key === c.key ? (order.ascending ? "ascending" : "descending") : "none"}
            @click=${() => this.sort(c.key)} @keydown=${(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); this.sort(c.key); } }}>${c.title}${
            order && order.key === c.key ? html` <span class="sort">${order.ascending ? "\u25BE" : "\u25B4"}</span>` : nothing}</th>`))}</tr></thead>
        <tbody>${page.map((row) => {
          const texts = this.texts(row).cells;
          return html`<tr class=${this.rowClass ? this.rowClass(row) : ""} data-row=${this.rowId ? this.rowId(row) : nothing}>${columns.map((c) => html`<td
            class=${c.class || "text"} data-col=${c.key}>${c.cell ? this.guard(c, () => c.cell(row)) : texts[this.columns.indexOf(c)]}</td>`)}</tr>`;
        })}</tbody>
      </table>
      ${page.length ? nothing : html`<div class="muted empty">No rows.</div>`}`;
  }
}
customElements.define("gds-table", GdsTable);
