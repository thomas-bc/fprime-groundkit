// The Charts tab, after the chart display of the Python GDS page: one channel per chart, chosen
// from the numeric channels of the dictionary (array elements and structure members by path),
// plotted on an axis that scrolls with the clock of the GDS, or that ends at the newest sample when the flight
// time is not that of this clock. With `History` a chart starts with the stored samples of its data window,
// then follows the samples that arrive; without it, it plots those that arrive from the moment it is chosen. The view
// of a chart changes as on that page: ALT and the wheel, or ALT and a dragged selection, zoom;
// SHIFT and a drag pan; `Reset Zoom` gives the first view back; `Lock Scale` gives every chart the
// time range of the one that is changed.
import { LitElement, html } from "/ui/lit.js";
import "./chart.umd.js"; // Chart.js, vendored; it defines `globalThis.Chart`

const KIND = "fprime.channel";
const SHOWN = 60000; // milliseconds of the scrolling axis
const REFRESH = 100; // milliseconds between two steps of the scrolling axis
const KEEP = 200000; // samples a chart holds at most
const FILL = 50000; // stored samples a chart starts with at most: the newest ones of its data window
const BLOCK = 10000; // samples added to a chart at once
const STEP = 0.1; // part of the range one wheel notch adds or removes
const MODES = [["realtime", "Realtime"], ["anchored", "Realtime (anchored)"], ["ert", "Earth Received Time"]];

// Samples join the samples of a chart, in their order. One that is earlier than the newest before it by more
// than `span`, the milliseconds the axis shows, is of a clock that stepped back (flight software that started
// again with an earlier time): the samples of before are in its future, were drawn in its place and hid it.
// The series starts again from it. An earlier sample within `span` (two that arrive out of order) joins the
// others. They are added in blocks: Chart.js works on the whole array at each addition to it.
function add(data, points, span) {
  // The series is the last `held` samples of `data`, then `points` from `first`.
  let first = 0, held = data.length, newest = data.newest;
  points.forEach((point, at) => {
    if (held + at - first && point.x < newest - span) [first, held] = [at, 0];
    newest = held + at - first ? Math.max(newest, point.x) : point.x;
  });
  if (!held) data.length = 0;
  for (let at = first; at < points.length; at += BLOCK) data.push(...points.slice(at, at + BLOCK));
  data.newest = newest;
}

// The entries of one channel, sorted: its name for a number, `name.0` for the elements of an array
// of numbers, `name.member` for the members of a structure. Text, enumerations, booleans and arrays
// of anything but numbers have no entry.
export function entries(type, prefix) {
  const number = (t) => t.kind === "integer" || t.kind === "float";
  const elements = (element, count, path) =>
    number(element) ? Array.from({ length: count }, (_, i) => `${path}.${i}`) : [];
  const walk = (t, path) => {
    if (number(t)) return [path];
    if (t.kind === "array") return elements(t.element, t.size, path);
    if (t.kind === "struct") {
      return t.members.flatMap((m) =>
        m.count === null ? walk(m.type, `${path}.${m.name}`) : elements(m.type, m.count, `${path}.${m.name}`));
    }
    return [];
  };
  return walk(type, prefix).sort();
}

// What a sample holds for an entry of its channel, as the record gives it: a 64-bit integer is text there.
function held(record, entry) {
  const keys = entry.slice(record.body.name.length + 1);
  return keys ? keys.split(".").reduce((v, k) => (v === null || v === undefined ? v : v[k]), record.body.value)
    : record.body.value;
}

// The number a sample holds for an entry of its channel; null when it holds none.
function number(record, entry) {
  const value = held(record, entry);
  const y = typeof value === "string" ? Number(value) : value;
  return typeof y !== "number" || Number.isNaN(y) ? null : y;
}

// The stored samples of the channel `id` that the GDS received in the last `span` milliseconds and numbered
// up to `last`, oldest first: the newest `FILL` of them, with a note for the chart when there were more. The
// record API filters on the ground time and gives the oldest first, so every page of the window is read.
async function stored(gk, id, span, last) {
  const query = { kinds: [KIND], ids: [id], from: new Date(gk.clock.now() - span).toISOString(), beforeSeq: (BigInt(last) + 1n).toString(), limit: 10000 };
  let records = [], capped = false, after = "0";
  while (after !== null) {
    const page = await gk.records.query({ ...query, afterSeq: after });
    records = records.concat(page.records);
    capped ||= records.length > FILL;
    if (capped) records = records.slice(-FILL);
    after = page.next;
  }
  return { records, note: capped ? `The data window holds more stored samples than a chart starts with: the chart starts with the newest ${FILL.toLocaleString("en-US")} of them.` : "" };
}

