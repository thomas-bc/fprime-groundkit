# Changelog

One line per change a user or a plugin author can see. Versions follow `Cargo.toml`.

## 0.1.0

First version.

### GDS

- `fprime-gk run`: one process holding the flight link, the storage, the HTTP API and the page. The link and the
  page listen on this machine only by default.
- `--deployment` finds the dictionary and starts the flight application; `--app`, `--no-app`, `--open`. Only an
  executable file of `bin/` is an application. Without a dictionary, `run` and `check` find the deployment of
  the F Prime project they are started in, under `build-artifacts`; when none or several fit, the error names
  what was found.
- The flight application runs in the directory `fprime-gk` is started from; `run` logs it and `check` prints it.
  It is started before the storage is opened: one that cannot be started ends `run`, and a database kept across
  runs (`--database`) holds no run of it. `docs/known-limitations.md` says what follows from that order.
- `GET /status` has `application`: whether the application the GDS started runs, or the exit code or signal it
  ended with; `null` when the GDS started none. The header of the page says `application ended` beside the link
  state.
- Adapters `tcp-server`, `tcp-client`, `udp`, `uart`; framing profiles `ccsds`, `ccsds-space-packet`, `fprime`.
  The help of `--comm`, `--framing` and `--storage` lists the names each takes and the default.
- The `udp` adapter reads its socket in a task of its own and holds up to 16 MiB for the link, so that a burst
  of datagrams is not dropped at the socket while the link decodes and stores.
- CCSDS framing refuses at start a value no frame can have, from the option or, with the profile `ccsds`, the
  dictionary: a TM frame size above 65,535 bytes, a spacecraft identifier above 1023, a virtual channel above 7.
- The packet types are those of the dictionary: a project whose `ComCfg.Apid` gives `FW_PACKET_PACKETIZED_TLM`
  or another type a value of its own has its packets decoded and its commands and files sent with that value
  (`PacketType::in_dictionary`).
- An address whose port another program holds is refused with a message that says so and names the option that
  moves it (`--bind`, `--comm-tcp-address`, `--comm-udp-recv-port`). A link address that is not of this machine
  is a warning of the status, for TCP and UDP.
- Configuration file `fprime-gk.toml`; `fprime-gk check` prints what would start, and takes `--deployment`,
  `--app` and `--no-app` as `run` does. `--framing` on the command line wins over `framing_layers` of the file.
  `commit_timeout_ms = 0` and a timeout or cooldown above 1e9 s are refused at start and by `check`.
- `fprime-gk skill` prints an Agent Skill (`SKILL.md`) on operating a GDS, for the AI agent of a user to
  install.
- Records stored in SQLite, one database per run (`gk-run.db`) or one across runs (`--database`), with
  migration, retention by run and a free-space warning; `--storage memory`.
- `--replay` serves the runs of a database without a link. A send, a file transfer or `POST /link` asked of a
  GDS that serves a stored run (`--replay`, `--read-only`) answers 503 `read_only`; `GET /files/downlink` lists
  and serves the files of `files/downlink` beside the database; the cursor is the last record stored of its run,
  so `fprime-gk events --history --no-follow` prints the run. `docs/known-limitations.md` says how long a large
  database takes to open.
- A GDS that stops in order writes `event.log`, `channel.log` and `command.log` in the directory of its run. A
  GDS that is killed, or whose stop has no time left for them, writes none: `fprime-gk export-logs` makes them
  from its database.
- A stop that is not finished 5 s after the signal ends the process all the same: the flight application is
  killed and the records not written are counted in the log. A signal that comes while the GDS starts stops it
  in order once the start is done. A history request still running at the stop is ended with an error, and a
  send asked then answers 503 `stopping` before a byte is written.
- A standard error that is not read holds neither the GDS nor its stop: 10,000 lines of the log wait for the
  reader, the next ones are dropped. The log says how many, and `GET /status` has a warning and the counter
  `log_lines_dropped`.
- A failing decoder, handler, adapter or storage is reported and contained; the rest keeps running. A handler
  that falls behind is not given records stored before it subscribed.
- A command is written to the link within 10 s of the request or dropped: `POST /api/v1/commands` then answers
  504 `not_sent_in_time`, the record has `outcome: "rejected"` with the reason, and nothing is sent later.
  `?deadline=<seconds>` gives a shorter one (`fprime-gk command-send --deadline`, `send_command(deadline=)` in
  Python; the page gives 5 s).
