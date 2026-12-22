# Architecture

How `fprime-gk` is built. What it must do is in [requirements.md](requirements.md) (the identifiers such as `STO-9`
name its rows); how to extend it is in [plugins.md](plugins.md).

## Overview

One process on an asynchronous runtime (`tokio`). A small core owns the path of the data; every feature is a
plugin crate compiled into the binary. Nothing is loaded at run time.

```mermaid
flowchart LR
  FSW[Flight software]
  subgraph Plugins
    AD[Adapter]
    FR[Framing layers]
    DEC[Decoders]
    ENC[Encoders]
    H[Handlers]
    ST[Storage]
    RT[Routes]
    TAB[Tabs]
  end
  subgraph Core[groundkit-core]
    RTR[Router]
    PIPE[Record pipeline: number, store, then broadcast]
    UP[Uplink service]
    STAT[Status]
  end
  subgraph Shell[groundkit-shell]
    API[Record API, stream, page]
  end
  FSW <--> AD
  AD -- bytes --> FR -- packets --> RTR --> DEC -- records --> PIPE
  PIPE --> ST
  PIPE --> H
  H -- records --> PIPE
  PIPE --> API
  ST --> API
  API --> RT
  RT -- requests --> UP
  H -- packets --> UP
  UP --> ENC
  UP -- packets --> FR -- bytes --> AD
  UP -- sent records --> PIPE
  API <--> TAB
  API <--> CLI[Command-line tools]
  API <--> PY[Python client]
```

The crates, each depending only on those to its left:

```
groundkit-dictionary  →  groundkit-core  →  groundkit-shell, groundkit-client  →  plugins/*  →  fprime-gk
```

A plugin uses `groundkit-core`. `online`, `repl` and `files` also use `groundkit-client`, for their subcommands that
talk to a running GDS: `url_arg()` is their `--url`, `Client::for_cli` the client of the GDS it names or of the
configured `--bind`, `block_on` runs the request, and `Client::dictionary` reads the dictionary of that GDS. No plugin uses `groundkit-shell`, except in its tests.

| Crate | Content |
|---|---|
| `crates/groundkit-dictionary` | The dictionary model; encoding and decoding of F Prime types; command argument encoding |
| `crates/groundkit-core` | Records, pipeline, router, uplink service, status, configuration, registry, the extension-point traits (`plugin.rs`), test doubles (`testing`), and what several plugins share (`offline`: dictionary file handling, sequence JSON, checksum) |
| `crates/groundkit-shell` | The web server: record API, WebSocket stream, the page and its shared modules |
| `crates/groundkit-client` | The client of the HTTP API and of the WebSocket stream that the subcommands for a running GDS use |
| `crates/groundkit` | `Gds::builder` and the stock binary: the one place that lists the plugins |
| `plugins/*` | One crate per feature, holding its backend, routes, tab and subcommands. Omitting the crate removes the feature |
| `python/fprime_groundkit` | Python client and pytest fixture ([python-client.md](python-client.md)) |
| `examples/custom-gds` | A project binary: the stock GDS plus project plugins, built and run by the checks |

`scripts/check.sh` reads the manifests and fails when a plugin depends on another plugin. That rule is what
lets a project leave any plugin out, and it is why a helper that two plugins need lives in `groundkit-core` and
not in one of them. The tests of a plugin are the one exception: a `[dev-dependencies]` entry on another plugin
is allowed, since it is not in what a project builds.

## What is a plugin

| Extension point | Active | Chosen by | Stock plugins |
|---|---|---|---|
| Adapter | one | `--comm` | `comm-tcp` (`tcp-server`, `tcp-client`), `comm-udp` (`udp`), `comm-uart` (`uart`) |
| Framing layer and profile | an ordered list of layers | `--framing`, or `framing_layers` in the configuration file | `framing-fprime` (profile `fprime`), `framing-ccsds` (profiles `ccsds`, `ccsds-space-packet`) |
| Decoder | one per match rule | registration | `events`, `channels`, `files`, `data-products` |
| Encoder | one per request kind | registration | `commands` |
| Handler | many | registration | `files` (uplink queue, downlink), `data-products` (index) |
| Storage | one | `--storage` | `storage-sqlite` (`sqlite`), `storage-memory` (`memory`) |
| Routes | many, one prefix each | registration | `events`, `channels`, `commands`, `files`, `sequences`, `data-products`, `logs` |
| Tab | many, one identifier each | registration | Commanding, Events, Channels, Uplink, Downlink, Sequences, Dictionaries, Logs, Charts, Dashboard, Advanced, Data Products |
| Subcommand | many, one name each | registration | `online`, `repl`, `files`, `sequences`, `params`, `dictionary-tab`, `data-products` |