const unread = (error) => `The stored samples could not be read (${error.message}): the chart plots the samples that arrive.`;

const flightMillis = (record) => record.flight_time.seconds * 1000 + record.flight_time.microseconds / 1000;

// The colours of a chart are those of the theme shown: set before each drawing, so a change of theme is followed.
function paint(chart) {
  const theme = getComputedStyle(document.documentElement);
  const colour = (name) => theme.getPropertyValue(name).trim();
  chart.options.color = colour("--text");
  for (const scale of Object.values(chart.options.scales)) {
    scale.ticks.color = colour("--text");
    scale.title.color = colour("--text");
    scale.grid.color = colour("--border");
  }
  Object.assign(chart.data.datasets[0], { borderColor: colour("--accent"), backgroundColor: colour("--accent") });
}

function lineChart(canvas, label, data) {
  const clock = (ms) => new Date(ms).toLocaleTimeString();
  return new globalThis.Chart(canvas, {
    type: "line",
    data: { datasets: [{ label, data }] },
    options: {
      animation: false,
      parsing: false,
      maintainAspectRatio: false,
      interaction: { intersect: false },
      scales: {
        x: { type: "linear", ticks: { callback: clock, autoSkip: true, maxRotation: 0, maxTicksLimit: 8 } },
        y: { title: { display: true, text: "Value" } },
      },
    },
  });
}

class ChartsTab extends LitElement {
  static properties = { charts: { state: true }, help: { state: true }, locked: { state: true }, unknown: { state: true }, uncharted: { state: true } };

  constructor() {
    super();
    this.charts = [];
    this.next = 0;
    this.add();
    this.help = false;
    this.locked = false;
    this.unknown = [];
    this.uncharted = [];
    this.views = new Map(); // chart id -> {x, y}: the ranges chosen by zoom and pan; none is the first view
    this.data = new Map(); // chart id -> [{x, y, text, seq}], the samples of the chart; `text` is the value and `seq` the number of the record, as it gives them
    this.drawn = new Map(); // chart id -> Chart
    this.names = [];
    this.channels = new Map(); // channel name -> its entries
  }

  createRenderRoot() { return this; }

  connectedCallback() {
    super.connectedCallback();
    const channels = (this.gk.dictionary.telemetryChannels || []).slice().sort((a, b) => a.id - b.id);
    for (const channel of channels) {
      this.channels.set(channel.name, entries(this.gk.types.resolve(channel.type), channel.name));
    }
    this.names = [...this.channels.values()].flat();
    this.timer = setInterval(() => this.scroll(), REFRESH);
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    clearInterval(this.timer);
    if (this.stop) this.stop();
    this.stop = this.listening = null;
    for (const chart of this.drawn.values()) chart.destroy();
    this.drawn.clear();
  }

  // Channel records are read only while a chart has a channel: once for every chart, from the last record the
  // GDS had broadcast when the first channel was chosen. `this.last` is the last record read: every channel
  // record up to it is stored, every later one is given to `accept`. A GDS that does not say where it is
  // is read from the present, and the promise gives the reason: no stored sample is asked for until a record came.
  listen() {
    if (!this.listening) {
      const listening = this.listening = this.gk.api.get("/status").then((status) => [status.cursor], (error) => [undefined, error]).then(([cursor, failed]) => {
        if (this.listening !== listening) return failed;
        this.last = cursor;
        this.stop = this.gk.records.follow({ kinds: [KIND], afterSeq: cursor }, (records) => {
          this.last = records[records.length - 1].seq;
          records.forEach((record) => this.accept(record));
        });
        return failed;
      });
    }
    return this.listening;
  }

  accept(record) {
    const paths = this.channels.get(record.body.name);
    for (const chart of paths ? this.charts : []) {
      if (!paths.includes(chart.selected)) continue;
      this.take(chart, [record]);
      this.show(chart);
    }
  }

