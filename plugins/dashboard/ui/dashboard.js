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
    if (kept) this.show(kept.name, kept.text);
  }

  show(name, text) {
    try {
      this.loaded = { name, text, definition: parse(text) };
      this.error = "";
      this.gds.settings.set(KEPT, { name, text });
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
