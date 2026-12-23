// The Sequences tab, after the sequencer of the Python GDS page: write or open a command sequence
// in an editor that completes commands and arguments from the dictionary and marks the errors of
// the compiler as the text is written; build its binary (the compiler of `fprime-gk seqgen`), uplink it
// through the uplink queue of the files plugin, then run it with the CS_RUN command of the dictionary.
import { LitElement, html } from "/ui/lit.js";
import "./codemirror/codemirror.js"; // CodeMirror 5, vendored; it defines `globalThis.CodeMirror`
import "./codemirror/show-hint.js";
import "./codemirror/lint.js";

const CodeMirror = globalThis.CodeMirror;

const SHEETS = ["codemirror/codemirror.css", "codemirror/show-hint.css", "sequences.css"].map((sheet) => {
  const link = document.createElement("link");
  link.rel = "stylesheet";
  link.href = new URL(sheet, import.meta.url).pathname;
  document.head.append(link);
  return link;
});

// As the name field of the Python GDS page (`pattern`).
const NAME = /^[^;\\/]+\.seq$/;
const NO_NAME = "Supply filename with .seq suffix"; // the answer of the Python GDS to a build without such a name

// Where the text and the name being written are kept while the page is loaded again.
const DRAFT = "gk.sequences.draft";

// Colours only: a comment, the time tag that starts a statement, quoted text, numbers.
CodeMirror.defineMode("fprime-sequence", () => ({
  startState: () => ({ first: true }),
  token(stream, state) {
    if (stream.sol()) state.first = true;
    if (stream.eatSpace()) return null;
    if (stream.peek() === ";") { stream.skipToEnd(); return "comment"; }
    const first = state.first;
    state.first = false;
    if (first && stream.match(/^[RA][^\s,]*/)) return "keyword";
    if (stream.match(/^"(?:[^"\\]|\\.)*"?/) || stream.match(/^'(?:[^'\\]|\\.)*'?/)) return "string";
    if (stream.match(/^[+-]?(?:0[xX][0-9a-fA-F_]+|\.?\d[\w.]*)/)) return "number";
    stream.match(/^[^\s,;"']+/) || stream.next();
    return null;
  },
}));

// The words of a statement up to the cursor, as the compiler separates them (blanks and commas, quoted
// text kept whole), each with the column it starts at; the last one is the word being written, maybe empty.
export function words(text) {
  const found = [];
  const word = /"(?:[^"\\]|\\.)*"?|'(?:[^'\\]|\\.)*'?|[^\s,"']+/g;
  let match;
  let end = 0;
  while ((match = word.exec(text))) {
    found.push({ text: match[0], start: match.index });
    end = match.index + match[0].length;
  }
  if (!found.length || end < text.length) found.push({ text: "", start: text.length });
  return found;
}

class SequencesTab extends LitElement {
  static properties = {
    output: { state: true }, error: { state: true }, active: { state: true }, uplinked: { state: true }, named: { state: true },
    problems: { state: true }, built: { state: true }, signature: { state: true }, events: { state: true },
  };

  constructor() {
    super();
    this.output = ""; // what the compiler says, as the Python GDS page shows it
    this.error = ""; // what is wrong with the request itself, shown under the name
    this.active = false;
    this.named = false; // whether the name field holds a name ending in .seq: marked with its message when not
    this.uplinked = null; // path, on the flight side, of the last sequence uplinked
    this.events = []; // the events since that uplink that name the path: what to confirm before Run
    this.problems = []; // the errors of the text as written: {line, column, message}
    this.built = null; // {name, bytes} of the last build, until the text changes
    this.signature = null; // {command, index}: the command of the line of the cursor and the argument being written
  }

  createRenderRoot() { return this; }

  field(id) { return this.querySelector("#" + id); }

  connectedCallback() {
    super.connectedCallback();
    const types = this.gk.types;
    this.commands = new Map((this.gk.dictionary.commands || []).map((c) => [c.name,
      { name: c.name, params: c.formalParams.map((p) => ({ name: p.name, type: types.resolve(p.type) })) }]));
  }

