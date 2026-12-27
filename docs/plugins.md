# Writing plugins

A project adapts `fprime-gk` by building its own binary: the stock plugins, minus those it does not want, plus its
own. Nothing is loaded at run time. This page follows [`examples/custom-gds`](../examples/custom-gds), a
project binary of about 300 lines that the checks build and run. The code blocks of this page are taken from
it. The traits are in [`crates/groundkit-core/src/plugin.rs`](../crates/groundkit-core/src/plugin.rs); the place of each
in the data path is in [architecture.md](architecture.md).

A plugin starts with `use groundkit::core::prelude::*;`. The prelude
([`crates/groundkit-core/src/lib.rs`](../crates/groundkit-core/src/lib.rs)) is the plugin interface: the traits, what
they take and give, records and their kinds, and the third-party crates they are written with. Whatever else
`groundkit-core` exports serves the stock binary and may change without notice, `groundkit::core::testing` excepted
([What is stable](#what-is-stable)).

## A project binary

The project depends on the crate `groundkit` and composes its plugins in a function (`examples/custom-gds/src/lib.rs`):

```toml
# Cargo.toml
[dependencies]
groundkit = { git = "https://github.com/thomas-bc/fprime-groundkit", tag = "v0.1.0" }
groundkit-framing-ccsds = { git = "https://github.com/thomas-bc/fprime-groundkit", tag = "v0.1.0" }
# For an adapter (`tokio::net`, `tokio::io`) and for the tests (`#[tokio::test]`):
tokio = { version = "1", features = ["net", "io-util", "macros", "rt-multi-thread"] }
```

The second line is for a project that names something of a stock plugin, as the decoder below does. The crates are
not on crates.io: a tag is a [release](https://github.com/thomas-bc/fprime-groundkit/releases),
`rev = "<commit>"` in its place takes any commit (also while no release has that tag), and
`path = "<checkout>/crates/groundkit"` a checkout on this machine. Every `groundkit` and `groundkit-*` line
has the same tag: with two, Cargo builds two versions of `groundkit-core`, and a plugin of one is not a plugin
of the other.

```rust
pub fn gds() -> groundkit::GdsBuilder {
    groundkit::Gds::builder()
        .with_defaults()
        .without("channels")
        // charts needs the channel records: the GDS refuses to start with one and not the other.
        .without("charts")
        .with(StationFramingPlugin)
        .with(CameraPlugin)
        .with(NotesPlugin)
        .with(FaultyPlugin)
}
```

`main` is `custom_gds::gds().run()`. `with_defaults()` is every stock plugin, `without(name)` omits one by the
name of its manifest, `with(plugin)` adds one. `replace(name, plugin)` puts a plugin in the place of a stock one, and `override_decoder(decoder)` replaces
the stock decoder that has the same match rule. The binary has the command line of `fprime-gk`: `run`, `check`, and
the subcommands of its plugins. `groundkit::core` re-exports `groundkit-core` and the third-party crates that appear in
its traits (`axum`, `clap`, `serde_json`, `bytes`, `async_trait`), so a project needs no other line for them;
it names `tokio` itself where its own code uses it. Where an excerpt below is of a stock plugin and says
`groundkit_core::`, a project writes `groundkit::core::`.

```
cargo run -p custom-gds --bin custom-gds -- check --dictionary tests/data/dictionary.json
```

prints what would start: the dictionary, the adapter, the framing layers, the storage, the address of the
server, each plugin with its options, the record kinds, the plugin routes, the tabs and the subcommands.

## A plugin

```rust
pub struct NotesPlugin;

impl Plugin for NotesPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { name: "notes", version: env!("CARGO_PKG_VERSION"), ..Default::default() }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        // ...
        reg.add_subcommand(Arc::new(KindsCommand))
    }
}
```

`register` declares what the plugin brings and does no I/O. Every `add_*` fails when another plugin already
registered the same name (record kind, adapter, framing layer or profile, request kind, storage, route prefix,
tab, subcommand), and the error names both plugins: `cargo run -p custom-gds --bin conflict` shows it. So does
an option whose argument `--<plugin>-<name>` is an option of the core, of `run` or of `check` (an option `app`
of a plugin `no`): the error names the plugin and `core`.

The manifest also holds:

- `options`: each `OptionSpec { name, help, default, secret }` of plugin `p` is `--p-name` on the command line,
  `name` under `[plugins.p]` in the configuration file, and `cfg.get("name")` in the plugin. A key the manifest
  does not declare is refused. `cfg.get` gives the text of the value (`Option<String>`), whatever its type in the
  file; `cfg.parse::<T>("name")` gives a `T` and an error that names the option (without the value when the option
  is secret), `cfg.parse_optional` the same for an option without a default. `reg.add_option_check(check)` refuses
  a bad value before anything is opened: `check` is an
  `Arc<dyn Fn(&PluginConfig, &Startup) -> Result<()> + Send + Sync>`, and `add_option_check` returns nothing.
- `requires_kinds`, `requires_routes`: the record kinds and route prefixes the plugin cannot work without. The
  GDS refuses to start when one is missing and says which plugin to disable too.

Things that are built from the options (adapters, decoders, encoders, handlers) are registered as a factory,
`Arc<dyn Fn(&PluginConfig) -> Result<Box<dyn ...>>>`.

## A record kind

Whatever a plugin shows or stores is a record of a kind it registers:

```rust
reg.add_kind(KindSpec {
    fields: &[FieldSpec { name: "author", pointer: "/author", ty: FieldType::Text }],
    text_fields: &["/text"],
    ..KindSpec::new(NOTE, "A note written by an operator")
})?;
```

The identifier is `<namespace>.<name>`; `fprime`, `raw` and `gk` are those of the stock plugins. `fields` are
the body fields a client may filter on (`filter=author:eq:me`), `text_fields` the ones the `text` parameter
searches; both are JSON pointers into the body. From then on storage, `GET /api/v1/records?kind=example.note`,
the stream and the Python client carry the kind with no other code.

## A decoder

A decoder says which packets it takes and turns one packet into records (`CameraPlugin` in the example):

```rust
impl Decoder for CameraDecoder {
    /// Any packet of the camera's application identifier, whatever its first bytes are.
    fn matches(&self) -> PacketMatch {
        PacketMatch {
            packet_type: None,
            meta: vec![(groundkit_framing_ccsds::META_APID.into(), MetaValue::U64(self.apid))],
        }
    }