  // Records of its channel join the samples of a chart, with the samples `kept`, in the order the GDS numbered them.
  take(chart, records, kept = []) {
    const data = this.data.get(chart.id);
    const points = [];
    let apart = Boolean(chart.apart);
    for (const record of records) {
      const y = record.flight_time ? number(record, chart.selected) : null;
      if (y === null) continue;
      const received = Date.parse(record.ground_time);
      const x = chart.mode === "ert" ? received : flightMillis(record);
      // A flight time that is not the time of day (a time base other than the workstation clock, 2), or that is
      // further from the ground time than the axis shows, cannot be placed against the clock of the GDS.
      apart = chart.mode === "realtime" && (record.flight_time.base !== 2 || Math.abs(x - received) > SHOWN);
      points.push({ x, y, text: String(held(record, chart.selected)), seq: record.seq });
    }
    const ordered = kept.length ? kept.concat(points).sort((a, b) => (BigInt(a.seq) < BigInt(b.seq) ? -1 : 1)) : points;
    add(data, ordered, SHOWN);
    // A paused or an anchored chart drops nothing by age: it keeps the newest samples up to this count.
    if (data.length > KEEP) data.splice(0, data.length - KEEP);
    if (apart !== Boolean(chart.apart)) this.change(chart, { apart });
  }

  // A chart with a channel starts: empty, to follow what arrives, and with `History` filled as below.
  begin(chart) {
    this.data.set(chart.id, []);
    this.listen();
    if (chart.history) this.fill(chart.id);
  }

  // The stored samples of the data window join what the chart holds, in one step and in the order of their
  // numbers. A sample the chart holds already is not added again, so none is drawn twice or left out where
  // the stored ones meet those that arrive; one the read did not give (received before the window, older
  // than the newest `FILL`, not stored) stays. The window is the one of the ground time, whatever time the
  // axis has. A chart that started again, or was filled again, while the stored samples were read is left
  // as it is.
  async fill(id) {
    const data = this.data.get(id);
    const filling = data.filling = {};
    const current = () => (data.filling === filling && this.data.get(id) === data ? this.charts.find((c) => c.id === id) : null);
    const failed = await this.listen();
    const last = this.last;
    if (!current()) return;
    const { selected, span } = current();
    const channel = this.gk.dictionary.telemetryChannels.find((c) => this.channels.get(c.name).includes(selected));
    let note = "";
    try {
      if (last === undefined) throw failed;
      const { records, note: capped } = await stored(this.gk, channel.id, span * 1000, last);
      if (!current()) return;
      const read = new Set(records.map((record) => record.seq));
      this.take(current(), records, data.splice(0, data.length).filter((point) => !read.has(point.seq)));
      note = capped;
    } catch (error) {
      if (!current()) return;
      note = unread(error);
    }
    this.change(current(), { note });
    this.show(current(), undefined, true);
  }

  change(chart, values) {
    const changed = { ...chart, ...values };
    // The picture of a paused chart stays at the time of the pause.
    if ("paused" in values) changed.frozen = this.now({ ...chart, paused: false });
    this.charts = this.charts.map((c) => (c === chart ? changed : c));
    // Another channel, another time, with or without the stored samples: the chart starts again.
    if ("selected" in values || "mode" in values || "history" in values) {
      changed.apart = false;
      changed.note = "";
      this.discard(chart.id);
      if (changed.selected) this.begin(changed);
    } else if (values.span > chart.span && chart.selected && chart.history) {
      // A wider data window reaches stored samples the chart does not hold.
      this.fill(chart.id);
    }
  }

  // The data window is a number of seconds of at least 1, the `min` of its field, which a typed value is not
  // held to: anything else is refused, and the field shows the window that is kept.
  window(chart, field) {
    const span = Number(field.value);
    if (Number.isFinite(span) && span >= 1) this.change(chart, { span });
    else field.value = String(chart.span);
  }

  discard(id) {
    const drawn = this.drawn.get(id);
    if (drawn) drawn.destroy();
    this.drawn.delete(id);
    this.data.delete(id);
    this.views.delete(id);
  }

  // With `Lock Scale`, Pause stops and starts every chart, as on the Python GDS page.
  pause(chart) {
    const paused = !chart.paused;
    const clock = this.gk.clock.now();
    this.charts = this.charts.map((c) => (
      c === chart || (this.locked && c.selected) ? { ...c, paused, frozen: this.now({ ...c, paused: false }, clock) } : c));
  }