  firstUpdated() {
    this.editor = CodeMirror(this.field("sequence-editor"), {
      mode: "fprime-sequence", lineNumbers: true, gutters: ["CodeMirror-lint-markers", "CodeMirror-linenumbers"],
      extraKeys: { "Ctrl-Space": "autocomplete" },
      hintOptions: {
        hint: (editor) => this.complete(editor),
        completeSingle: false,
        // Enter on the entry that is already written in full ends the line, as with no list.
        extraKeys: {
          Enter: (editor, list) => {
            if (this.chosen !== editor.getRange(list.data.from, list.data.to)) return list.pick();
            list.close();
            editor.execCommand("newlineAndIndent");
          },
        },
      },
      lint: { getAnnotations: (text, done) => this.check(text).then(done), async: true, delay: 300 },
    });
    // An editor made before its style sheets are applied (a page loaded on this tab) has measured a column
    // of line numbers as wide as itself, which puts the text out of view: it measures again once they are.
    for (const link of SHEETS) if (!link.sheet) link.addEventListener("load", () => this.editor.refresh(), { once: true });
    this.editor.on("change", () => { this.built = null; });
    // The page is loaded again when the GDS was restarted: the text and the name being written come back.
    this.keep = () => {
      const draft = { text: this.editor.getValue(), name: this.field("sequence-name").value };
      try {
        if (draft.text || draft.name) sessionStorage.setItem(DRAFT, JSON.stringify(draft));
      } catch { /* no room for it: it is lost, as before */ }
    };
    window.addEventListener("gk-reload", this.keep);
    try {
      const draft = JSON.parse(sessionStorage.getItem(DRAFT));
      sessionStorage.removeItem(DRAFT);
      if (draft && typeof draft.text === "string" && typeof draft.name === "string") {
        this.editor.setValue(draft.text);
        this.field("sequence-name").value = draft.name;
        this.named = NAME.test(draft.name);
      }
    } catch { /* nothing kept, or not what this tab wrote */ }
    // Tab indents, so it would never leave the editor (WCAG 2.1.2): after Esc, the next Tab or Shift-Tab
    // is left to the browser, which moves to the next or the previous control. Esc also closes the list of
    // completions when it is open.
    this.editor.on("keydown", (_, event) => {
      if (event.key === "Tab") event.codemirrorIgnore = this.leaving;
      else if (event.key !== "Shift") this.leaving = event.key === "Escape";
    });
    this.editor.on("blur", () => { this.leaving = false; });
    this.editor.on("inputRead", (editor, change) => {
      if (change.text.length === 1 && /^[\w.]$/.test(change.text[0])) editor.showHint();
    });
    this.editor.on("cursorActivity", () => { this.signature = this.at().signature; });
    // The editor measures itself: again whenever the tab is shown.
    this.resized = new ResizeObserver(() => this.editor.refresh());
    this.resized.observe(this);
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    if (this.resized) this.resized.disconnect();
    if (this.keep) window.removeEventListener("gk-reload", this.keep);
    if (this.stop) this.stop();
  }

  // The errors of `text`, as the marks of the editor; they are listed under it too.
  async check(text) {
    // Answers can come in another order than the texts were written: only that of the last check started is listed.
    const check = (this.checks = (this.checks || 0) + 1);
    let problems;
    try {
      problems = (await this.gk.api.post("/sequences/check", { text })).diagnostics;
    } catch (e) {
      problems = [{ line: 1, column: 1, message: e.message }];
    }
    if (check === this.checks) this.problems = problems;
    return problems.map((p) => {
      const line = Math.min(p.line, this.editor.lineCount()) - 1;
      const length = this.editor.getLine(line).length;
      const from = Math.min(p.column - 1, Math.max(length - 1, 0));
      // A syntax error is at one character; the others are of the statement that starts there.
      const to = p.message.startsWith("syntax error") ? from + 1 : Math.max(length, from + 1);
      return { from: CodeMirror.Pos(line, from), to: CodeMirror.Pos(line, to), message: p.message, severity: "error" };
    });
  }

  // What is being written at the cursor: the word, where it starts, and the command and argument it belongs to.
  at() {
    const cursor = this.editor.getCursor();
    const list = words(this.editor.getLine(cursor.line).slice(0, cursor.ch).split(";")[0]);
    const word = list[list.length - 1];
    const command = list.length > 1 ? this.commands.get(list[1].text) : undefined;
    const index = list.length - 3; // -1: the command itself; -2: the time tag
    return { cursor, word, index, signature: command && index >= 0 ? { command, index } : null };
  }