    /// Packet: exposure number (32 bits), temperature in tenths of a degree (16 bits, signed).
    fn decode(
        &self,
        packet: &[u8],
        _: &PacketMeta,
        _: &Dictionary,
    ) -> std::result::Result<Vec<NewRecord>, DecodeError> {
        let [a, b, c, d, high, low] = *packet else {
            return Err(DecodeError(format!("a camera packet has 6 bytes, not {}", packet.len())));
        };
        let exposure = u32::from_be_bytes([a, b, c, d]);
        let temperature = f64::from(i16::from_be_bytes([high, low])) / 10.0;
        Ok(vec![NewRecord {
            id: Some(exposure),
            raw: groundkit::core::bytes::Bytes::copy_from_slice(packet),
            ..NewRecord::new(CAMERA, json!({"temperature": temperature}))
        }])
    }
}
```

registered with `reg.add_decoder`, which takes a factory: `CameraPlugin::register` builds the decoder from
the option `apid`.

- A match rule is a packet type (the first field of an F Prime packet), metadata set by the framing layers
  (here the application identifier of the Space Packet), or both. A packet type is written
  `packet_type: Some(PacketType(0x10))`; `PacketType::EVENT` and the like name the ones of F Prime. A rule with metadata wins over a packet type
  alone. Two rules that can take the same packet with equal precedence stop the start, naming both plugins.
- The constants of `PacketType` are the values of F Prime as distributed. A rule that names one takes the
  packets of the value the dictionary gives that type in `ComCfg.Apid`; an encoder writes
  `PacketType::COMMAND.in_dictionary(dict)`.
- The `packet` a decoder is given starts with the packet type field.
- A decoder may return several records for one packet; `raw` of each is the bytes of that item.
- An error, or a panic, becomes a `gk.decode_error` record with the reason and the packet. The link goes on.
- Put the text to show in the body: an old run is displayed from what was stored.

## An encoder

An encoder checks a request of one kind against the dictionary and returns the packet to send and the body of
the record published for the send, accepted or not ([architecture.md](architecture.md#sending)). The example
has none; this is the one of `plugins/commands`:

```rust
impl Encoder for CommandEncoder {
    fn request_kind(&self) -> &'static str {
        REQUEST
    }

    fn record_kind(&self) -> &'static str {
        KIND
    }

    /// Packet: packet type, opcode, arguments in declaration order.
    fn encode(&self, request: &Value, dict: &Dictionary) -> Result<Encoded, ValidationError> {
        let name = request["name"].as_str().ok_or_else(|| ValidationError("\"name\" is missing".into()))?;
        let command = dict.encode_command(name, &request["args"]).map_err(|e| ValidationError(e.0))?;
        // ...
        Ok(Encoded {
            packet: packet.into(),
            id: Some(command.opcode),
            body: kinds::write(&CommandBody {
                name: name.into(),
                opcode: command.opcode,
                args: command.args.into(),
                ..Default::default()
            }),
            meta: Default::default(),
        })
    }
}
```

It is registered with `reg.add_encoder(REQUEST, Arc::new(|_| Ok(Box::new(CommandEncoder))))`, and a route of
the plugin sends a request with `ctx.uplink.send_within(REQUEST, &request, client, within)`: `within` is a
`Duration`, and the result holds the `seq` of the record of the send. A
`ValidationError` is the reason of a record with `outcome: rejected`, and nothing is sent.

## A handler

A handler is a task that receives the records of the kinds it names and may publish records or send packets:
the uplink queue, the downlink writer and the data product index are handlers.

```rust
#[async_trait]
impl Handler for FaultyHandler {
    fn subscription(&self) -> Filter {
        Filter { kinds: vec![NOTE.into()] }
    }

