// The Advanced tab: the state of the GDS (link, storage, counters, plugins), what it
// received of each record kind, the problems it met, the versions, the tabs, and the link switch.
import { LitElement, html } from "/ui/lit.js";

// The record kinds that tell of a problem: the error list.
const PROBLEMS = ["gds.decode_error", "gds.unknown_packet", "raw.discarded", "gds.plugin_fault", "gds.storage_gap", "gds.sequence_gap"];
const KEEP = 200000; // problems kept in the page; older ones stay in the record API

class AdvancedTab extends LitElement {
  static properties = { status: { state: true }, kinds: { state: true }, runs: { state: true }, message: { state: true }, version: { state: true } };

  constructor() {
    super();
    this.status = null;
    this.kinds = [];
    this.runs = [];
    this.message = "";
    this.problems = [];
    this.version = 0;
  }

  createRenderRoot() { return this; }

  connectedCallback() {
    super.connectedCallback();
    const format = this.gds.format;
    this.stop = this.gds.status.subscribe((status) => { this.status = status; });
    this.problemColumns = [
      { key: "ground", title: "Ground time", class: "nowrap mono", text: (r) => format.groundTime(r.ground_time) },
      { key: "kind", title: "Kind", class: "nowrap mono", text: (r) => r.kind },
      { key: "problem", title: "Problem", text: (r) => r.body.reason ?? format.value(r.body) },
      { key: "packet", title: "Packet type", class: "nowrap mono", text: (r) => String(r.body.packet_type ?? "") },
      { key: "bytes", title: "Bytes", class: "nowrap mono", text: (r) => (r.raw ? String(atob(r.raw).length) : "") },
    ];
    this.kindColumns = [
      { key: "kind", title: "Kind", class: "nowrap mono", text: (k) => k.id },
      { key: "records", title: "Records", class: "nowrap mono", text: (k) => String(k.records) },
      { key: "description", title: "Description", text: (k) => k.description },
      { key: "stored", title: "Stored", text: (k) => (k.transient ? "no" : "yes") },
      { key: "fields", title: "Filter fields", text: (k) => k.fields.map((f) => f.name).join(", ") },
    ];
    this.runColumns = [
      { key: "run", title: "Run", class: "nowrap mono", text: (r) => String(r.run) },
      { key: "started", title: "Started", class: "nowrap mono", text: (r) => format.groundTime(r.started) },
      { key: "dictionary", title: "Dictionary", class: "nowrap mono", text: (r) => r.dictionary_version || "" },
      { key: "gds", title: "GDS", class: "nowrap mono", text: (r) => r.gds_version || "" },
      { key: "first", title: "First record", class: "nowrap mono", text: (r) => r.first_seq || "" },
      { key: "plugins", title: "Plugins", text: (r) => (r.plugins || []).join(", ") },
    ];
    // "Clear" hides the problems up to the last one shown, in this browser; the GDS keeps its records.
    // A run number is that of one database: with its start, the run is not that of another GDS at this address.
    const key = `advanced.cleared.${this.gds.run.number}.${this.gds.run.started}`;
    // The browser may hold anything under that name: only a sequence number is used.
    const cleared = () => {
      const seq = this.gds.settings.get(key, "0");
      return typeof seq === "string" && /^\d+$/.test(seq) ? BigInt(seq) : 0n;
    };
    this.clear = () => {
      const last = this.problems.at(-1);
      if (last) this.gds.settings.set(key, last.seq);
      this.problems = [];
    };
    this.stopProblems = this.gds.records.follow({ kinds: PROBLEMS, afterSeq: 0 }, (records) => {
      this.problems.push(...records.filter((r) => BigInt(r.seq) > cleared()));
      if (this.problems.length > KEEP) this.problems.splice(0, this.problems.length - KEEP);
      this.version += 1;
    });
    this.gds.api.get("/kinds").then((kinds) => { this.kinds = kinds; }).catch((e) => { this.message = e.message; });
    this.gds.api.get("/runs").then((runs) => { this.runs = runs; }).catch((e) => { this.message = e.message; });
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    if (this.stop) this.stop();
    if (this.stopProblems) this.stopProblems();
  }

