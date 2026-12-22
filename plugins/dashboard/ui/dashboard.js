// The Dashboard tab: a page of live widgets laid out by a definition file the operator loads. The
// definition is JSON that names widgets and their options (docs/dashboard.md); it holds no code and
// no markup, and every text of it is shown as text. The last definition loaded is kept in the browser.
import { LitElement, html } from "/ui/lit.js";
import { widgets } from "./widgets.js";

const sheet = document.createElement("link");
sheet.rel = "stylesheet";
sheet.href = new URL("dashboard.css", import.meta.url).pathname;
document.head.append(sheet);

const KEPT = "dashboard.definition"; // {name, text}: the file last loaded
const DEPTH = 32; // widgets inside widgets: a browser cannot draw elements nested without limit

// How deep the widgets of a list are nested, counted up to one more than `limit`.
function depth(list, limit) {
  if (!Array.isArray(list)) return 0;
  if (limit === 0) return 1;
  let deepest = 0;
  for (const options of list) {
    if (options === null || typeof options !== "object") continue;
    deepest = Math.max(deepest, depth(options.widgets, limit - 1));
    for (const tab of Array.isArray(options.tabs) ? options.tabs : []) {
      if (tab !== null && typeof tab === "object") deepest = Math.max(deepest, depth(tab.widgets, limit - 1));
    }
  }
  return 1 + deepest;
}

// What is wrong with a value of the "args" of a command widget, or "". A number of the file is a double
// here, and is sent as JSON: a whole number beyond 2^53 was already read as another one, and -0 is sent as 0.
// As text ("9007199254740993", "-0.0") the GDS reads the value as written.
function inexact(value) {
  if (Object.is(value, -0)) return '-0 loses its sign when it is sent: write it as text, "-0.0"';
  if (typeof value === "number") {
    return Number.isInteger(value) && !Number.isSafeInteger(value)
      ? `the whole number ${value} is beyond 2^53 and may not be the one of the file: write it as text, in quotes` : "";
  }
  if (value === null || typeof value !== "object") return "";
  for (const member of Object.values(value)) {
    const wrong = inexact(member);
    if (wrong) return wrong;
  }
  return "";
}

// The first command widget of a list, at any depth, whose "args" would be sent as other values: throws.
function exact(list) {
  if (!Array.isArray(list)) return;
  for (const options of list) {
    if (options === null || typeof options !== "object") continue;
    const wrong = options.type === "command" && Array.isArray(options.args) ? inexact(options.args) : "";
    if (wrong) throw new Error(`"args" of the command ${typeof options.command === "string" ? options.command : ""}: ${wrong}`);
    exact(options.widgets);
    for (const tab of Array.isArray(options.tabs) ? options.tabs : []) {
      if (tab !== null && typeof tab === "object") exact(tab.widgets);
    }
  }
}

// The definition a text holds; throws an error that says what is wrong with it.
export function parse(text) {
  let definition;
  try {
    definition = JSON.parse(text);
  } catch (error) {
    throw new Error(`the file is not JSON: ${error.message}`);
  }
  if (definition === null || typeof definition !== "object" || !Array.isArray(definition.widgets)) {
    throw new Error('the file must hold an object with a list "widgets"');
  }
  if (depth(definition.widgets, DEPTH) > DEPTH) {
    throw new Error(`the file nests widgets more than ${DEPTH} deep`);
  }
  exact(definition.widgets);
  return definition;
}

class DashboardTab extends LitElement {
  static properties = { loaded: { state: true }, error: { state: true } };

  constructor() {
    super();
    this.loaded = null; // {name, text, definition}
    this.error = "";
  }

  createRenderRoot() { return this; }

  connectedCallback() {
    super.connectedCallback();
    const kept = this.gds.settings.get(KEPT, null);
    // Only what this tab wrote is shown; anything else under that name is forgotten.
    if (kept && typeof kept.name === "string" && typeof kept.text === "string") this.show(kept.name, kept.text);
    else if (kept !== null) this.gds.settings.set(KEPT, null);
  }

  show(name, text) {
    try {
      const loaded = { name, text, definition: parse(text) };
      this.loaded = loaded;
      this.error = "";
      // Kept once it was drawn: a definition the browser cannot draw is not shown again at the next visit.
      this.updateComplete.then(() => requestAnimationFrame(() => setTimeout(() => {
        if (this.loaded === loaded && !this.gds.settings.set(KEPT, { name, text })) {
          this.error = `${name} is shown, but the browser could not keep it (too large, or private mode): load it again at the next visit`;
        }
      })));
    } catch (error) {
      // The dashboard shown before stays.
      this.error = `${name} was not loaded: ${error.message}`;
    }
  }

  async open(event) {
    const file = event.target.files[0];
    if (!file) return;
    this.show(file.name, await file.text());
    event.target.value = "";
  }

  save() {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([this.loaded.text], { type: "application/json" }));
    link.download = this.loaded.name;
    link.click();
    URL.revokeObjectURL(link.href);
  }

  close() {
    this.loaded = null;
    this.error = "";
    this.gds.settings.set(KEPT, null);
  }

  render() {
    const loaded = this.loaded;
    const title = loaded && typeof loaded.definition.title === "string" ? loaded.definition.title : "";
    return html`
      <h2 id="dashboard-title">${title || "Dashboard"}</h2>
      <div class="toolbar">
        <button id="dashboard-open" title="Load a dashboard definition file (JSON)" @click=${() => this.querySelector("#dashboard-file").click()}>Load</button>
        <input id="dashboard-file" type="file" accept=".json,application/json" hidden @change=${(e) => this.open(e)}>
        <button id="dashboard-save" ?disabled=${!loaded} @click=${() => this.save()}>Save</button>
        <button id="dashboard-close" ?disabled=${!loaded} @click=${() => this.close()}>Close</button>
        <span id="dashboard-name" class="muted">${loaded ? loaded.name : "No dashboard loaded: load a definition file (JSON)."}</span>
      </div>
      ${this.error ? html`<p id="dashboard-error" class="error-text" role="alert">${this.error}</p>` : ""}
      ${loaded ? this.body(loaded) : ""}`;
  }

  // The widgets of a definition are made once: drawing the tab again keeps them, and their state.
  body(loaded) {
    if (this.made !== loaded) {
      this.made = loaded;
      this.content = widgets(this.gds, loaded.definition.widgets);
      this.content.id = "dashboard-widgets";
    }
    return this.content;
  }
}

customElements.define("dashboard-tab", DashboardTab);

export default { element: "dashboard-tab" };