  // The present of a chart, where its scrolling axis ends: the clock of the GDS; the newest sample when the
  // flight time is apart from that clock, as for the `chart` widget of the Dashboard; the time of the pause.
  now(chart, clock = this.gk.clock.now()) {
    if (chart.paused) return chart.frozen;
    const data = this.data.get(chart.id);
    return chart.apart && data && data.length ? data.newest : clock;
  }

  // The ranges of a chart become these; a time range is kept as a distance to the present on a scrolling axis,
  // within the data window. With `Lock Scale` the other charts take the time range too.
  view(chart, { x, y }, shared = this.locked, clock = this.gk.clock.now()) {
    const view = this.views.get(chart.id) || {};
    if (y && y[0] < y[1]) view.y = { min: y[0], max: y[1] };
    if (x && x[0] < x[1]) {
      if (chart.mode === "anchored") {
        view.x = { min: x[0], max: x[1] };
      } else {
        const now = this.now(chart, clock);
        const width = Math.min(x[1] - x[0], chart.span * 1000);
        const to = Math.min(0, Math.max(x[1] - now, width - chart.span * 1000));
        view.x = { from: to - width, to };
      }
    }
    this.views.set(chart.id, view);
    this.show(chart, clock, true);
    if (x && shared) this.follow(chart, clock);
  }

  // The other charts take the time range of this one.
  follow(leader, clock = this.gk.clock.now()) {
    const drawn = this.drawn.get(leader.id);
    if (!drawn) return;
    const { min, max } = drawn.scales.x;
    const chosen = Boolean((this.views.get(leader.id) || {}).x);
    for (const chart of this.charts) {
      if (chart === leader || !this.drawn.has(chart.id)) continue;
      if (chosen) {
        // Two scrolling charts whose presents differ share the distance to the present, not the times.
        const moved = leader.mode === "anchored" || chart.mode === "anchored" ? 0 : this.now(chart, clock) - this.now(leader, clock);
        this.view(chart, { x: [min + moved, max + moved] }, false, clock);
      } else if ((this.views.get(chart.id) || {}).x) {
        // The leader is on its first view (after `Reset Zoom`): so are the others, not on a copy of its range.
        delete this.views.get(chart.id).x;
        this.show(chart, undefined, true);
      }
    }
  }

  reset(chart) {
    for (const each of this.locked ? this.charts : [chart]) {
      this.views.delete(each.id);
      this.show(each, undefined, true);
    }
  }

  // ALT and the wheel: over the time axis or the value axis that axis alone, over the plot both, about the pointer.
  wheel(chart, event) {
    const drawn = this.drawn.get(chart.id);
    if (!event.altKey || !drawn) return;
    event.preventDefault();
    const { x, y } = drawn.scales;
    const area = drawn.chartArea;
    const factor = event.deltaY < 0 ? 1 - STEP : 1 + STEP;
    const about = (scale, pixel) => {
      const centre = scale.getValueForPixel(pixel);
      return [centre - (centre - scale.min) * factor, centre + (scale.max - centre) * factor];
    };
    const overTime = event.offsetY > area.bottom;
    const overValue = event.offsetX < area.left;
    this.view(chart, {
      x: overValue && !overTime ? null : about(x, Math.min(Math.max(event.offsetX, area.left), area.right)),
      y: overTime && !overValue ? null : about(y, Math.min(Math.max(event.offsetY, area.top), area.bottom)),
    });
  }

