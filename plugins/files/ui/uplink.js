// The Uplink tab: stage files, choose a destination, begin the uplink and control the queue (FIL-1, FIL-4).
import { FilesTab, html, columns, rowClass } from "./common.js";

// A file chosen and not yet sent to the GDS, in the columns of a transfer.
const staged = (file, destination, packets) => ({ file, destination, packets, source: file.name, state: "NOT STARTED", size: 0, done: 0, staged: true });

class GroundkitUplink extends FilesTab {
  kind = "fprime.file.uplink";
  path = "/files/uplink";

  static properties = { ...FilesTab.properties, staged: { state: true }, refused: { state: true }, notices: { state: true }, editing: { state: true }, uploading: { state: true }, packetError: { state: true }, cooldownError: { state: true } };

  constructor() {
    super();
    this.refused = []; // files the GDS refused at Begin Uplink, with the reason
    this.staged = []; // files chosen and not yet sent to the GDS: `NOT STARTED`, as in the Python GDS page
  }

  // As the Python page: the row keeps the Destination Folder text of the moment the file was added.
  stage(input) {
    const destination = this.renderRoot.querySelector("#directory").value.trim();
    this.staged = [...this.staged, ...Array.from(input.files, (file) => staged(file, destination, []))];
    input.value = "";
  }

  // The packet numbers typed in "Uplink File Packet List", or null with the message of the Python GDS page.
  packetNumbers(text) {
    const tokens = text.split(",").map((token) => token.trim()).filter(Boolean);
    const valid = tokens.every((token) => /^[1-9]\d*$/.test(token));
    this.packetError = valid ? "" : "Specify packet numbers as comma-separated list";
    return valid ? tokens.map((token) => parseInt(token, 10)) : null;
  }

  savePackets() {
    const numbers = this.packetNumbers(this.renderRoot.querySelector("#packetList").value);
    if (numbers === null) return;
    // A row of the table is not changed: the file is staged again with its packets.
    this.staged = this.staged.map((item) => (item === this.editing ? staged(item.file, item.destination, numbers) : item));
    this.editing = null;
  }

  // The seconds typed in "Seconds between packets": "" (the value of the GDS) or a number from 0 to the most the GDS takes.
  cooldown() {
    const most = (this.data || {}).max_cooldown;
    const text = this.renderRoot.querySelector("#cooldown").value.trim();
    const valid = text === "" || (/^(\d+\.?\d*|\.\d+)$/.test(text) && Number(text) <= most);
    this.cooldownError = valid ? "" : "Seconds between packets: a number from 0 to " + most;
    return valid ? text : null;
  }

  // "Begin Uplink": every staged file goes to the queue of the GDS, which sends at once.
  async upload() {
    // A second press while files are being sent would post the first staged file again.
    if (this.uploading) return;
    const cooldown = this.cooldown();
    if (cooldown === null) return;
    this.notices = [];
    this.uploading = true;
    try {
      await this.uploadStaged(cooldown);
    } finally {
      this.uploading = false;
    }
  }

  async uploadStaged(cooldown) {
    while (this.staged.length) {
      const file = this.staged[0].file;
      // The destination is the name joined to the directory its row shows (`uplink_destination`).
      const query = { name: file.name, directory: this.staged[0].destination };
      if (cooldown !== "") query.cooldown = cooldown;
      if (this.staged[0].packets.length) query.packets = this.staged[0].packets.join(",");
      let answer;
      try {
        // The body is the file itself.
        answer = await this.gk.api.post("/files/uplink", file, query);
      } catch (error) {
        // A file the GDS refuses for what it is (its name, its destination, its size, its packets) leaves
        // the staged rows and is named with the reason; the files after it are still sent. Anything else
        // (no GDS, a queue that takes no file now) stops here with the file still staged.
        if (error.status !== 422 && error.status !== 413) throw new Error(file.name + ": " + error.message);
        this.refused = [...this.refused, { name: file.name, reason: error.message }];
        this.staged = this.staged.slice(1);
        continue;
      }
      const notice = answer && answer.notice;
      if (notice) this.notices = [...(this.notices || []), notice];
      this.staged = this.staged.slice(1);
    }
  }

