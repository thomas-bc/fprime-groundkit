// The Downlink tab: the transfers of this run and the files that can be downloaded (FIL-2).
import { FilesTab, html, columns, rowClass } from "./common.js";

const link = (name) => html`<a href=${"/api/v1/files/downlink/" + encodeURIComponent(name)} download=${name}>Download</a>`;
const TRANSFERS = [
  ...columns((t) => (t.state === "finished" ? link(t.name) : "")),
  { key: "problems", title: "Problems", text: (t) => t.problems || "" },
];
const FILES = [
  { key: "file", title: "File", text: (f) => f.name },
  { key: "size", title: "Size", class: "nowrap", text: (f) => `${f.size} bytes`, rank: (f) => f.size },
  { key: "download", title: "Control", fixed: true, cell: (f) => link(f.name) },
];

class GroundkitDownlink extends FilesTab {
  kind = "fprime.file.downlink";
  path = "/files/downlink";

  render() {
    const data = this.data || { transfers: [], files: [] };
    return html`
      <h2>File Downlink</h2>
      <div class="error-text" role="alert">${this.error || this.readError}</div>
      <gds-table id="downlink-table" name="downlink" .columns=${TRANSFERS} .rows=${data.transfers} .rowClass=${rowClass}></gds-table>
      <h3>Files</h3>
      <gds-table id="downlink-files" name="downlink-files" .columns=${FILES} .rows=${data.files}></gds-table>`;
  }
}

customElements.define("groundkit-downlink", GroundkitDownlink);

export default { element: "groundkit-downlink", live: true };