- A send whose client goes away during the write is finished and recorded, or fails and drops the connection as
  any failed write: a frame on the link is whole. The records of sends made at once by several clients are in
  the order of their bytes on the link.
- Bytes that wait for the rest of a frame when a connection ends, and with CCSDS framing the parts of a packet
  that a lost or wrong TM frame leaves without its start or its end, are `raw.discarded` records with a reason
  and are in `bytes_discarded`.
- A telemetry packet with a channel that does not decode keeps its other channels; that channel is one
  `gk.decode_error` record. A packet whose values are not the size of its channels in the dictionary is a decode
  error, and a dictionary with several packet sets is a warning of the status: the first is used.
- The time base and the time context of a flight time are kept up to 32 bits (`FwTimeBaseStoreType`,
  `FwTimeContextStoreType`); a value beyond 32 bits is a decode error, and a data product with such a value is
  listed as not valid, with that error.
- Format strings are filled as the Python GDS fills them: a number in escaped braces (`{{0..1023}}`) is text; a
  field that does not fit its value (`{c}` with -1) is left as written and the fields after it are filled; a
  character with a width is at the right of it and takes the `0` flag (`{5c}`, `{05c}`); a 64-bit integer under
  `{f}`, `{e}` and `{g}`, and a Boolean under any conversion (1 or 0), are written.
- An `F32` without a precision in its format string (`{}`), and one of a channel value written as text, has the
  digits of 32 bits (`0.1`, `-3.4e+38`); the number of the record JSON is the 64-bit number that carries it. The
  text of a channel that is an array or a structure (`display_text`) has each member without a format string as
  the record has it (`[0,1]`); a 64-bit integer stays text, as in the value.
- A storage that does not finish a commit in 2 s, or whose database or write-ahead log is emptied during the run
  or reported by SQLite as damaged or unreadable, is `failed` for the status, with a warning that names the file
  and stays until the GDS stops; records are marked as not stored. A database that failed so is neither read nor
  written again in the run.
- A gap in what is stored is a `gk.storage_gap` record; a storage that fails again while it writes it loses no
  gap: the next gap record names what the lost one named. Records of a transient kind alone are no recovery of a
  failed storage.
- A read that storage refuses, or does not answer in 10 s (`/records`, `/records/latest`, `/runs`, a `/stream`
  with `after_seq`), answers 503 `storage_failed` with what storage said. A `/stream` without `after_seq` reads
  nothing stored and is opened while storage is failed. `events` and `channels` open theirs with `after_seq`:
  one started then ends with the 503, and one that was following goes on.
- A log directory whose file system stops taking writes does not hold the GDS: the raw log is written by a
  thread of its own, and the link, the API and commanding go on. Up to 16 MiB of raw log lines wait for the
  file; the lines beyond are dropped and counted in `raw log not written`, and a stop waits at most 2 s for
  those that wait.