  // SHIFT and a drag move both ranges with the pointer; ALT and a drag select the part of the plot to show.
  press(chart, event) {
    const drawn = this.drawn.get(chart.id);
    if (!drawn || event.button !== 0 || !(event.shiftKey || event.altKey)) return;
    event.preventDefault();
    const canvas = drawn.canvas;
    canvas.setPointerCapture(event.pointerId);
    const { x, y } = drawn.scales;
    const start = { px: event.offsetX, py: event.offsetY, x: [x.min, x.max], y: [y.min, y.max], at: this.now(chart) };
    const panning = event.shiftKey;
    const area = drawn.chartArea;
    const box = panning ? null : document.createElement("div");
    if (box) {
      box.className = "chart-selection";
      Object.assign(box.style, { position: "absolute", background: "var(--accent)", opacity: "0.25", pointerEvents: "none" });
      canvas.parentElement.append(box);
    }
    const inside = (e) => [Math.min(Math.max(e.offsetX, area.left), area.right), Math.min(Math.max(e.offsetY, area.top), area.bottom)];
    const move = (e) => {
      if (panning) {
        const dx = (e.offsetX - start.px) * (start.x[1] - start.x[0]) / (area.right - area.left);
        const dy = (e.offsetY - start.py) * (start.y[1] - start.y[0]) / (area.bottom - area.top);
        // On a scrolling axis the range moved with the clock since the drag began.
        const moved = chart.mode === "anchored" ? 0 : this.now(chart) - start.at;
        this.view(chart, { x: [start.x[0] - dx + moved, start.x[1] - dx + moved], y: [start.y[0] + dy, start.y[1] + dy] });
      } else {
        const [px, py] = inside(e);
        const [sx, sy] = inside({ offsetX: start.px, offsetY: start.py });
        Object.assign(box.style, {
          left: `${Math.min(px, sx)}px`, top: `${Math.min(py, sy)}px`, width: `${Math.abs(px - sx)}px`, height: `${Math.abs(py - sy)}px`,
        });
      }
    };
    const release = (e) => {
      canvas.removeEventListener("pointermove", move);
      canvas.removeEventListener("pointerup", release);
      canvas.removeEventListener("pointercancel", release);
      if (!box) return;
      box.remove();
      const [px, py] = inside(e);
      const [sx, sy] = inside({ offsetX: start.px, offsetY: start.py });
      if (e.type !== "pointerup" || Math.abs(px - sx) < 5 || Math.abs(py - sy) < 5) return;
      const moved = chart.mode === "anchored" ? 0 : this.now(chart) - start.at;
      const scales = { x: drawn.scales.x, y: drawn.scales.y };
      const ends = (scale, a, b) => [scale.getValueForPixel(a), scale.getValueForPixel(b)].sort((m, n) => m - n);
      // The time axis is read as it was when the drag began, moved by the time since.
      const width = start.x[1] - start.x[0];
      const time = (pixel) => start.x[0] + moved + (pixel - area.left) * width / (area.right - area.left);
      this.view(chart, { x: [time(Math.min(px, sx)), time(Math.max(px, sx))], y: ends(scales.y, py, sy) });
    };
    canvas.addEventListener("pointermove", move);
    canvas.addEventListener("pointerup", release);
    canvas.addEventListener("pointercancel", release);
  }

  add(selected = "") {
    const chart = { id: this.next++, selected, mode: "realtime", span: 3600, history: true, paused: false, collapsed: false };
    this.charts = [...this.charts, chart];
    if (selected) this.begin(chart);
  }

  remove(chart) {
    this.discard(chart.id);
    // The canvases move up to the charts that follow: these are drawn again, with their samples.
    for (const drawn of this.drawn.values()) drawn.destroy();
    this.drawn.clear();
    this.charts = this.charts.filter((c) => c !== chart);
  }

  download(blob, name) {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(blob);
    link.download = name;
    link.click();
    URL.revokeObjectURL(link.href);
  }

  // The file of the Python GDS page: the channel of each chart, one per line.
  save() {
    const text = this.charts.map((c) => c.selected).filter(Boolean).join("\n");
    this.download(new Blob([text], { type: "text/plain" }), "current-charts.txt");
  }

  // The samples the chart holds, one per line: the time of its axis (UTC) and the value as the record gives
  // it, not the number plotted, which is rounded beyond 2^53.
  exportData(chart) {
    const lines = this.data.get(chart.id).map((point) => `${new Date(point.x).toISOString()},${point.text}`);
    this.download(new Blob([["time,value", ...lines, ""].join("\n")], { type: "text/csv" }), `${chart.selected}.csv`);
  }

  // The picture of the chart as it is shown.
  exportImage(chart) {
    this.drawn.get(chart.id).canvas.toBlob((blob) => this.download(blob, `${chart.selected}.png`));
  }