  // The commands that hold the word being written, or the values of the argument being written
  // (the constants of an enumeration, the two values of a boolean).
  complete(editor) {
    const { cursor, word, index, signature } = this.at();
    const typed = word.text.toLowerCase();
    let list = [];
    if (index === -1) {
      const names = [...this.commands.keys()].filter((name) => name.toLowerCase().includes(typed));
      const starts = (name) => (name.toLowerCase().startsWith(typed) ? 0 : 1);
      list = names.sort((a, b) => starts(a) - starts(b) || a.localeCompare(b));
    } else if (signature && signature.command.params[index]) {
      const type = signature.command.params[index].type;
      const values = type.kind === "enum" ? type.constants.map((c) => c.name) : type.kind === "bool" ? ["True", "False"] : [];
      list = values.filter((value) => value.toLowerCase().startsWith(typed));
    }
    const hints = { list, from: CodeMirror.Pos(cursor.line, word.start), to: cursor };
    this.chosen = list[0];
    CodeMirror.on(hints, "select", (entry) => { this.chosen = entry; });
    return hints;
  }

  name() {
    const name = this.field("sequence-name").value.trim();
    this.output = "";
    this.error = "";
    // The answer of the Python GDS to such a name; it takes the place of the message of the field.
    if (!NAME.test(name)) this.error = NO_NAME;
    return NAME.test(name) ? name : null;
  }

  // The binary of the text, or null with the message of the compiler shown.
  async build() {
    const name = this.name();
    if (!name) return null;
    this.active = true;
    let made = null; // not `this.built`: after a build that failed it still holds the binary of the one before
    try {
      // The messages name the sequence by the path of its staged copy, as the Python GDS does.
      const queue = await this.gk.api.get("/files/uplink").catch(() => ({}));
      const path = queue.directory ? `${queue.directory}/${name}` : name;
      const text = this.editor.getValue();
      const built = await this.gk.api.post("/sequences/compile", { name: path, text });
      const bytes = Uint8Array.from(built.hex.match(/../g) || [], (pair) => parseInt(pair, 16));
      made = { name: name.replace(/\.seq$/, ".bin"), bytes };
      // Kept for Save Binary only when it is the binary of the text shown: the text may change during the build.
      if (this.editor.getValue() === text) this.built = made;
      this.output = built.output;
    } catch (e) {
      this.output = e.message;
    }
    this.active = false;
    return made;
  }

  async uplink() {
    const built = await this.build();
    if (!built) return;
    this.active = true;
    try {
      const directory = this.field("sequence-directory").value.trim() || "/seq";
      const destination = directory.replace(/\/$/, "") + "/" + built.name;
      const cursor = this.gk.status.current.cursor;
      await this.gk.api.post("/files/uplink", built.bytes, { name: built.name, destination });
      // Only now: an uplink that is refused leaves the events of the sequence that Run still names.
      if (this.stop) this.stop();
      this.events = [];
      this.stop = this.gk.records.follow({ kinds: ["fprime.event"], afterSeq: cursor }, (records) => {
        this.events = [...this.events, ...records.filter((r) => r.body.display_text.includes(destination))];
      });
      // The file is in the queue: it is not sent while the link is not connected or the queue is paused. The
      // link is named first: a queue cannot be resumed without it, and a link that dropped has paused it.
      const queue = await this.gk.api.get("/files/uplink").catch(() => ({}));
      const resume = "resume it in Uplink (Unpause)";
      const waits = queue.link && queue.link !== "connected"
        ? `the link is ${queue.link}${queue.paused ? `, and the uplink queue is paused: ${resume} once the link is connected` : ""}`
        : queue.paused ? `the uplink queue is paused: ${resume}` : "";
      this.output += waits
        ? `Queued for ${destination}, not sent: ${waits}. Please confirm uplink EVRs before running.\n`
        : `Uplinking to ${destination}. Please confirm uplink EVRs before running.\n`;
      this.uplinked = destination;
    } catch (e) {
      this.output = e.message;
    }
    this.active = false;
  }

  // The flight software said that it could not take the file uplinked, and has not received it since: there
  // is nothing to run at that path, or the file of an earlier uplink.
  get refused() {
    const last = this.events.findLast((r) => /\.(FileReceived|FileOpenError|FileWriteError|BadChecksum)$/.test(r.body.name));
    return Boolean(last) && !last.body.name.endsWith(".FileReceived");
  }

  async run() {
    if (!this.uplinked || this.refused) return;
    const command = (this.gk.dictionary.commands || []).find((c) => c.name.endsWith(".CS_RUN") || c.name === "CS_RUN");
    this.output = "";
    this.error = "";
    if (!command) {
      this.error = "CS_RUN command not found in dictionary. Cannot run sequence.";
      return;
    }
    this.active = true;
    try {
      await this.gk.api.post("/commands", { name: command.name, args: [this.uplinked, "BLOCK"] });
      this.output = "Sent CS_RUN for " + this.uplinked;
    } catch (e) {
      this.error = e.message || "Failed to send CS_RUN command";
    }
    this.active = false;
  }

