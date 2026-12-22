// The Dictionaries tab: what the dictionary of the run defines, a table per section.
import { LitElement, html } from "/ui/lit.js";

// A description on one line, as the Python GDS page shows it (HTML folds the line breaks of the dictionary).
// An annotation that is no text is none, as for the loader of the GDS.
const note = (text) => (typeof text === "string" ? text : "").replace(/\s+/g, " ").trim();
// The loader of the GDS reads the members of the first packet set only, and nothing of the metadata.
const list = (value) => (Array.isArray(value) ? value : []);

// The name of a type as the dictionary writes it.
const typeName = (type) => (type ? type.name || type.qualifiedName || type.kind : "");
const params = (list) => (list || []).map((p) => `${p.name}: ${typeName(p.type)}`).join(", ");

const SECTIONS = [
  {
    id: "commands", title: "Commands", source: (d) => d.commands,
    columns: ["Opcode", "Name", "Arguments", "Description"],
    row: (c, f) => [f.hexId(c.opcode), c.name, params(c.formalParams), note(c.annotation)],
  },
  {
    id: "events", title: "Events", source: (d) => d.events,
    columns: ["Id", "Name", "Severity", "Arguments", "Format", "Description"],
    row: (e, f) => [f.hexId(e.id), e.name, e.severity, params(e.formalParams), e.format || "", note(e.annotation)],
  },
  {
    id: "channels", title: "Channels", source: (d) => d.telemetryChannels,
    columns: ["Id", "Name", "Type", "Update", "Format", "Limits", "Description"],
    row: (c, f) => [f.hexId(c.id), c.name, typeName(c.type), c.telemetryUpdate || "", c.format || "",
      c.limits ? f.value(c.limits) : "", note(c.annotation)],
  },
  {
    id: "parameters", title: "Parameters", source: (d) => d.parameters,
    columns: ["Id", "Name", "Type", "Default", "Description"],
    row: (p, f) => [f.hexId(p.id), p.name, typeName(p.type), p.default === undefined ? "" : f.value(p.default),
      note(p.annotation)],
  },
  {
    id: "types", title: "Types", source: (d) => d.typeDefinitions,
    columns: ["Name", "Kind", "Definition", "Description"],
    row: (t, f) => [t.qualifiedName, t.kind, definition(t, f), note(t.annotation)],
  },
  {
    id: "packets", title: "Telemetry packets",
    source: (d) => list(d.telemetryPacketSets).flatMap((set) => list(set.members).map((p) => ({ set: set.name, ...p }))),
    columns: ["Set", "Id", "Name", "Group", "Channels"],
    row: (p) => [p.set, String(p.id), p.name, String(p.group), list(p.members).join(", ")],
  },
];

function definition(type, f) {
  switch (type.kind) {
    case "enum":
      return `${typeName(type.representationType)}: ` + type.enumeratedConstants.map((c) => `${c.name} = ${c.value}`).join(", ");
    case "array": return `${typeName(type.elementType)}[${type.size}]`;
    case "struct":
      return Object.entries(type.members).sort((a, b) => a[1].index - b[1].index)
        .map(([name, m]) => `${name}: ${typeName(m.type)}${m.size ? `[${m.size}]` : ""}`).join(", ");
    case "alias": return `${typeName(type.type)} (${typeName(type.underlyingType)})`;
    default: return f.value(type);
  }
}

class DictionaryTab extends LitElement {
  static properties = { section: { state: true } };

  constructor() {
    super();
    this.section = "commands";
    this.tables = new Map(); // by section: its columns and its rows, made once
  }

  createRenderRoot() { return this; }

  table(section) {
    if (!this.tables.has(section.id)) {
      this.tables.set(section.id, {
        columns: section.columns.map((title, i) => ({
          key: title.toLowerCase(), title, class: i < 2 ? "nowrap" : "text", text: (row) => row[i],
        })),
        rows: (section.source(this.gds.dictionary) || []).map((item) => section.row(item, this.gds.format)),
      });
    }
    return this.tables.get(section.id);
  }

  render() {
    const dictionary = this.gds.dictionary;
    const meta = dictionary.metadata || {};
    const section = SECTIONS.find((s) => s.id === this.section);
    const { columns, rows } = this.table(section);
    return html`
      <h2>Dictionaries</h2>
      <dl class="facts" id="dictionary-version">
        <dt>Deployment</dt><dd>${meta.deploymentName || ""}</dd>
        <dt>Project version</dt><dd data-field="project-version">${meta.projectVersion || ""}</dd>
        <dt>Framework version</dt><dd>${meta.frameworkVersion || ""}</dd>
        <dt>Library versions</dt><dd>${[].concat(meta.libraryVersions || []).join(", ") || "none"}</dd>
        <dt>Dictionary specification</dt><dd>${meta.dictionarySpecVersion || ""}</dd>
      </dl>
      <div class="subtabs" role="tablist">
        ${SECTIONS.map((s) => html`<button role="tab" data-section=${s.id} aria-selected=${String(s.id === this.section)}
          @click=${() => { this.section = s.id; }}>${s.title} (${(s.source(dictionary) || []).length})</button>`)}
      </div>
      <h3>${section.title}</h3>
      <gds-table id="dictionary-table" name="dictionary" .columns=${columns} .rows=${rows}></gds-table>`;
  }
}
customElements.define("dictionary-tab", DictionaryTab);

export default { element: "dictionary-tab" };