  async link(enabled) {
    try {
      await this.gds.api.post("/link", { enabled });
      this.message = enabled ? "Link enabled" : "Link disabled";
    } catch (error) {
      this.message = error.message;
    }
    this.gds.status.refresh();
  }

  render() {
    const version = this.gds.version || {};
    const s = this.status;
    const format = this.gds.format;
    if (!s) return html`<div class="muted">Waiting for the status…</div>`;
    return html`
      <h2>Advanced GDS Settings and Statistics</h2>
      <h3>Versions</h3>
      <dl class="facts" id="advanced-versions">
        <dt>GDS</dt><dd data-field="gds">${version.gds}</dd>
        <dt>API</dt><dd data-field="api">${version.api}</dd>
        <dt>Dictionary</dt><dd data-field="dictionary">${version.dictionary}</dd>
      </dl>
      <h3>Link and storage</h3>
      <dl class="facts" id="advanced-link">
        <dt>Link</dt><dd data-field="link">${s.link.state}${s.link.peer ? ` (${s.link.peer})` : ""}</dd>
        <dt>Link problem</dt><dd>${s.link.error || "none"}</dd>
        <dt>Storage</dt><dd data-field="storage">${s.storage.state}${s.storage.gap ? ` (records lost: ${format.value(s.storage.gap)})` : ""}</dd>
        <dt>Live run</dt><dd data-field="live-run">${s.storage.state === "read-only" ? "none (--replay)" : s.run}</dd>
        <dt>Last record</dt><dd>${s.cursor}</dd>
        <dt>Warnings</dt><dd>${s.warnings.join("; ") || "none"}</dd>
      </dl>
      <div class="toolbar">
        <button id="link-enable" ?disabled=${!this.gds.run.live} @click=${() => this.link(true)}>Enable link</button>
        <button id="link-disable" ?disabled=${!this.gds.run.live} @click=${() => this.link(false)}>Disable link</button>
        <span id="advanced-message" role="status">${this.message}</span>
      </div>
      <h3>Problems</h3>
      <gds-table id="advanced-problems" name="problems" latest="last" .columns=${this.problemColumns} .rows=${this.problems}
        .version=${this.version} .rowClass=${() => "outcome-failed"} .rowId=${(r) => r.seq}
        .controls=${html`<button id="problems-clear" title="Empty the table; the GDS keeps its records" @click=${() => this.clear()}>Clear All</button>`}></gds-table>
      <h3>Records of the live run, by kind</h3>
      <gds-table id="advanced-kinds" name="kinds" plain .columns=${this.kindColumns} .rows=${this.kinds.map((k) => ({ ...k, records: s.counters[`kind.${k.id}`] || 0 }))}></gds-table>
      <h3>Counters</h3>
      <table class="gds" id="advanced-counters">
        <thead><tr><th>Counter</th><th>Value</th></tr></thead>
        <tbody>${Object.entries(s.counters).filter(([name]) => !name.startsWith("kind.")).map(([name, value]) => html`<tr><td>${name}</td><td class="mono">${value}</td></tr>`)}</tbody>
      </table>
      <h3>Plugins</h3>
      <table class="gds" id="advanced-plugins">
        <thead><tr><th>Plugin</th><th>Version</th><th>State</th><th>Fault</th><th>Counters</th></tr></thead>
        <tbody>${(version.plugins || []).map((p) => {
          const state = s.plugins[p.name] || {};
          return html`<tr class=${state.fault ? "limit-red" : ""}><td>${p.name}</td><td class="mono">${p.version}</td>
            <td>${state.state || ""}</td><td class="text">${state.fault || ""}</td>
            <td class="text">${format.value(state.counters || {})}</td></tr>`;
        })}</tbody>
      </table>
      <h3>Tabs</h3>
      <table class="gds" id="advanced-tabs">
        <thead><tr><th>Tab</th><th>Title</th><th>Module</th></tr></thead>
        <tbody>${this.gds.tabs.map((t) => html`<tr><td>${t.id}</td><td>${t.title}</td><td class="mono">${t.module}</td></tr>`)}</tbody>
      </table>
      <h3>Runs</h3>
      <gds-table id="advanced-runs" name="runs" plain .columns=${this.runColumns} .rows=${this.runs}></gds-table>`;
  }
}
customElements.define("advanced-tab", AdvancedTab);

export default { element: "advanced-tab" };