  download(content, name) {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([content]));
    link.download = name;
    link.click();
    URL.revokeObjectURL(link.href);
  }

  saveAs() {
    const name = this.field("sequence-name").value.trim();
    if (name) this.download(this.editor.getValue(), name);
  }

  async open(event) {
    const file = event.target.files[0];
    if (!file) return;
    this.editor.setValue(await file.text());
    this.field("sequence-name").value = file.name;
    this.named = NAME.test(file.name);
    event.target.value = "";
  }

  show(problem) {
    this.editor.setCursor(problem.line - 1, problem.column - 1);
    this.editor.focus();
  }

  render() {
    const signature = this.signature;
    return html`
      <h2>Command Sequencer</h2>
      <div class="toolbar">
        <span><input id="sequence-name" type="text" aria-label="Sequence name" placeholder="Sequence name ending in .seq" ?disabled=${this.active}
          class=${this.named ? "" : "invalid"} @input=${(e) => {
            this.named = NAME.test(e.target.value);
            // The answer to a build without a name is about the name: it goes once a name is written.
            if (this.named && this.error === NO_NAME) this.error = "";
          }}>
          ${this.named ? "" : html`<div id="sequence-name-error" class="error-text">${this.error || "Supply filename ending with .seq"}</div>`}</span>
        <label>Uplink Directory <input id="sequence-directory" type="text" placeholder="/seq" value="/seq"
          title="A directory on board the flight software can write to; . for a Ref run on this workstation" ?disabled=${this.active}></label>
        <button id="sequence-open" @click=${() => this.field("sequence-file").click()}>Load</button>
        <input id="sequence-file" type="file" accept=".seq" hidden @change=${(e) => this.open(e)}>
        <button id="sequence-save" ?disabled=${this.active} @click=${() => this.saveAs()}>Save</button>
        <button id="sequence-build" ?disabled=${this.active} title="Compile the sequence to its binary"
          @click=${() => this.build()}>Build</button>
        <button id="sequence-binary" ?disabled=${!this.built} title="Save the binary of the last build"
          @click=${() => this.download(this.built.bytes, this.built.name)}>Save Binary</button>
        <button id="sequence-uplink" ?disabled=${this.active} title="Build the sequence and uplink its binary"
          @click=${() => this.uplink()}>Uplink</button>
        <button class="action" id="sequence-run" ?disabled=${this.active || !this.uplinked || this.refused}
          title=${this.refused ? "The flight software did not take the file: see its events below, then uplink again (FileOpenError: it cannot write to Uplink Directory)"
            : "Run the last uplinked sequence via cmdSeq.CS_RUN"} @click=${() => this.run()}>Run</button>
      </div>
      <div id="sequence-error" class="error-text" role="alert">${this.named ? this.error : ""}</div>
      <div id="sequence-editor"></div>
      <div id="sequence-signature" class="mono">${signature ? html`${signature.command.name}
        ${signature.command.params.map((p, i) => html` <span class=${i === signature.index ? "current" : ""}>${p.name}: ${p.type.name}</span>`)}`
        : html`<span class="muted">Ctrl-Space completes a command or an argument</span>`}</div>
      <div id="sequence-keys" class="muted">Tab indents; Esc then Tab leaves the editor</div>
      <h3>Build</h3>
      <textarea id="sequence-result" rows="4" readonly aria-label="Sequence compilation output" .value=${this.output}></textarea>
      ${this.uplinked ? html`<h3>Events that name ${this.uplinked}</h3>
        <ul id="sequence-events">${this.events.map((r) => html`<li>${this.gk.format.flightTime(r.flight_time)} ${r.body.name} (${r.body.severity}): ${r.body.display_text}</li>`)}</ul>
        ${this.events.length ? "" : html`<div class="muted empty">None yet.</div>`}` : ""}
      ${this.problems.length ? html`<table class="gk" id="sequence-problems">
        <thead><tr><th>Line</th><th>Problem</th></tr></thead>
        <tbody>${this.problems.map((p) => html`<tr>
          <td class="where mono" @click=${() => this.show(p)}><button title="Go to this place in the editor">${p.line}:${p.column}</button></td><td class="text">${p.message}</td></tr>`)}</tbody>
      </table>` : html`<div id="sequence-problems" class="muted empty">No problems found in the sequence.</div>`}`;
  }
}

customElements.define("groundkit-sequences", SequencesTab);

export default { element: "groundkit-sequences", live: true };