A plugin can be removed in a project binary (`Gds::builder().with_defaults().without("charts")`) or for one
configuration (`disabled_plugins` in the configuration file). A plugin names the record kinds and routes it
cannot work without (`Manifest::requires_kinds`, `requires_routes`); `fprime-gk run` and `fprime-gk check` refuse a set
in which one is missing.

## What is not a plugin

| Item | Reason |
|---|---|
| Registry, record pipeline, uplink service, status, configuration, supervisor | They are what plugins plug into: ordering, storage before broadcast and fault containment must hold for every plugin |
| Router | A lookup table built at start from the match rules of the decoders. A rule with metadata conditions wins over a packet type alone; two rules that can match the same packet with equal precedence fail the start. A packet no rule matches is recorded. Projects change what goes where by registering decoders |
| Dictionary library | Every decoder, encoder and tool needs the same typed model, and it appears in trait signatures |
| Server shell | Every route passes through it (body size limit, JSON errors, security headers, containment), and the page host and the stream are needed before any tab exists |
| `fprime-gk run`, `fprime-gk check`, the launcher of the flight application | They compose and start the plugins |

## Records

The record is the only data model shared by plugins, storage, the API, the page and Python
(`crates/groundkit-core/src/record.rs`):

| Field | Meaning |
|---|---|
| `seq` | Assigned by the pipeline; the total order and the cursor of the API. Never reused, also across runs |
| `run` | The run that received it |
| `ground_time` | When the GDS accepted it |
| `kind` | For example `fprime.event`; registered by a plugin with a `KindSpec` |
| `flight_time` | Display only, never used for ordering |
| `id` | Event, channel or opcode identifier, when there is one |
| `entity` | Set for records that update one thing (a sent command, a transfer, a product): the latest record of an entity is its state |
| `stored` | False only for a record delivered before storage answered for it (storage failed, or a commit past its time-out) |
| `raw` | The source bytes of this item |
| `meta` | Facts from the framing layers (application identifier, virtual channel) |
| `body` | The decoded content as JSON, including the text shown (`display_text`), so an old run shows what was shown |

The set of kinds is open. Storage, the record API, the stream and the Python client handle any kind without
knowing it. A `KindSpec` names the body fields a client may filter on and the fields a text search reads; a
transient kind (file data packets) is delivered to handlers only and never stored. Nothing is deleted or
overwritten, and no plugin has its own table.

## The pipeline

For every record published, in this order:

1. The pipeline assigns `seq` and `ground_time`. Sequence numbers are reserved in the storage ahead of use.
2. The record enters a bounded queue to the storage, which commits in batches. Records of the uplink service
   have their own queue, taken first, so commanding never waits behind telemetry.
3. After its batch is committed, the record is broadcast to the subscribers: handlers and stream clients.

So a record is never live before it is stored, and `seq` is the same order in storage and on the stream. A
subscriber that names a starting `seq` gets the stored records after it, then the live ones, with no gap and no
repeat. A stream client that falls too far behind is told its last `seq` and disconnected.

A commit that fails or takes more than 2 s puts storage in state `failed`. Records are then broadcast at once
with `stored: false` and are not kept for a later write. The batch whose commit was slow is still awaited:
if storage takes it in the end its records are stored although they were delivered with `stored: false`, and
only what storage did not take is in the gap. A subscriber that joins meanwhile with a
starting `seq` is given the records of that batch after its replay, as those already subscribed were. One batch at a time is offered to the storage again;
when one is accepted, a `gds.storage_gap` record gives the range that was not stored and a
`gds.storage_recovered` record follows. This is in the pipeline, so every storage gets it.

## Sending

Everything sent goes through the uplink service (`uplink.rs`), so every send is validated, recorded and seen by
every client. A request names a kind (`command`); the encoder of that kind checks it against the dictionary
and returns the packet and the body of the record published for the send.

| Outcome | Record | HTTP answer |
|---|---|---|
| The encoder refuses the request | `outcome: rejected`, with the reason | 422 `invalid` |
| The link is down or disabled | `outcome: rejected` | 503 `link_down` |
| The GDS serves a stored run (`--replay`, `--read-only`) | No record: nothing is written | 503 `read_only` |
| The GDS is stopping and takes no more records | none | 503 `stopping` |
| The write could not start within the deadline of the request (10 s, or less when the client says so) | `outcome: rejected`, with the reason; the request is dropped | 504 `not_sent_in_time` |
| The write fails or does not finish | `outcome: failed` | 502 `send_failed` |
| Sent | `outcome: sent` | 200 with the `seq` of the record |
| Dry run | none | 200 with the packet (base64) |