  async load(event) {
    const file = event.target.files[0];
    if (!file) return;
    const names = (await file.text()).split(/\s+/).filter(Boolean);
    event.target.value = "";
    const last = this.charts[this.charts.length - 1];
    if (names.length && last && !last.selected) this.remove(last);
    // A name that is no entry gets no chart and is named in a line under the buttons: a channel of the
    // dictionary that is not a number (an enumeration, text, a structure named whole), or no channel at all.
    const channel = (name) => [...this.channels.keys()].some((c) => name === c || name.startsWith(`${c}.`));
    const refused = names.filter((name) => !this.names.includes(name));
    this.uncharted = refused.filter(channel);
    this.unknown = refused.filter((name) => !channel(name));
    for (const name of names) if (this.names.includes(name)) this.add(name);
  }

  updated() {
    for (const chart of this.charts) {
      if (!chart.selected || this.drawn.has(chart.id)) continue;
      const canvas = this.querySelector(`canvas[data-chart="${chart.id}"]`);
      // Set through the style object: the content security policy of the page allows no style attribute.
      Object.assign(canvas.parentElement.style, { height: "16rem", position: "relative", resize: "both", overflow: "hidden" });
      this.drawn.set(chart.id, lineChart(canvas, chart.selected, this.data.get(chart.id)));
      canvas.addEventListener("wheel", (event) => this.wheel(this.charts.find((c) => c.id === chart.id), event), { passive: false });
      canvas.addEventListener("pointerdown", (event) => this.press(this.charts.find((c) => c.id === chart.id), event));
      canvas.dataset.points = "0";
      // Also for a paused chart, which is drawn again after a removal: its samples and its view are the ones it had.
      this.show(chart, undefined, true);
    }
  }

  // Samples older than the data window are dropped; the scrolling axis ends at the present of the chart
  // (`now`: by the clock of the GDS, not the one of this computer), or where zoom and
  // pan have put it. A paused chart is drawn again only when its view is changed.
  show(chart, now = this.gk.clock.now(), changed = false) {
    chart = this.charts.find((c) => c.id === chart.id) || chart;
    const drawn = this.drawn.get(chart.id);
    if (!drawn || (chart.paused && !changed)) return;
    now = this.now(chart, now);
    const data = this.data.get(chart.id);
    const scrolling = chart.mode !== "anchored";
    if (scrolling && !chart.paused) {
      const kept = data.findIndex((point) => point.x >= now - chart.span * 1000);
      data.splice(0, kept < 0 ? data.length : kept);
    }
    const view = this.views.get(chart.id) || {};
    const { x, y } = drawn.options.scales;
    if (scrolling) {
      x.min = now + (view.x && "from" in view.x ? view.x.from : -SHOWN);
      x.max = now + (view.x && "to" in view.x ? view.x.to : 0);
    } else {
      x.min = view.x && "min" in view.x ? view.x.min : undefined;
      x.max = view.x && "max" in view.x ? view.x.max : undefined;
    }
    y.min = view.y ? view.y.min : undefined;
    y.max = view.y ? view.y.max : undefined;
    paint(drawn);
    drawn.update("none");
    const canvas = drawn.canvas;
    canvas.dataset.points = String(data.length);
    canvas.dataset.first = data.length ? String(data[0].y) : "";
    canvas.dataset.from = String(drawn.scales.x.min);
    canvas.dataset.to = String(drawn.scales.x.max);
    canvas.dataset.now = String(now); // the present of this drawing: what a scrolling range is measured from
    canvas.dataset.low = String(drawn.scales.y.min);
    canvas.dataset.high = String(drawn.scales.y.max);
    canvas.dataset.zoomed = String(Boolean(view.x || view.y));
  }

  scroll() {
    const now = this.gk.clock.now();
    for (const chart of this.charts) if (chart.mode !== "anchored") this.show(chart, now);
    // With `Lock Scale` every chart keeps the time range of the first one.
    const first = this.charts.find((chart) => this.drawn.has(chart.id));
    if (this.locked && first) this.follow(first, now);
  }

