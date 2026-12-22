// The Notes tab: a custom element that lists the operator notes and follows new ones.
class NotesTab extends HTMLElement {
  connectedCallback() {
    const list = document.createElement("ul");
    this.replaceChildren(list);
    this.stop = this.gds.records.follow({ kinds: ["example.note"], afterSeq: 0 }, (records) => {
      list.append(...records.map((record) => {
        const item = document.createElement("li");
        item.textContent = `${record.ground_time} ${record.body.text}`;
        return item;
      }));
    });
  }
  disconnectedCallback() {
    if (this.stop) this.stop();
  }
}
customElements.define("notes-tab", NotesTab);

export default { element: "notes-tab" };