The write and its record run in a task of their own and to their end, whatever becomes of the request that
asked for them: a client that closes its connection during a write leaves no part of a frame on the link and no
send without a record. The record is numbered before the next write can start, so the records of sends made at
once are in the order of their bytes on the link.

One rule holds for every sender, in the link writer: a frame is written whole, or the connection is dropped and
opened again, with a `status` record that says why. A write that fails or passes its time limit (5 s) ends
so, and so would one given up by its caller part-way (`write abandoned`; the senders of today all write in a
task of their own and do not): no later frame follows part of one.

A file uplink that ends with `no progress` while a packet is being written does not give that write up: the
write goes on to its end. When the receiver takes no byte for the 5 s of a write, it ends as `write timed
out`: the connection is dropped and the `raw.sent` record of the packet says `failed`. When the receiver
reads again before that, the packet is written whole and recorded as `sent`, the connection is kept, and the
uplink stays `failed`; no cancel packet follows it ([known limitations](known-limitations.md#uplink-queue)).

A command sent while the link is down is refused, never queued. File uplink is a handler that owns its queue
and sends packets with `Uplink::send_packet`; a raw send is recorded as `raw.sent`.

## Start, stop and faults

Start order: configuration and dictionary; `register` of every plugin and the conflict checks; the addresses of
the web server and of the link adapter are taken; the flight application, when one is named (it connects, and
is read once the link starts); storage open and a new run; handlers; the web server; the link, last. A start
that is refused leaves no run directory, and one refused before storage is opened no run in the database. Stop
stops the link, flushes storage, then stops the application. `fprime-gk check` does everything up to the conflict checks, then asks what `run` would be
refused for before it opens the link, without making or changing a file: the address of the web server is read
and not listened on, the log directory, the application and the database are looked at and not made, started
or opened (`Storage::check`). It prints what would start. What only an attempt shows passes: a port that is
held, a database that is damaged or in use.

| Fault | What happens |
|---|---|
| Panic in a handler, a route or an adapter | Caught by the supervisor, published as `gds.plugin_fault` and shown in the status. The adapter is rebuilt; a handler stays stopped. A route answers 500 and the next request is served |
| Panic or error in a decoder or a framing layer | Caught around the call: the input becomes a `gds.decode_error` or `raw.discarded` record, and a framing layer that panicked is rebuilt |
| A tab module that fails to load, or an element that throws | The page shows an error panel naming the plugin; the other tabs work |
| Link lost | State `disconnected`, a new attempt every second; sends are refused |
| Link disabled by an operator | Adapter closed, state `disabled`, no attempt until enabled. Enabled again: state `disconnected` at once, until a connection is made |
| Storage failure, full disk, commit that hangs | The failure path of the pipeline, above |
| Plugin code that blocks without yielding | Not detected. A handler or a route holds one thread of the runtime; a decoder or framing layer stalls the link, and the API with it when the thread it holds is the one that serves the sockets. The stop is bounded all the same: 5 s after the signal the process ends, the flight application is killed when it has not ended and the records not written are counted in the log (LNK-14). The 5 s are over the bounds of the steps of a stop (connections 2 s, plugin tasks 2 s, storage 3 s, application 2 s), so they also cut a stop that is slow with no plugin at fault |

With `--read-only` (and `fprime-gk run --replay`) the storage is opened without starting a run, the link and the
handlers are not started, and publishing is refused.

SQLite is synchronous: `storage-sqlite` owns one writer thread and four read connections and never runs a
query on a runtime thread. Its schema is four tables (`meta`, `dictionaries`, `runs`, `records`); one SQL step per schema
version migrates an older file after copying it to `<file>.bak`.

## The page

Standard custom elements and plain ES modules, embedded in the binary with `include_bytes!` and served by the
shell. There is no build step and no in-browser template compilation, so the page runs under a content
security policy that allows scripts from the GDS only. Lit is the one copy served at `/ui/lit.js`; other
vendored files are listed in [THIRD_PARTY.md](../THIRD_PARTY.md).

A tab is a module embedded in its plugin crate. Its default export names the tab and the custom element the
module defines:

```js
export default { element: "notes-tab" };
```

`live: true` in that object says the tab works on the live GDS only: while a stored run is shown, the shell
puts a panel with that reason in its place. An optional `setup(gds)` is called once, before any tab is shown.

The shell (`crates/groundkit-shell/ui/shell.js`) sets the property `gds` of every tab element:

| Member | Purpose |
|---|---|
| `gds.api.get(path)`, `gds.api.post(path, body, query)` | Calls of `/api/v1`, each naming the live run the page knows; a refusal is thrown with the message of the API (`code` and `status` on the error). `body` is sent as JSON, or as it is when it is bytes (`Blob`, `File`, `ArrayBuffer`, typed array); `query` is an optional object of address parameters. A post to `/commands` is given `deadline=5`, the wait of the page, unless `query` names one |
| `gds.records.follow(query, callback)` | The records of the run shown, in arrays: with `afterSeq` the stored ones after it, then (when that run is the live one) those that arrive, over a WebSocket opened again after a cut; without it only those that arrive. A kind this GDS does not have is not asked for. Returns the function that ends it |
| `gds.records.query(query)`, `gds.records.latest(kind)` | One page of history; the current state per identifier or entity |
| `gds.dictionary`, `gds.types` | The dictionary of the run shown and its type lookup |
| `gds.run` | `{ number, started, live, replay }`: the run shown, when it started (with the number, what tells it from a run of another database), whether it is the live one, and whether the GDS only serves a database (`--replay`) and so has no live run |
| `gds.status` | The status of the GDS, refreshed every second, with `subscribe(callback)`; a callback that throws is logged in the console and the others are still called |
| `gds.clock.now()` | The time of the GDS in milliseconds, for what is compared with a ground time: the clock of the browser, corrected by the difference measured from the `/status` answers, about every second |
| `gds.format` | Shared formatting: times, identifiers, values, ages, the table filter |
| `gds.settings` | Values kept by the browser across reloads; `set` answers whether the value was kept (not in private mode, nor when the browser has no room left) |
| `gds.tabs`, `gds.version` | The tabs registered; the answer of `/api/v1/version` |

`<gds-table>` (`crates/groundkit-shell/ui/table.js`) is the one table of every tab: filter, sort, pages, follow,
column choice and CSV export. The shared style sheet (`shell.css`) defines the colours as variables for the
light and the dark theme; a tab uses the variables and no colour of its own.

A Dashboard widget is a custom element named `gds-widget-<type>`; the Dashboard creates whatever element the
definition names and shows a placeholder for a name nothing defines ([dashboard.md](dashboard.md)).

Values are placed in the page as text. The HTML-injection helpers of Lit (`unsafeHTML` and its relatives) are
not used anywhere.

## Dependencies

Every dependency of every crate is a line of `[workspace.dependencies]` in `Cargo.toml`, and a crate names it
with `workspace = true` (MNT-5 of [requirements.md](requirements.md)); `scripts/check-manifests.py`, run by
`scripts/check.sh fast`, refuses any other. The packages of the plugins are named `groundkit-<directory>`
(`plugins/events` is `groundkit-events`); the name of a plugin in its manifest, which `without("events")` and the
configuration file use, has no prefix. What the main
dependencies are for:

| Need | Crate |
|---|---|
| Asynchronous runtime | `tokio` |
| Web server and WebSocket | `axum` |
| Database | `rusqlite`, SQLite bundled |
| Command line | `clap` |
| JSON, configuration file | `serde`, `serde_json`, `toml` |
| HTTP and WebSocket client of the command-line tools | `reqwest`, `tokio-tungstenite` |
| Prompt and panes of `fprime-gk repl` and `fprime-gk tui` | `rustyline`, `ratatui` with `crossterm`, `unicode-width` |
| Logging, errors | `tracing`, `thiserror` |
| Checksums, hashes, time, base64 | `crc`, `sha2`, `time`, `base64` |
| Signals, terminal modes, file locks, serial ports | `rustix` |
| Opening the page in a browser (`--open`) | `open` |
| Compressed data products | `miniz_oxide` |
| Streams, in the client | `futures-util` |

`reqwest` is kept, without TLS and with its `json` feature only: the client of `hyper-util` would take its
packages out of the tree only if the route tests of four crates stopped using it too, and `groundkit-client` would
then build URLs, queries and bodies by hand.

The types of `axum`, `clap`, `serde_json`, `bytes` and `async-trait` appear in the extension-point traits and
are re-exported by `groundkit-core`; a plugin uses them through it.

## Decisions

- One process, one link. The tools are subcommands; the ones that need a running GDS use its HTTP API.
- Plugins are composed at compile time. A project builds its own binary from the stock plugins and its own.
- Records are stored before they are shown, in one append-only table; a start is a run with its own dictionary.
- The GDS listens on the local machine by default, for the API and for the flight link. There is no access
  control: any program on the machine can use it, including sending commands.
- The page is custom elements with Lit and no build step.
- `CmdSequencer` sequences are compiled in Rust; `FpySequencer` files are uplinked only.
- When the link drops, the uplink queue pauses and waits for an operator.