  render() {
    const data = this.data || { files: [], paused: false, link: "" };
    const post = (path) => () => this.act(() => this.gk.api.post("/files/uplink" + path, {}));
    const active = (t) => t.state === "queued" || t.state === "transferring";
    const button = (label, click, name = "") => html`<button class=${name} @click=${click}>${label}</button>`;
    // CFDP sends the whole file and has no cancel packet: the GDS refuses both, so neither is offered.
    const packets = data.protocol !== "cfdp";
    const control = (t) => (t.staged
      ? html`${button("Remove", () => { this.staged = this.staged.filter((item) => item !== t); })}
          ${packets ? button("Select Packets", () => { this.packetError = ""; this.editing = t; }, "select-packets") : ""}`
      : active(t) ? button(t.state === "queued" ? "Remove" : "Cancel", post("/" + encodeURIComponent(t.id) + "/cancel")) : "");
    return html`
      <h2>File Uplink</h2>
      <div class="toolbar">
        <label>Destination Folder <input id="directory" title="Destination folder path on the spacecraft where files will be uploaded" placeholder="/path/to/destination/folder"></label>
        <label>Seconds between packets <input id="cooldown" type="text" inputmode="decimal" size="6" class=${this.cooldownError ? "invalid" : ""}
          aria-invalid=${this.cooldownError ? "true" : "false"} aria-describedby="cooldown-error" title="Seconds between two packets of the files uplinked from this page, from 0 to ${data.max_cooldown}"
          .value=${data.cooldown === undefined ? "" : String(data.cooldown)} @input=${() => this.cooldown()}></label>
        <span class="error-text" id="cooldown-error" role="alert">${this.cooldownError}</span>
        <button id="files-add" title="Select files to upload" @click=${() => this.renderRoot.querySelector("#files").click()}>Add Files</button>
        <input id="files" type="file" multiple hidden @change=${(e) => this.stage(e.target)}>
        <button class="action" id="begin" title="Begin uplinking all uploaded files" ?disabled=${this.uploading} @click=${() => this.act(() => this.upload())}>Begin Uplink</button>
        ${data.paused
          ? html`<button id="unpause" title="Resume file uplink" ?disabled=${data.link !== "connected"} @click=${post("/resume")}>Unpause</button>`
          : html`<button id="pause" title="Pause file uplink" @click=${post("/pause")}>Pause</button>`}
        ${packets ? html`<button id="cancel-packet" title="Send a cancel packet to FSW" ?disabled=${data.files.some((t) => t.state === "transferring")} @click=${post("/cancel-packet")}>Send Cancel Packet</button>` : ""}
      </div>
      <div class="toolbar">
        <span>Queue: <strong>${data.paused ? "paused" : "running"}</strong>, link: ${data.link}</span>
        <span class="error-text" role="alert">${this.error || this.readError}</span>
      </div>
      ${(this.notices || []).map((notice) => html`<p class="note uplink-notice">${notice}</p>`)}
      ${this.refused.map((item, n) => html`<p class="error-text uplink-refused">REFUSED, not uplinked: ${item.name}: ${item.reason}
        <button title="Remove this line" @click=${() => { this.refused = this.refused.filter((_, i) => i !== n); }}>Dismiss</button></p>`)}
      ${this.editing ? html`<div class="packets" id="packet-selection">
        <h3>Uplink File Packet List</h3>
        <h4>Selecting Packets for: ${this.editing.file.name}</h4>
        <label for="packetList">Enumerate specific file packets to uplink in a comma-separated list</label>
        <textarea id="packetList" placeholder="List specific packets to uplink: 1, 5, 9..." .value=${this.editing.packets.join(", ")}
          @input=${(e) => this.packetNumbers(e.target.value)}></textarea>
        <span class="error-text">${this.packetError}</span>
        <button class="action" id="packets-save" title="Save" ?disabled=${this.packetError !== ""} @click=${() => this.savePackets()}>Save</button>
      </div>` : ""}
      <gk-table id="uplink-table" name="uplink" .columns=${columns(control)}
        .rows=${[...this.staged, ...data.files.slice().reverse()]}
        .rowClass=${(t) => (t.staged ? "staged" : rowClass(t))}></gk-table>`;
  }
}

customElements.define("groundkit-uplink", GroundkitUplink);

export default { element: "groundkit-uplink", live: true };