- File transfer with F Prime file packets, or over CFDP class 1 with `Svc.Ccsds.CfdpManager`: `--files-protocol
  cfdp`, with `--files-cfdp-ground-entity` and `--files-cfdp-flight-entity`. Uplink through the same queue and
  `file-uplink`; a downlink is started by the flight command `SendFile`
  ([user-guide.md](docs/user-guide.md#file-transfer-over-cfdp)). A dictionary with `cfdpManager` commands and
  the files protocol `fprime`, or with `fileDownlink` commands only and `cfdp`, gives one warning at start, in
  the log and in the status.
- A downlink is written under `.partial/` until it is finished, and removed when it fails for a reason other
  than a lost packet, is canceled or the GDS stops. One that lost a packet is `failed`, also when the checksum
  agrees, and its file is kept and listed as `<name>.incomplete`; one in progress when the GDS stops ends as
  `failed` with the reason `the GDS stopped`; a CFDP downlink whose Metadata and EOF PDUs give two sizes is
  `failed`. A data packet or CFDP File Data PDU of no bytes changes neither the file nor its progress. A CFDP
  Metadata PDU that comes within 2 s after its transfer has ended is reported as a problem and adds no transfer.
- A downlinked file is never hidden: a leading `./` or `/` of its flight path is left out and a name that would
  start with a dot takes a `_` before it (`./DpCat/a.fdp` is `DpCat_a.fdp`).
- File uplink: the pause between two packets is 0.05 s (`--files-cooldown`), 60 s at most; an upload names its
  own with `cooldown` of `POST /files/uplink`, `--file-uplink-cooldown` of `fprime-gk file-uplink`, `cooldown=`
  of `Client.upload`, or `Seconds between packets` of the Uplink tab. Without `--logs` and `--files-directory`
  transfers are refused.
- Uplink with file packets: every file of the queue waits for the answer of the flight software about the one
  before, 2 s at most, so each of two uplinks to one destination gets its own outcome. A `FileReceived` or
  refusal that names the destination of a file that ended `sent` is taken as its late answer, not as the answer
  for the next file; a refusal that comes after the receipt of a file, until 2 s after its end packet or until
  the next file starts, makes it `failed`.
- A file uplink that ends with `no progress for ... s` while one of its packets is being written leaves a whole
  frame on the link: the write goes on to its end, or the connection is dropped and opened again and the
  `raw.sent` record of the packet says `failed`.
- A stop of the GDS sends nothing of the files that wait in the uplink queue, and removes their copies.
- Data products: the `*.fdp` and `*.fdp.<n>` files of `--data-products-dir` are indexed, once they are whole (a
  downlink under `.partial/` is not). A product with more records than `--data-products-max-records` (100,000 by
  default) is listed with an error and is not decoded, by the GDS and by `fprime-gk dp decode`.

### Page

- Tabs: Commanding, Events, Channels, Uplink, Downlink, Sequences, Dictionaries, Logs, Charts, Dashboard,
  Advanced, Data Products.
- One table on every tab: filter, sort, pages, follow latest, column choice, CSV export. A sorted column has its
  numbers in the order of their values (negative numbers, decimals, exponents, `0x` identifiers). `Follow
  latest` on a sorted table drops the sort and shows the newest rows; a held table counts the rows that arrive
  when its tab is full.
- A table column of a plugin that throws for a row does not end its tab: the cell reads `(cannot be shown)`, the
  other rows stay, and the console of the browser has the error once.
- A tab module that is not read, or whose `setup` has not ended, after 10 seconds is given up: the other tabs
  are shown and its tab is the error panel naming it.
- Light and dark themes on every tab. The header has two rows, the tabs on the second; the tab shown, and the
  sub-tab shown within a tab, is filled with orange (`--highlight` and `--on-highlight` for the tab of a
  plugin). Text of the page is 14 px.
- Controls are labelled and reachable by keyboard; column titles sort with Enter.
- The status bar names `Last record` the last sequence number the GDS gave, over all the runs of the database
  (not a count of the run); its items read `unknown` while the GDS does not answer.
- Run selector: any stored run, read only; the tabs that work on the live GDS only say so. An address that names
  a run the database does not hold (`?run=99`) says `Run 99 is not stored` and to choose one. A page that shows
  a stored run stays on it when the GDS is restarted.
- A page left open while the GDS is restarted is loaded again on the new run, with or without `--database`. Its
  notice names the run that is over with the time it started (`run 1, started 2026-12-22 15:03:11, is over`),
  and is said once. The page sends the event `gk-reload` to `window` before it loads again.
- Commanding: the history shows an `F32` argument with the digits of 32 bits, as it was typed (`0.1`,
  `-3.4e+38`). The Command String writes a `\` of a text as `\\`, and refuses a member the structure does not
  have, more elements than the array has, and an array or a structure given for one value; a float is written as
  its field shows it (`+1.5` and `5.` as `1.5` and `5`), and `inf` and `nan` mark the field and are refused
  ([known limitations](docs/known-limitations.md#the-page)). `Resend` sends its row whatever the Command String
  holds, and waits for the answer of the GDS before it sends again.
- Channels marks a sample older than a minute as stale; its checkbox `Show the last sample received` shows the
  last sample of each channel.
- Advanced keeps the last 200,000 problems in the page, as Events keeps its events. `Clear All` of the problems
  is kept for the run it was made in.
- Sequences: an editor with completion and errors as the text is written. The text and the name being written
  are kept when the page is loaded again because the GDS was restarted. `Uplink` says that the file is queued
  and not sent, and why, when the link is not connected (named first) or the uplink queue is paused. `Run` is
  disabled when the flight software says that it could not open, write or check the file uplinked, until a file
  is received at that path.
- Charts, and the `chart` widget of the Dashboard: a sample earlier than the newest one by more than the axis
  shows (a flight clock that stepped back) starts the series again from it; an earlier sample within what the
  axis shows joins the others, and the axis ends at the newest sample. `Export Data` holds what is shown. `Earth
  Received Time` plots by the time of arrival.
- Charts, and the `chart` widget of the Dashboard, start with the stored samples of their data window (the
  newest 50,000 at most), then plot those that arrive. `History` of a chart, and `"history": false` of the
  widget, choose the samples that arrive only.
- Dashboard from a JSON definition file; a project adds widget types. A definition is refused when the `args` of
  a command widget hold a whole number beyond 2^53 or `-0` as a number, with a message that asks for it as text.
- Uplink and Downlink: the `Progress` of the CSV file is what the row shows (`2311 / 2311 bytes (100%)`); the
  column sorts by the percentage.
- Logs: `Download` gives the whole log.
- `/favicon.ico` answers 204.

### Tools

- `fprime-gk command-send`, `commands`, `events`, `channels`, `send-raw`, `file-uplink`, `files`, `tui`,
  `export-logs`, `seqgen`, `prm-write`, `prm-decode`, `merge-dictionary`, `dp decode`, `dp validate`.
- `-d` is the short form of `--dictionary` on every subcommand that takes a dictionary. `--url` takes a scheme
  in upper case, and one without a host is refused by name.
- The tools follow no redirect: a 301, 302, 303, 307 or 308 is an error that names where it leads. An error
  answer with no message of the API (a proxy, a server that is no GDS) is reported by its status (`431 Request
  Header Fields Too Large: no message`), and a GDS that does not serve the API version of the tool has its
  versions (`GET /api`) named.
- `fprime-gk check` refuses what `run` refuses before it opens the link, and makes no file to find out: an
  address of `--bind` that `run` refuses, an `--app` that is missing or cannot be executed, a `--database` that
  is empty, a directory, in a missing directory or not writable (with `--read-only`: missing), a `--logs` that
  is a file or cannot be made, a name of `[tab_order]` that is no tab. It does not listen: an address of
  `--bind` that is in use passes.
- `fprime-gk commands` and `command-send --list` list the commands, from a GDS or with `-d <dictionary>` from
  the file without one. `command-send <name>` with `-s`, `-i` or `-c` and no `--list` is refused. A name that is
  not known lists first the one command it is the end of.
- `command-send`, `fprime-gk tui` and a sequence take a member of an array or a structure in the forms of a
  value given alone: `"NaN"`, `"Infinity"`, `"-Infinity"`, a number as text. The refusal of an argument that
  starts with a dash names `--arguments=-x`.
- `fprime-gk command-send --wait [seconds]` waits for the completion or error event of the command and exits 0
  or 1 by it. The event names the opcode only, so sends of one command are answered in order. It reads what is
  stored and opens its streams before it sends: when storage refuses that read it says so and sends nothing.
  When the wait fails after the send (the GDS stopped, or could not be read) it says `nothing was reported:
  <name> was sent, its outcome could not be followed: <why>`, exit 1.
- `events --history` and `channels --history` print the stored history while they read it, in memory that does
  not grow with it. The order is that of the flight times within 1000 items: an item that arrived after more
  than 1000 printable items of later flight times is printed after them. `--order received` prints in the order
  the GDS received the items.
- `--search` selects the same items with and without `--json`: it reads the text line. `events` and `channels`
  with `--history --no-follow --timeout` exit 1 when no stored item matched.
- `events`, `channels` and the other tools that follow the stream of records end with an error when the GDS does
  not answer the opening of the stream within 30 s, and say what the GDS answered when it refuses the stream:
  the `--allow-host` to give, or that too many streams are open. Ctrl-C ends `events` and `channels` at once
  while their output is not read (`| less`); the last line can be cut.
- `send-raw --hex-string` decodes each group between spaces by itself and refuses a group with an odd number of
  digits. `send-raw --bin-path` reads a regular file of at most 256 MiB and refuses a pipe or a device.
- `file-uplink` and `files upload` need a destination. They wait as long as the uplink progresses, and end after
  60 s (and the pause between two packets) with no byte sent of the file or of one before it in the queue;
  `--timeout` is a limit on the whole wait when given. A refusal, a failed or unconfirmed uplink and a time-out
  are printed on the error output, exit 1; the standard output keeps the progress and the receipt. An uplink
  that is not confirmed names the receipt event of the protocol in use: `no 'FileReceived' event received`, or
  `no 'RxFileTransferCompleted' event received` over CFDP.
- `fprime-gk export-logs --database <gk-run.db>` writes `event.log`, `channel.log` and `command.log` of a stored
  run, one line per record in the columns of the files of the Python GDS; `--run` takes another run than the
  last, `--output` another directory than that of the database, and standard error names the run exported. No
  GDS is started.
- `fprime-gk tui`: `cmd` refuses a line that names a parameter twice (`arg1=a arg1=b`); Tab counts an argument
  in quotes that holds spaces as one argument; a paste of several lines runs nothing before Enter (the screen
  asks the terminal for bracketed paste and puts it back when it leaves), and a line feed outside the marks of a
  paste is Enter, a carriage return and the line feed after it one Enter.
- `seqgen`, `POST /sequences/check` and `/sequences/compile` follow `fprime-seqgen`: a point of a number is
  followed by a digit (`100.` and `5.e1` are a syntax error); a refusal of `seqgen` is on the standard output;
  `--timebase` is a number, `0xFFFF` (any time base) by default. A command of a sequence has the packet type of
  the dictionary (`FW_PACKET_COMMAND`), and "any" time base is its `TB_DONT_CARE`. Arrays and objects nested
  more than 128 deep are a syntax error; a whole number beyond 128 bits is the float written; a number beyond a
  double, and an integer beyond 64 bits in an array or object given to a string argument, are refused.
- `prm-write` and `prm-decode` give the parameter identifier of a `.dat` file the size of `FwPrmIdType` in the
  dictionary, as `Svc::PrmDb` reads it. The Python `fprime-prm-write` and `fprime-prm-decode` always use 4
  bytes, so the files are the same only where `FwPrmIdType` has 32 bits (the default).
- `prm-write seq` writes the value of an array or structure parameter as a quoted JSON text, so that `seqgen`
  compiles the sequence, sets a string parameter to the text `prm-write dat` writes, and refuses a string a
  sequence cannot hold. `prm-write --defaults` writes the defaults of the parameters, that of an enum parameter
  included. `prm-decode` warns on the error output when a value has no exact JSON, as a string that is not
  UTF-8.
- `seqgen`, `prm-write` and `prm-decode` refuse an output that is the file they read (the default output of an
  input that has its extension already, the input named again, a link to it), as `dp decode` does.
- `dp decode` and `dp validate` without `--dictionary` read the dictionary of the configuration file;
  `--guess-size` or `--header-size` of `dp validate` keep it unread.

### Interfaces

- HTTP and WebSocket API version 1 under `/api/v1`. `GET /api` lists the API versions served; `GET /version` has
  `gk`, the version of the GDS, and `revision`, which is 3. The server speaks HTTP/1.1 only.
- A request whose `Host` is not `localhost`, a loopback address, the address of `--bind` or a name of
  `--allow-host`, or whose `Origin` is another site or is not text, answers 403.
- A request whose header or body stops arriving for 30 s is ended; a body sent slower than 8 KiB a second,
  however regularly, is refused; a client that reads nothing of its answer for 30 s is closed.
- A query parameter a route does not take answers 400 on every route under `/api/v1`, before the route acts; the
  message names the parameters the route takes. `POST /commands`, `POST /link`, `POST /raw`, `POST
  /sequences/compile` and `POST /sequences/check` answer 400 to a JSON body that is not an object or has a
  member the route does not read, and do nothing (a dry run of a command is `?dry_run=true`). `GET /api/v1/`
  answers the 404 `not_found` of a path that is no route.
- `GET /status` has `started`, the time the live run started, and a run has `started` and `gk_version`. A
  request with the header `x-groundkit-run` or `x-groundkit-started` that names another run or another time than
  those of the live run, or whose value is not text, answers 409 `run_changed`; the page sends both. A request
  without them is served.
- `link` of `GET /status` has `last_received`: the time bytes were last read from the link in this run, `null`
  before the first. `GET /files/uplink` has it too and `fprime-gk files queue` prints it.
- `GET /files/uplink` has `protocol`, `fprime` or `cfdp`: the option `protocol` of the files.
- `POST /link` with `{"enabled": true}` on a link that is enabled changes nothing. A link enabled again is
  `disconnected` in `GET /status` at once.
- The record kinds of the GDS itself are `gk.decode_error`, `gk.unknown_packet`, `gk.plugin_fault`,
  `gk.storage_gap`, `gk.storage_recovered` and `gk.status`; its log is `gk`.
- `GET /records` and `/records/latest`: `from` and `to` take ISO 8601; `limit=0` answers 400; `filter` on a
  field of type `text` compares text (`eq:7` does not match `007`, and `eq:nan` finds `nan`); with `text` or
  `filter`, a full page has a `next` also when the rows read for it reached their bound. `/records/latest` gives
  the entity `""` and no entity one record each, with either storage. SQLite storage answers a query of more
  than 32,766 identifiers.
- A record of a database whose stored `body` is not JSON, or whose `meta` is not a JSON object, is served with
  `{"storage_error": "..."}` in its place and counted in one warning when the database is opened.
- `WS /api/v1/stream`: at most 128 are open at once (503 `too_many_streams`). One without `after_seq` has every
  record made once its client is answered. One with `kind` is sent the `gk.storage_gap` published after it went
  live, and one opened with `after_seq` during a slow commit is sent the records of that commit before `live`.
  One asked to start after a sequence number not yet given starts at the last one given, which its `live`
  message carries.
- `WS /api/v1/stream` is closed by a text or binary message of its client and reads none of more than 125 bytes.
  The GDS sends a ping every 30 s and drops a client from which nothing came between two of them; a ping of the
  client is answered.
- `POST /commands`: the JSON text of an array or a structure takes each member as a JSON value does, as a number
  or as text. A JSON `true` or `false` for an integer or float argument is refused (422; also by `seqgen` and
  `prm-write`).
- `GET /logs/<name>?format=text` without `limit` answers the whole log, sent as it is read.
- `POST /files/uplink`: an upload is written to disk as it arrives and answers 429 `queue_full` beyond 100 files
  or 1 GiB waiting or arriving, 413 for a file above `max-upload-bytes` (the rest of a refused body is read, up
  to 1 GiB, so that the client reads the refusal), and 422 when the name of the file holds a control character
  or when `packets` names a packet beyond the end of the file. An upload that ends once the queue has stopped
  answers 503 `stopped`; one that ends after the stop signal and before that is answered `queued`, and is not
  sent.
- `POST /files/uplink/<id>/cancel` answers 409 `conflict` once the last packet of the uplink is sent: the uplink
  ends by the answer of the flight software. A file route of a GDS that has no directory for files answers 507
  `no_directory`.
- `GET /api/v1/data-products` lists every product of the run; `GET /data-products/<hash>` finds a product of any
  stored run, also before the live run indexed its file. Decoding a product for one client does not delay the
  answers to the others.
- Plugins are Rust crates compiled into a project binary: adapters, framing layers, decoders, encoders,
  handlers, storages, routes, tabs, dashboard widgets, subcommands, and what is done after the stop. The
  packages of the stock plugins are named `groundkit-<name>`; the plugin of `fprime-gk tui` is `tui`, the name
  `disabled_plugins` takes.
- Plugin names: a route prefix is one segment of `a-z`, `0-9`, `-` that is no core route; record kinds under
  `gk.` and `raw.` are the core's; a subcommand named `help` or `skill`, and an option with the name of an
  option of `run` or `check`, are refused when the plugin is registered.
- `Registry::add_query` declares the query parameters of a plugin route; a route nothing is declared for takes
  none. `groundkit_core::only_members` checks the members of a JSON body.
- `Registry::add_after_stop` with `AfterStop`, `AfterStopRun` and `Stopped`: what a plugin does with the records
  of a run when the GDS stops in order, within the time limit of the stop
  ([docs/plugins.md](docs/plugins.md#after-the-stop)).
- `FramingLayer` is built by a `FramingFactory` (`Fn(&PluginConfig, &Dictionary) -> Result<Arc<dyn
  FramingLayer>>`); `deframer` takes the peer, `framer` and `trial_framer` take nothing.
  `Adapter::app_arguments` tells `--app` how a local flight application reaches the adapter.
- Sending, for a plugin: `Uplink::send_within`, `Link::write_packet_within` and `SEND_WITHIN` for the time a
  send may wait; `Link::write_then` for what is done once the bytes are written; `Uplink::read_only`.
  `SendError` has `ReadOnly`, `NotInTime` and `Stopping`; `LinkError` has `Late` and `Stopping`.
- `Storage::check`, optional: what `open` would be refused for, seen without opening or making a file.
  `fprime-gk check` calls it. `groundkit_core::check_new_file` answers it for one file.
- `groundkit_core::RESERVE_BLOCK`, 1,000,000,000,000: how many sequence numbers a storage that keeps its records
  reserves when a run begins, so that the numbers of a run that follows a killed one start higher than any
  record delivered. `Records::unwritten()`: how many records are accepted and not yet written by the storage.
- Status, for a plugin: `StatusHandle::warn` adds a warning; `StatusHandle::link` gives a `LinkState`;
  `Status::received`, `Status::last_received` and `StatusHandle::last_received`. `Context::stored_dir` is the
  directory beside the database of a GDS that serves a stored run.
- Dictionary: `Dictionary::packet_sets` names the telemetry packet sets;
  `groundkit_dictionary::Type::Enum::constants` holds `i128` values, so that a `U64` enumeration with a constant
  above 2^63-1 loads; `groundkit_params::Param::id` is a `u64`, a parameter identifier having the size of
  `FwPrmIdType`. `parser::Statement` of the sequence compiler has the fields `wide` and `beyond_double`, one
  entry for each argument.
- `groundkit_core::hex`, `unhex` and `seconds`; `groundkit-client` has `url_arg`, `Client::for_cli`, `block_on`
  and `Client::dictionary`. The option checks `check_directory`, `check_address`, `seconds` and
  `exposure_warning` are in `groundkit_core::options`, which is not part of the plugin interface.
- Page modules: a tab module exports `{ element, live? }` and receives the object `gk`. `gk.records.follow` is
  the one way to read records; it takes `keep` for a reading that followers share, and leaves out kinds that no
  plugin registers, so the shell works without the events or channels plugin. `gk.api.post(path, body, query)`
  sends bytes as they are. The elements and classes are `gk-table`, `gk-value`, `gk-widget-*` and `table.gk`,
  and what the browser keeps is under `gk.`.
- Python client `fprime_groundkit`, with the integration-test API and the `fprime_test_api` fixture; it needs
  Python 3.12 or newer. Next to `fprime-gds` in one environment, the names both pytest plugins know are those of
  `fprime-gds`; `-p no:fprime_test_api` gives them to `fprime_groundkit`. `groundkit_api` raises `TypeError` for
  an enumeration value of `fprime-gds`, also in a predicate.
- `fprime_groundkit`, `Client`: `stream()` raises `StreamLost`, a `ConnectionError` with the `last_seq` to
  resume after, when its connection ends and `close()` was not called. A redirect is an `ApiError` with the code
  `redirect` that names where it leads. An uplink without a destination raises `ValueError` before any request.
  A float argument that is not finite is sent as `"NaN"`, `"Infinity"` or `"-Infinity"`. An address that ends
  with `/api` is taken.
- `fprime_groundkit`, `TestApi`: `send_command` sends arguments given by name (a `dict`) by name.
  `uplink_file_and_await_completion` and `uplink_sequence_and_await_completion` follow their own uplink, with
  `RxFileTransferCompleted` over CFDP, and return `False` as soon as it ends without being `finished`.
  `await_file_downlink` and `await_data_product` called again for a name wait for the next one;
  `await_data_product` without a name waits for a product no call returned yet. `arrivals` of a history is its
  items in the order received.
- `fprime_groundkit`, `TestApi`: a subhistory filter that raises is written to the test log and the item still
  reaches the other histories. After `teardown()` a search raises `RuntimeError`, and `setup()` again reads
  records. The reader tries a GDS that does not answer for 30 s (`TestApi.RECONNECT_SECONDS`). A failed
  `send_and_assert_command`, `assert_event_sequence` or `assert_telemetry_sequence` says the names searched in
  order, the ones found, and the first not found with its predicate; the test log has the same lines.
- Releases: one wheel `fprime-groundkit` per platform (Linux x86_64 and aarch64, macOS arm64 and x86_64) with
  `fprime-gk`, the Python client and the pytest fixture, attached to a GitHub release with `SHA256SUMS`; `pip
  install .` builds `fprime-gk` too. `THIRD_PARTY_RUST.txt` holds the licence texts of the crates compiled into
  the binaries.