  render() {
    // `selected` on the option, not `value` on the list: the value of a list drawn for the first time is set
    // before its options exist, and is lost.
    const options = (selected) => this.names.map((name) => html`<option value=${name} ?selected=${name === selected}>${name}</option>`);
    return html`
      <h2>Charts</h2>
      <div class="toolbar">
        <button class="action" id="chart-add" @click=${() => this.add()}>Add Chart</button>
        <button id="chart-lock" class=${this.locked ? "active" : ""} aria-pressed=${this.locked ? "true" : "false"}
          @click=${() => { this.locked = !this.locked; }}>Lock Scale</button>
        <button id="chart-open" @click=${() => this.querySelector("#chart-load").click()}>Load</button>
        <input id="chart-load" type="file" hidden @change=${(e) => this.load(e)}>
        <button id="chart-save" @click=${() => this.save()}>Save</button>
        <button id="chart-help" aria-expanded=${this.help ? "true" : "false"} @click=${() => { this.help = !this.help; }}>Help</button>
      </div>
      ${this.uncharted.length ? html`<p id="chart-uncharted" class="note" role="alert">Not loaded, a channel that is not a number cannot be charted: ${this.uncharted.join(", ")}</p>` : ""}
      ${this.unknown.length ? html`<p id="chart-unknown" class="note" role="alert">Not loaded, no such channel in the dictionary: ${this.unknown.join(", ")}</p>` : ""}
      ${this.help ? html`<div id="chart-help-text" class="note">
        <p><b>Zoom in and out</b> by holding <b>ALT</b> and using mouse wheel to scroll while hovering over an axis</p>
        <p><b>Zoom in</b> by holding <b>ALT</b> and clicking and dragging a selection on the chart</p>
        <p><b>Pan</b> by holding <b>SHIFT</b> and clicking and dragging the chart</p>
        <p><b>Change size</b> by clicking and dragging the icon at the bottom right of the chart box</p>
        <p><b>Data Window</b> is the seconds of samples a scrolling chart keeps: it shows the last 60 s, and zooming out or panning reaches the rest. Realtime (anchored) keeps every sample it is given</p>
        <p><b>History</b> starts a chart with the samples the GDS stored during its data window, then follows those that arrive; without it a chart plots only what arrives from the moment it is chosen</p>
        <p><b>Time Modes:</b></p>
        <p><b>Realtime</b> - Chart scrolls and displays data using channel timestamps (scrolling based off of workstation time)</p>
        <p><b>Realtime (anchored)</b> - No scrolling, chart redraws and centers around all data points using channel timestamp</p>
        <p><b>Earth Received Time</b> - Chart scrolls and displays data using ground station receive time</p>
      </div>` : ""}
      ${this.charts.map((chart) => html`
        <div class="chart" data-chart-box=${chart.id}>
          <div class="toolbar chart-header">
            <span class="chart-title">${chart.selected}</span>
            <button class="chart-collapse" aria-expanded=${chart.collapsed ? "false" : "true"}
              @click=${() => this.change(chart, { collapsed: !chart.collapsed })}>${chart.collapsed ? "Expand" : "Collapse"}</button>
            <button class="chart-remove" @click=${() => this.remove(chart)}>Remove</button>
          </div>
          <div class="chart-body" ?hidden=${chart.collapsed}>
          <div class="toolbar">
            <select class="chart-channel" aria-label="Channel" .value=${chart.selected}
              @change=${(e) => this.change(chart, { selected: e.target.value })}>
              <option value="" ?selected=${!chart.selected}>Select a Channel</option>${options(chart.selected)}
            </select>
            <label for="chart-span-${chart.id}">Data Window:</label>
            <input class="chart-span" id="chart-span-${chart.id}" type="number" min="1" .value=${String(chart.span)}
              title="Seconds of samples a scrolling chart keeps, and of stored samples a chart starts with: how far zooming out or panning reaches. It shows the last 60 s until it is zoomed. Realtime (anchored) keeps every sample it is given"
              @change=${(e) => this.window(chart, e.target)}>
            <label for="chart-span-${chart.id}">(S)</label>
            <label>Time: <select class="chart-mode" .value=${chart.mode}
              @change=${(e) => this.change(chart, { mode: e.target.value })}>
              ${MODES.map(([mode, title]) => html`<option value=${mode}>${title}</option>`)}
            </select></label>
            <label title="Start with the samples the GDS stored during the data window; without it, plot only what arrives from now on"><input class="chart-history" type="checkbox" .checked=${chart.history}
              @change=${(e) => this.change(chart, { history: e.target.checked })}> History</label>
            <button class="chart-pause" ?disabled=${!chart.selected}
              @click=${() => this.pause(chart)}>${chart.paused ? "Resume" : "Pause"}</button>
            <button class="chart-reset" ?disabled=${!chart.selected} @click=${() => this.reset(chart)}>Reset Zoom</button>
            <button class="chart-export-data" ?disabled=${!chart.selected} title="Save the samples of the chart as CSV"
              @click=${() => this.exportData(chart)}>Export Data</button>
            <button class="chart-export-image" ?disabled=${!chart.selected} title="Save the picture of the chart as PNG"
              @click=${() => this.exportImage(chart)}>Export Image</button>
          </div>
          ${chart.apart ? html`<p class="note chart-apart">The flight time of these samples is not the time of the GDS clock: the chart ends at its newest sample, not at the present. Earth Received Time plots them by their time of arrival.</p>` : ""}
          ${chart.note ? html`<p class="note chart-history-note">${chart.note}</p>` : ""}
          ${chart.selected ? html`<div class="chart-area"><canvas data-chart=${chart.id}></canvas></div>` : ""}
          </div>
        </div>`)}`;
  }
}

