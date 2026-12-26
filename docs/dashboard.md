# Dashboard

The Dashboard tab shows a page of live widgets laid out by a definition file: channel values, events, charts,
command buttons and forms, arranged with text, boxes, rows and tabs.

- `Load` reads a definition from a file of the workstation. A file that is not a definition is
  refused with the reason, and the dashboard shown stays. Widgets may be nested 32 deep.
- The dashboard last loaded is kept by the browser and shown again when the page is opened. `Save` gives the
  file back; `Close` forgets it.

[`examples/ref-dashboard.json`](../examples/ref-dashboard.json) is a dashboard for the `Ref` deployment.

## The definition file

The file is JSON: data that names widgets and their options. It holds no code and no markup. Every text of it is
shown as text, a widget is made only for a type that the GDS has, and the page runs under its Content Security
Policy as every other tab. The XML dashboards of `fprime-gds` are not read.

```json
{
  "title": "Ref overview",
  "widgets": [
    {"type": "text", "text": "Signal generator 1"},
    {"type": "row", "widgets": [
      {"type": "channels", "channels": ["Ref.SG1.Output", "Ref.SG1.Type"]},
      {"type": "chart", "channel": "Ref.SG1.Output"}
    ]},
    {"type": "command", "command": "Ref.SG1.Toggle", "label": "Start or stop"}
  ]
}
```

`title` is optional. `widgets` is a list of widgets, shown one under the other. A widget is an object with a
`type` and the options of that type:

| Type | Options | Shows |
| --- | --- | --- |
| `text` | `text` | The text, with its line breaks. |
| `box` | `title` (optional), `widgets` | A frame with a title around its widgets. |
| `row` | `widgets` | Its widgets side by side; they wrap on a narrow page. |
| `tabs` | `tabs`: a list of `{"title", "widgets"}` | One list of widgets at a time. |
| `channels` | `title` (optional), `channels`: a list of channel names | A table of the latest sample of each channel: name, flight time, value. When the latest values cannot be read, the widget says so and shows the samples received from then on. |
| `events` | `title`, `rows` (10), `severities`: a list such as `["WARNING_HI", "FATAL"]`, `component` (all optional) | The last `rows` events since the dashboard was shown, newest first; all of them unless severities or a component are named. |
| `chart` | `channel`, `title` (optional), `window`: seconds (60), `history`: `true` or `false` (`true`) | The channel plotted over the last `window` seconds of flight time before its newest sample. With `history` the chart starts with the samples the GDS received in the last `window` seconds (the newest 50,000 at most, which it says when there were more), then plots those that arrive; without, it plots those that arrive only. A sample earlier than the newest one by more than `window` (a flight clock that stepped back) starts the chart again from it. A member of a structure or an array is named as in the Charts tab: `ComCcsds.comQueue.comQueueDepth.1`. |
| `command` | `command`, `label` (optional), `args` (optional): a list of values | A button that sends the command. With `args`, these are the arguments. A value of `args` is a number, a text, a list or an object, as in the body of `POST /commands`; a whole number beyond 2^53 and `-0.0` are written as text (`"18446744073709551615"`, `"-0.0"`), because the page cannot hold them as numbers: a definition that has one as a number is refused. Without, the widget has one input per argument of the command. An array or structure argument is typed as JSON text, as its input says: `["ONE", "TWO"]`, `{"firstChoice": "ONE", "secondChoice": "TWO"}`. The Command String syntax of the Commanding tab is not read here. A string argument may be left empty. |

Names are the full names of the dictionary. A widget that cannot be shown (an unknown type, a command or a channel
that the dictionary does not have) is a box that says so; the other widgets work.

## A widget type of a project

A widget type `name` is the custom element `gk-widget-name`. A plugin adds a type by serving a module that
defines the element. Before the element is put in the page it is given two properties:

- `gk`: the object every tab receives (records, dictionary, status, API, formatting);
- `options`: the object of the widget in the definition file. It comes from a file: check it, and show it as text.

```js
// ui/link-widget.js: {"type": "link-state", "label": "Radio"}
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
```

The plugin registers the module as a UI bundle without a title, which the page loads without showing a tab:

```rust
reg.add_tab(UiBundle { tab_id: "link-widget", title: None, order: 0, module: "link-widget.js", files: &FILES })
```

[`examples/browser-gds`](../examples/browser-gds) is a GDS built with this widget; the browser check loads a
dashboard that names it. A tab module can define a widget type too: the `chart` type is defined by the Charts
plugin, and a GDS built without that plugin shows the box of an unknown type in its place.
