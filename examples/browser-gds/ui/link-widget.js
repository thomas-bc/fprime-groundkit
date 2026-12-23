// A widget type for the Dashboard tab, added by a project plugin: `{"type": "link-state", "label": "..."}`
// shows the state of the link. A type `name` is the custom element `gk-widget-name`; the dashboard gives it
// `gk` and `options` (its object of the definition file) before it is put in the page.
class LinkStateWidget extends HTMLElement {
  connectedCallback() {
    const label = typeof this.options.label === "string" ? this.options.label : "Link";
    this.stop = this.gk.status.subscribe((status) => { this.textContent = `${label}: ${status.link.state}`; });
  }
  disconnectedCallback() {
    if (this.stop) this.stop();
  }
}
customElements.define("gk-widget-link-state", LinkStateWidget);