customElements.define("charts-tab", ChartsTab);

// The widget type `chart` of the Dashboard tab (docs/dashboard.md): {"type": "chart", "channel": "name",
// "title": "...", "window": 60, "history": true}. One entry of the Charts tab, plotted over the last `window`
// seconds of flight time before its newest sample (the clock of the flight software need not be the one of
// this computer), and never more than `KEEP` samples. It starts with the samples the GDS stored during the
// last `window` seconds (the newest `FILL` of them), or with `"history": false` empty, then follows the
// samples that arrive.
class ChartWidget extends HTMLElement {
  connectedCallback() {
    const { channel, title, window, history } = this.options;
    const channels = this.gk.dictionary.telemetryChannels || [];
    const owner = channels.find((c) => entries(this.gk.types.resolve(c.type), c.name).includes(channel));
    if (!owner) {
      const problem = document.createElement("div");
      problem.className = "widget-problem";
      problem.textContent = `No such numeric channel in the dictionary: ${JSON.stringify(channel)}`;
      this.replaceChildren(problem);
      return;
    }
    const heading = document.createElement("div");
    heading.className = "widget-title";
    heading.textContent = typeof title === "string" && title ? title : channel;
    const area = document.createElement("div");
    area.className = "widget-chart";
    const canvas = area.appendChild(document.createElement("canvas"));
    const note = document.createElement("div");
    note.className = "note";
    this.replaceChildren(heading, note, area);
    const span = (typeof window === "number" && window > 0 ? window : SHOWN / 1000) * 1000;
    const data = [];
    this.chart = lineChart(canvas, channel, data);
    // `accept` and `draw` are properties so that tests/browser/test_dashboard.py can give samples and draw at once.
    this.draw = () => {
      const newest = data.length ? data.newest : this.gk.clock.now();
      const kept = data.findIndex((point) => point.x >= newest - span);
      data.splice(0, Math.max(kept, data.length - KEEP));
      Object.assign(this.chart.options.scales.x, { min: newest - span, max: newest });
      paint(this.chart);
      this.chart.update("none");
      canvas.dataset.points = String(data.length);
    };
    const accept = this.accept = (records) => {
      const samples = records.filter((record) => record.body.name === owner.name && record.flight_time);
      add(data, samples.map((record) => ({ x: flightMillis(record), y: number(record, channel) })).filter((point) => point.y !== null), span);
    };
    // The stored samples up to the last record the GDS had broadcast, then every record after it. The widget
    // says when there were more of them than it starts with, or when they could not be read. A widget shown
    // again has another canvas: this reading is then not its own.
    this.gk.api.get("/status").then(async ({ cursor }) => {
      if (history !== false) note.textContent = await stored(this.gk, owner.id, span, cursor).then((read) => (accept(read.records), read.note), unread);
      return cursor;
    }, (error) => {
      if (history !== false) note.textContent = unread(error);
    }).then((cursor) => {
      if (canvas.isConnected) this.stop = this.gk.records.follow({ kinds: [KIND], afterSeq: cursor }, accept);
    });
    this.timer = setInterval(this.draw, 1000);
    this.draw();
  }

  disconnectedCallback() {
    clearInterval(this.timer);
    if (this.stop) this.stop();
    if (this.chart) this.chart.destroy();
  }
}
customElements.define("gk-widget-chart", ChartWidget);

export default { element: "charts-tab", live: true };