    async fn run(self: Box<Self>, mut ctx: Context, mut records: RecordStream) -> Result<()> {
        loop {
            tokio::select! {
                _ = ctx.shutdown.cancelled() => return Ok(()),
                record = records.next() => match record {
                    Some(record) => assert!(record.body["text"] != "panic", "a note said panic"),
                    None => return Ok(()),
                },
            }
        }
    }
}
```

A handler must end when `ctx.shutdown.cancelled()` completes: the stop waits 2 s for one that does not,
aborts it, and then has no time to write the text logs.

`Context` is what a plugin works with: `dictionary`, `records` (publish, query, latest), `uplink` (send a
request or a packet), `status` (the state and counters of the plugin, and `link()`, the `LinkState` of the flight link), `config` (its options), `run_dir` (the
log directory of the run: write files under it), `stored_dir` (of a GDS started with `--replay` or `--read-only`, the directory of the database it serves: read there, never write) and `shutdown`. On such a GDS `ctx.uplink.read_only()` is true and every send is refused with `SendError::ReadOnly`. To send, a handler calls
`ctx.uplink.send_packet(&packet, &PacketMeta::default(), "my-plugin", true).await`: the encoded packet, the
metadata for the framing layers, the name recorded as the client, and whether the bytes are kept in the `raw.sent`
record. It gives the sequence number of that record or a `SendError`, which `?` does not turn into the `Error` of
a handler: map it (`.map_err(|e| Error::Config(e.to_string()))`) or handle it. A handler that panics is reported as a
`gk.plugin_fault` record and in the status; the rest of the GDS keeps running, which the example shows with a
note that says `panic`.

Plugin code must not block. A handler and a route are tasks of the runtime that serves the API: one that
waits (a lock, a blocking read, `std::thread::sleep`, a long computation) without an `.await` holds a thread of
it and cannot be aborted. Use the asynchronous calls of `tokio`, or `tokio::task::spawn_blocking`, and end when
`ctx.shutdown.cancelled()` completes. A decoder and a framing layer are called on the task of the link,
between two reads: while one is inside a call nothing is received, so they compute and return. The GDS does
not detect a call that blocks; it only bounds the stop, at 5 s
([architecture.md](architecture.md#start-stop-and-faults)).

A handler that reads slower than records arrive is given the stored records it missed again, none from
before it subscribed. Records of a
transient kind are not stored: those it missed are lost to it, which the status says (a warning and the
counter `subscriber_lagged`).

A handler may publish a record of a stock kind. A channel computed on the ground from another one (what a
data handler plugin of the Python GDS does) is a handler that subscribes to `fprime.channel`, keeps the records
whose `body["name"]` is the source channel, and publishes an `fprime.channel` record of its own:

- `id`: the identifier of the derived channel. The Channels tab shows under a channel the latest record with
  its identifier.
- `body`: `name` (the qualified name of the derived channel, which the Charts tab and `fprime-gk channels` read),
  `value` (the value as JSON) and `display_text` (the text shown when the channel has a format).
- `flight_time`: the one of the source record, so that both have the same time.

The page lists the channels of the dictionary: give the derived channel a definition in a dictionary of its
own and merge it into the one of the flight software with `fprime-gk merge-dictionary --permissive`, then run with
the merged dictionary. `fprime-gk channels --json` prints the records of the stock channels to compare with.

## A route

```rust
let router = axum::Router::new().route("/", get(list_notes).post(add_note));
reg.add_routes(Routes { prefix: "notes", router })?;
// ...
/// `POST /api/v1/notes {"text": ..., "author": ...}`: store a note.
async fn add_note(State(ctx): State<Context>, Json(body): Json<Value>) -> std::result::Result<Json<Value>, ApiError> {
    groundkit::core::only_members(&body, &["text", "author"])?;
    let text = body["text"].as_str().ok_or_else(|| ApiError::bad_request("\"text\" is missing"))?;
    let author = body["author"].as_str().unwrap_or("unknown");
    let seq = ctx.records.publish(NewRecord::new(NOTE, json!({"text": text, "author": author}))).await?;
    Ok(Json(json!({"seq": seq.to_string()})))
}
```

The routes are served under `/api/v1/notes`. Every handler gets the `Context` of its plugin as `axum` state.
Return `ApiError` for a refusal: it is the error body of every route ([api.md](api.md#errors)). The body size
limit, the conversion of a panic into a 500 and the security headers are applied by the shell around every
plugin route, as is the refusal of a request for another host or from a page of another site
([api.md](api.md)). There is no sign-in: a route that changes something is open to every program that can
reach the GDS. A prefix is one segment of `a-z`, `0-9` and `-` that is no route of the core.

A route takes no query parameter unless the plugin declares them, after `add_routes`, with the method and the
path under `/api/v1` as the router writes it: `reg.add_query(Method::GET, "/notes/{id}", &["format"])?`. The
shell answers 400 to a request with any other parameter before the handler is called, so the notes routes
above refuse `?author=x`; the handler still reads and checks the values. A JSON body is the handler's:
`only_members` refuses a body that is not an object or has a member the route does not read, which would
otherwise look applied.

## A tab

The module is a file of the plugin crate, embedded in the binary:

```rust
const NOTES_FILES: &[(&str, &[u8])] = &[("notes.js", include_bytes!("../ui/notes.js"))];
// ...
reg.add_tab(UiBundle {
    tab_id: "notes",
    title: Some("Notes"),
    order: 100,
    module: "notes.js",
    files: NOTES_FILES,
})?;
```

The module defines a custom element:

```js
// ui/notes.js
class NotesTab extends HTMLElement {
  connectedCallback() {
    const list = document.createElement("ul");
    this.replaceChildren(list);
    this.stop = this.gk.records.follow({ kinds: ["example.note"], afterSeq: 0 }, (records) => {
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
```

and ends with its default export, which names that element: the last line of
[`examples/custom-gds/ui/notes.js`](../examples/custom-gds/ui/notes.js).

- The contract is the default export and the custom element. The shell sets `element.gk` before the element is
  put in the page; its members are listed in [architecture.md](architecture.md#the-page).
- The files are served under `/ui/plugins/<tab_id>/`. Import Lit from `/ui/lit.js` if you want it; plain
  JavaScript works as well. Scripts and styles from other hosts are refused by the content security policy.
- Put values in the page as text (`textContent`, Lit templates), never as HTML.
- For a table, use `<gk-table>`: give it `name`, `columns` and `rows` and it brings the filter, sorting, paging,
  column choice and CSV export of every other tab. Its properties are described at the top of
  [`crates/groundkit-shell/ui/table.js`](../crates/groundkit-shell/ui/table.js).
- Use the variables of `/ui/shell.css` for colours (`var(--text)`, `var(--panel)`, `var(--border)`,
  `var(--accent)`, `var(--bad)`, `var(--good)`), so the tab follows the light and the dark theme.
- A button, an input and a select of a tab take the look of the page without a class. Add `class="action"` to
  the one button a tab is there for: it alone is filled with the accent. For a box of your own, use
  `var(--radius)` for its corners, `var(--control-height)` for the height of a control and
  `var(--control-border)` for the border of a control (darker than `--border`, to be seen against the page).
- Sub-tabs of a tab: buttons with `role="tab"` in a `<div class="subtabs" role="tablist">`; the one with `aria-selected="true"` is filled like the tab
  shown of the page. The colour is `var(--highlight)`, with `var(--on-highlight)` for the text on it.
- The `hidden` attribute hides an element in every tab, whatever `display` a rule of yours gives it: the page
  has `[hidden] { display: none !important; }`.
- Add `live: true` to the default export when the tab only makes sense on the live GDS; the shell then shows
  the reason in its place while a stored run is displayed. Otherwise read `gk.run` and use
  `gk.records.follow`, which reads the run shown. A kind that no plugin of the binary registers is left
  out of what is followed: a tab works in a composition without the plugin of a kind it also shows.
  With `keep: n` beside `afterSeq: 0`, the followers of the same kinds share one reading of the run, of which
  the page holds the last `n` records: a follower that starts later receives those first. The header and the
  Events tab read the events so.
- Call the API with `gk.api.get(path)` and `gk.api.post(path, body, query)`, not `fetch`: they name the
  live run to the server, so that a page left open across a restart does not act on the new run.
- `order` places the tab; `[tab_order]` in the configuration file overrides it. A name
  of `[tab_order]` must be a tab of the binary that reads the file: a file that orders the tab of a project is
  refused by the stock `fprime-gk`. A `UiBundle` with
  `title: None` has no tab: its module is loaded for what it defines.
- A module that fails to load, or an element that throws, is replaced by an error panel naming the plugin. So is
  a module that is not read, or whose `setup` has not ended, 10 seconds after the page asked for it. A column
  of a `<gk-table>` whose `text`, `cell` or `rank` throws for a row shows `(cannot be shown)` in that cell.

## A dashboard widget

A widget type `name` of a dashboard definition is the custom element `gk-widget-name`. A plugin adds a type
by serving a module that defines the element, with a `UiBundle` without a title
([`examples/browser-gds`](../examples/browser-gds)):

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

The Dashboard sets `gk` and `options` (the object of the widget in the definition file) before the element is
put in the page. `options` comes from a file: check it and show it as text. A definition that names a type no
element defines shows a box that says so. The browser check loads a dashboard with this widget.
The definition format is in [dashboard.md](dashboard.md).

## A framing layer

A layer turns bytes into packets and packets into bytes (`StationFramingPlugin` in the example):

```rust
fn register(&self, reg: &mut Registry) -> Result<()> {
    // Built at start from the options: a station that is not a number stops `run` and `check`.
    reg.add_framing_layer(
        "station",
        Arc::new(|cfg, _| Ok(Arc::new(StationFraming { station: cfg.parse("station")? }))),
    )?;
    // Outermost first: station frames carry F Prime frames.
    reg.add_framing_profile("station-fprime", &["station", "fprime"])
}
// ...
impl FramingLayer for StationFraming {
    fn deframer(&self, _: &PeerInfo) -> Box<dyn Deframe> {
        Box::new(StationDeframer)
    }
    fn framer(&self) -> Box<dyn Frame> {
        Box::new(StationFramer { station: self.station })
    }
}
// ...
impl Deframe for StationDeframer {
    fn deframe(&mut self, input: &mut BytesMut, out: &mut Vec<Deframed>) -> Result<()> {
        loop {
            // Drop whatever precedes the next marker.
            let start = input.windows(2).position(|w| w == MARKER).unwrap_or(input.len().saturating_sub(1));
            if start > 0 {
                out.push(Deframed::Discarded {
                    bytes: input.split_to(start).freeze(),
                    reason: "no station marker".into(),
                });
            }
            if input.len() < HEADER {
                return Ok(());
            }
            let length = u16::from_be_bytes([input[3], input[4]]) as usize;
            if input.len() < HEADER + length {
                return Ok(());
            }
            // The station number becomes packet metadata, which decoders can match on.
            let meta = PacketMeta::default().with("station", MetaValue::U64(input[2].into()));
            input.advance(HEADER);
            out.push(Deframed::Packet { bytes: input.split_to(length).freeze(), meta });
        }
    }
}
// ...
impl Frame for StationFramer {
    fn frame(&mut self, packet: &[u8], _: &PacketMeta, out: &mut BytesMut) -> Result<()> {
        let length =
            u16::try_from(packet.len()).map_err(|_| Error::Invalid("frame too long for a station frame".into()))?;
        out.put_slice(&MARKER);
        out.put_u8(self.station);
        out.put_u16(length);
        out.put_slice(packet);
        Ok(())
    }
}
```

- A layer is registered as a factory (`FramingFactory`), called once at start with the options of the plugin
  and the dictionary. An error it returns stops `run` and `check`.
- The dictionary it gets is the one of the run (`&Dictionary`): `commands`, `events`, `channels`, the named
  `types`, and `json`, the file as loaded. A layer that needs a constant of the project reads it there
  (`dict.json["constants"]`, a list of objects with `qualifiedName` and `value`) and returns an error that names
  the constant when the dictionary does not have it. An adapter factory gets the options only.
- `deframe` takes what it can from `input` and leaves the rest for the next call. It pushes
  `Deframed::Packet { bytes, meta }` for each unit and `Deframed::Discarded { bytes, reason }` for what it
  skips; discarded bytes are recorded as `raw.discarded`.
- `meta` is how a layer tells decoders what it knows (a station number, an application identifier).
- For a frame that ends with the CRC-32 of the F Prime frame, `groundkit::core::crc32(bytes)` computes it (the
  one of zlib). It is outside the prelude ([What is stable](#what-is-stable)).
- A profile is a name and a list of layer names. A project that wraps the stock framing registers its layer and
  a profile naming the stock layers beside it; it re-implements nothing. `--framing station-fprime` selects it.
- The stock layers are `fprime` (plugin `framing-fprime`) and `ccsds-tm-tc`, `ccsds-space-packet`,
  `ccsds-space-packet-stream` (plugin `framing-ccsds`). Down, what a layer pushes as `Deframed::Packet` is
  appended to the input of the next layer of the list; up, `frame` of the innermost layer is called first and
  each layer gets what the one inside it wrote.
- There is no place inside a stock layer: a layer cannot be put between the header of a TM or TC frame and its
  data field. What the flight software does there (a security header and trailer in the data field of each
  frame, as `Svc.Ccsds.CcsdsSdlsFramer` does) is undone by a layer listed before `ccsds-tm-tc`: down, it takes
  one frame of the size of the link, removes its bytes from the data field and pushes a clear frame with the
  checksum computed again; up, it does the reverse on the frame the stock layer wrote, length field included.
  The stock layer then sees frames shorter by those bytes, so `--framing-ccsds-frame-size` is the size of the
  clear frame, not `ComCfg.TmFrameFixedSize`. A key is an option of the layer that names a file
  (`cfg.parse("key-file")`), read in the factory.

## An adapter

An adapter connects the link and returns its two halves:

```rust
reg.add_adapter("udp", Arc::new(|cfg| Ok(Box::new(Udp::bind(Options::read(cfg)?)?))))
// ...
#[async_trait]
impl Adapter for Udp {
    async fn connect(&mut self) -> Result<(Box<dyn LinkReader>, Box<dyn LinkWriter>, PeerInfo)> {
        // No connection exists: the address is resolved, so a name that does not resolve is reported.
        let to = tokio::net::lookup_host(&self.address)
            .await
            .ok()
            .and_then(|mut found| found.find(|a| a.is_ipv4()))
            .ok_or_else(|| Error::link(format!("udp {}: no such address", self.address)))?;
        // The datagrams are read as one stream of bytes: a frame may span two.
        let peer = PeerInfo { address: format!("udp {}", self.address), message_boundaries: false };
        Ok((Box::new(Reader::start(self.receive.clone())), Box::new(Writer(self.send.clone(), to)), peer))
    }

    fn warning(&self) -> Option<String> {
        self.warning.clone()
    }
}
```

`warning`, which an adapter may define, is shown in the status and the log: the stock adapters say there that
their address is reached from other machines. `app_arguments`, which an adapter may define, gives the arguments with which a flight application started by
`--app` on this machine reaches it; the `tcp-server` and `tcp-client` adapters do. `LinkReader::read` appends to a buffer and returns 0 when the link closed; `LinkWriter::write` sends bytes. With
`message_boundaries: true` in `PeerInfo`, each `read` is one whole message: what the first framing layer leaves
of it is discarded (`raw.discarded`, `incomplete frame in message`) and not kept for the next read, so `read`
must then append one message and no more. Bytes the link needs that are no packet of the GDS (a command that
makes the other side start sending, a keep-alive) are sent by the adapter itself, from `connect` or from `read`:
they pass no framing layer and are in no `raw.sent` record, so the adapter logs them. The
core calls `connect` again every second after a failure or a closed link. When the adapter cannot be built, or
panics, the core builds it again after a delay that doubles from 1 s to 30 s. `--comm udp` selects it. [`plugins/comm-udp`](../plugins/comm-udp/src/lib.rs) is the shortest
stock adapter.

## A storage

A storage implements `Storage` (`open`, `append`, `query`, `latest`, `runs`, `close`, and the optional `check`, `reserve`,
`dictionary`, `info`) and is registered by name:

```rust
reg.add_storage("memory", Arc::new(MemoryStorage::default()))
```

`--storage memory` selects it. The meaning of every field of a query is fixed by a conformance suite, which
a storage runs as its own test:

```rust
use groundkit_core::testing::conformance::storage_conformance;
use groundkit_core::MemoryStorage;
// ...
#[tokio::test]
async fn memory_storage_conforms() {
    storage_conformance(|| Arc::new(MemoryStorage::default())).await;
}
```

In a project the first two lines are `use groundkit::core::testing::conformance::storage_conformance;` and
`use groundkit::core::MemoryStorage;`. A storage that keeps its records across starts also runs
`persistence_conformance`, and its `open` reserves `RESERVE_BLOCK` sequence numbers for the run
(`reserved_seq` of `RunInfo`). The time-out of a commit,
the `stored: false` delivery and the gap records are in the pipeline: a storage only returns an error.
[`plugins/storage-memory`](../plugins/storage-memory/src/lib.rs) is the short one,
[`plugins/storage-sqlite`](../plugins/storage-sqlite/src/lib.rs) the real one.

## A subcommand

`Subcommand` gives a `clap::Command` and runs it with `CliEnv`: the merged configuration, the registry, the
dictionary on demand, and a client of a running GDS for the tools that need one. `custom-gds kinds` is an
offline example; `plugins/online` holds the ones that talk to a running GDS, with the client of
`crates/groundkit-client`: `url_arg()` is their `--url`, `Client::for_cli` the client of the GDS it names or of
the configured `--bind`, `block_on` runs the request, and `Client::dictionary` reads the dictionary of that GDS.

## After the stop

`reg.add_after_stop(AfterStop { failed, run })` gives the core what the plugin does with the records of a run
that ends: `run` takes `Stopped` (the log directory of the run, its storage to read, its `RunInfo`) and
returns its work. The core calls it when the GDS stops in order, once the last record is stored and before
the storage closes; never for a GDS that is read-only or has no log directory, and never when the GDS is
killed. All the registered functions together have the time the plugin tasks left of their 2 s, 0.8 s at most,
and run one after the other in the order of registration. When the time is up the future is dropped: what
it must not leave (a file half written) is removed in a `Drop`. An error, a panic or the time being up is
one warning in the log that begins with `failed`; the stop does not fail.
[`plugins/logs/src/export.rs`](../plugins/logs/src/export.rs) is the example.

## Testing a plugin

`groundkit::core::testing` holds the doubles: `FakeGds` is a core running on a scripted link, a length-prefix
framing and a memory storage, with nothing written to disk (`examples/custom-gds/tests/notes.rs`). A plugin whose manifest requires a kind
is started with the plugin that registers it in the same list:

```rust
use custom_gds::{NotesPlugin, NOTE};
use groundkit::core::serde_json::json;
use groundkit::core::testing::{empty_dictionary, FakeGds};
use groundkit::core::NewRecord;

#[tokio::test]
async fn a_note_is_stored() {
    let gds = FakeGds::start(&[&NotesPlugin], empty_dictionary()).await.unwrap();
    let note = NewRecord::new(NOTE, json!({"text": "hello", "author": "me"}));
    gds.context("notes").records.publish(note).await.unwrap();
    let stored = gds.records(&[NOTE]).await;
    assert_eq!(stored[0].body["text"], "hello");
}
```

| Member | Use |
|---|---|
| `gds.receive(packet)` | Deliver one packet as the flight software would and wait until its records are stored: the test of a decoder |
| `gds.records(&[kind])` | Every stored record of these kinds |
| `gds.context(name)` | The context plugin `name` receives: publish, query, send |
| `gds.link.sent()` | The frames written to the link: the test of an encoder or of a handler that sends |
| `gds.link.close()`, `fail_connect`, `set_writes` | A link that drops, does not connect, or fails to write |
| `FaultyStorage` | A storage that fails or hangs on demand |

The tests of the stock plugins are the models: `plugins/events/tests/events.rs` (a decoder),
`plugins/commands/tests/commands.rs` (an encoder), `plugins/commands/tests/routes.rs` (its route),
`plugins/files/src/lib.rs` (handlers).
For the whole binary against a simulated flight side, `examples/custom-gds/check.py` starts the example,
plays frames into its link and reads the API; `scripts/check.sh` runs it. A tab is tested in a browser:
`tests/browser/test_plugins.py` is the model.

## What is stable

The version is 0.1.0. Until 1.0:

- The HTTP and WebSocket API under `/api/v1` and the JSON of a record are only added to: a field or a route
  may appear, none changes meaning or disappears. A client ignores what it does not know.
- The body of a stock record kind is described by its `KindSpec` (`GET /api/v1/kinds`) and follows the same
  rule.
- The prelude of `groundkit-core` (`groundkit::core::prelude`), `Gds::builder`, the `gk` object of the page and the
  `gk-widget-<name>` convention may change between minor versions. Each change is listed in
  [CHANGELOG.md](../CHANGELOG.md) with what a plugin has to change. The prelude re-exports `axum`, `clap`,
  `bytes`, `serde_json` and `async_trait`: a new major version of one of them is such a change.
- The names of the stock plugins, adapters, framing profiles and storages are kept; they are what a
  configuration file and `without("...")` name.
- Everything else is not an interface and may change without notice: what `groundkit-core` exports outside the
  prelude, `groundkit::core::testing` beyond the members above, and the internal modules of the stock plugins.
