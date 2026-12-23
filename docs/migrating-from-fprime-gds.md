# Coming from fprime-gds

`fprime-gk` does the work of `fprime-gds` and its tools (`fprime-cli`, `fprime-seqgen`, `fprime-prm-write`,
`fprime-prm-decode`, `fprime-merge-dictionary`, `fprime-dp`) for the same flight software. It is not a copy.
This page lists what a user of `fprime-gds` meets.

Kept equal, and checked against the Python GDS by `scripts/check.sh compare`: the bytes sent to the flight
software (frames, command packets, file packets), the binary files written (sequences, parameter databases),
and the data decoded from the bytes received (events, channels, files, data products). One exception: a fraction of
a second in a sequence is exact to the microsecond, where `fprime-seqgen` writes one microsecond less for about
half of the values (`R00:00:01.2` gives 1.199999 s), so the two binaries of such a sequence differ.

## Starting it

One process, `fprime-gk run`, holds the link, the storage, the API and the page. There is no ZeroMQ bus and no
separate communication process.

| `fprime-gds` | `fprime-gk run` |
|---|---|
| `-d`, `--deployment` | `--deployment`; `-d` is `--dictionary` |
| No option, in a directory of the project | The same: the deployment under `build-artifacts` is found from the current directory. `settings.ini` is not read |
| `--dictionary` | `--dictionary`, `-d` |
| `--app`, `-n`, `--no-app` | `--app`, `--no-app` |
| `--gui-addr`, `--gui-port` | `--bind <address:port>` |
| `-g none` | `--no-page` |
| without `--skip-browser-open` | `--open`; the browser is not opened otherwise |
| `--communication-selection ip`, `--ip-address`, `--ip-port` | `--comm tcp-server` (default), `--comm-tcp-address <address:port>` |
| `--ip-client` | `--comm tcp-client` |
| `--communication-selection uart`, `--uart-device`, `--uart-baud` | `--comm uart`, `--comm-uart-device`, `--comm-uart-baud` |
| `--communication-selection udp`, `--udp-address`, `--udp-send-port`, `--udp-recv-port` | `--comm udp`, `--comm-udp-address <address:port>`, `--comm-udp-recv-port` |
| `--framing-selection` | `--framing ccsds` (default), `ccsds-space-packet`, `fprime` |
| A framing plugin that is the F Prime frame under another start word | `--framing fprime --framing-fprime-start-word <word>` |
| `--scid`, `--vcid`, `--frame-size` | `--framing-ccsds-scid`, `--framing-ccsds-vcid`, `--framing-ccsds-frame-size` |
| `-l`, `--logs` | `--logs` |
| `--file-storage-directory` | `--files-directory` |
| `--file-uplink-cooldown`, `--file-uplink-chunk-size` | `--files-cooldown`, `--files-chunk-size`. The pause between two packets is 0.05 s unless given; the Python GDS (4.4.0) has 0 |
| `-c`, `--config` | `--config`, a TOML file ([user-guide.md](user-guide.md#the-configuration-file)) |

`fprime-gds.yml` is not read: give its settings as the options of this table, or in `fprime-gk.toml`.

The link listens on `127.0.0.1:50000` and the page on `127.0.0.1:5000`: both take this machine only unless
another address is named. The link of `fprime-gds` listens on every interface (`0.0.0.0`).

The flight application runs in the directory `fprime-gk run` is started from; `fprime-gds` runs it in the directory of
the application (`bin/` of the deployment). What it opens by a relative path is therefore looked for elsewhere: with
`Ref`, the parameters saved in `bin/PrmDb.dat` under `fprime-gds` are not loaded (`PrmFileReadError`, and every
parameter has its default), nor are the sequences and data products there. Start `fprime-gk run` from a directory
these files are copied to.

Options that do not exist, with the reason:

- `--no-zmq`, `--zmq-transport`, `--tts-port`, `--tts-addr`, `--data-transport-selection`: there is no bus.
- `--log-directly`, `--log-prefix`, `--disable-data-logging`, `--log-to-stdout`, `--log-level-gds`: every run
  has one directory, records are always stored, and the GDS logs to the terminal.
- `--no-clear-history`: the history is stored and every client reads it from where it wants.
- `--packet-spec`, `--packet-set-name`: packets are read from the JSON dictionary, from its first packet set
  ([known limitations](known-limitations.md#running)).
- `--keepalive-interval`: the GDS writes only frames to the link. `fprime-gds` writes a keep-alive text to
  find out that a peer has left; `fprime-gk` finds it by reading the socket.
- `--uart-skip-port-check`: not needed, the device is opened as named, a pseudo-terminal included.
- `--asm`, `--no-reuse-address`, `--application-arguments`, `--hash-file`,
  `--output-unframed-data`, the `udp-fast` and `tcp-fast` options, the YAMCS options: not built.

## Tools

| Python | `fprime-gk` |
|---|---|
| `fprime-cli command-send`, `events`, `channels`, `file-uplink`, `send-raw` | `fprime-gk command-send`, `events`, `channels`, `file-uplink`, `send-raw`, with `--url` of the running GDS |
| `fprime-cli command-send --list` | The same, or `fprime-gk commands` |
| `fprime-seqgen` | `fprime-gk seqgen` |
| `fprime-prm-write`, `fprime-prm-decode` | `fprime-gk prm-write`, `fprime-gk prm-decode` |
| `fprime-merge-dictionary` | `fprime-gk merge-dictionary` |
| `fprime-dp decode`, `validate` | `fprime-gk dp decode`, `fprime-gk dp validate` |
| none | `fprime-gk tui` ([tui.md](tui.md)), `fprime-gk files`, `fprime-gk check` |
- A member of an array or a structure given as JSON text may be the text of its value (`{"x": "5"}`,
  `[0.5, "NaN"]`), as a value alone is; the Python GDS refuses text there.

`-d` of `fprime-cli` and `fprime-seqgen` is the deployment; of the `fprime-gk` tools it is `--dictionary`, and there
is no `--deployment`. The tools that talk to a running GDS need neither.

Stricter than the Python tools:

- `file-uplink` needs the destination; `fprime-cli` takes `/<file name>` when there is none.
- A command with the wrong number of arguments, a string longer than its type, a float beyond `F32`, or a
  number with a fraction for an integer is refused and nothing is sent. So is a JSON `true` or `false` for a
  number, which the Python tools take as 1 or 0. `command-send` with the link down is an
  error.
- An array or a structure given to `command-send` is strict JSON: a bare `NaN` or `Infinity` in it, which `fprime-cli`
  sends, is refused.
- A sequence with a day the year does not have, a float beyond a double, `true` or `false` for a number, or
  two values run together is refused.
- A sequence with arrays or objects nested more than 128 deep is a syntax error.
- An array or object given to a string argument of a sequence is refused when it holds an integer beyond
  64 bits: its JSON text would hold the integer rounded (`fprime-seqgen` keeps the digits).
- `dp decode` checks the data checksum before it reads the records, and refuses an output that is the
  product it reads, which `fprime-dp` replaces by its JSON.
- `seqgen` without `--timebase` writes the `TB_DONT_CARE` of the dictionary, the value `Svc::CmdSequencer`
  takes for any time base. `fprime-seqgen` writes 0xFFFF and fails when the time base field
  (`FwTimeBaseStoreType`) is narrower than 16 bits.
- `seqgen`, `prm-write` and `prm-decode` refuse an output that is the file they read, which the Python
  tools replace by their output.
- `prm-decode` without `--output` refuses a default output that exists, the JSON file `prm-write` was given
  for one: `fprime-prm-decode` replaces it. With `--output` the file named is written.

Output that differs:

- Messages, usage texts and exit codes are those of `fprime-gk`. A refusal is its reason in a few lines, not a traceback.
- Times are UTC.
- `events --timeout 0` and `channels --timeout 0` do not wait: with `--history` they print the first stored
  item that matches, and exit 1 when there is none. A negative value is refused; `fprime-cli` follows until interrupted for zero and below. Leave the option out to follow.
- `events --json` and `channels --json` print the record of the API ([api.md](api.md#records)); the severity
  of an event is its name (`ACTIVITY_HI`).
- Arrays and structures are written as JSON (`["ONE","BLUE"]`, `{"x":1}`) wherever a value is shown, and floats that
  are not finite as `Infinity`, `-Infinity` and `NaN`, in quotes inside an array or a structure (`inf`, `-inf`
  and `nan` in the Python GDS).
- An `F32` without a precision in its format string (`{}`) is written with the digits of 32 bits (`0.1`), where
  the Python GDS writes those of the double that holds it (`0.10000000149011612`). The number of the record
  JSON is the same in both.
- A boolean is `true` or `false`, in the text of an event too (`filter state. true`), where the Python GDS
  writes `True` and `False`: a test or a script that compares event text sees the difference.
- A field of a format string that Python refuses is shown, where the Python GDS loses the event or the channel:
  `{D}`, `{u}`, `{O}` and `{C}` are `{d}`, `{d}`, `{o}` and `{c}`; a `+` writes the sign of a number (`{+d}`); the
  precision of an integer or a character (`{.2d}`) is ignored. The FPP compiler refuses all of these. A field
  that does not fit its value (`{c}` with -1) is left as written.
- `dp decode` writes values: a scalar is its value, an array a list, a structure an object, where `fprime-dp`
  wraps each in a description of its type. Type names are FPP names (`U32`).
- `prm-decode` writes the values in the shape `prm-write` reads, and the text of a string parameter, which
  `fprime-prm-decode` (4.4.2a3) writes as an empty string.
- `prm-write` and `prm-decode` give the parameter identifier the size of `FwPrmIdType` in the dictionary; the
  Python tools always use 4 bytes, which `Svc::PrmDb` reads only where that type has 32 bits.
- `prm-write seq --save` puts a time tag on each `_PRM_SAVE` line, so the sequence compiles (the Python tool
  leaves these lines without one).
- `prm-write seq` writes the value of an array or structure parameter as a quoted JSON text, which `seqgen`
  takes (the Python tool writes it bare, and `fprime-seqgen` refuses the file).
- `prm-write seq` writes a string parameter as the text itself between quotes, so the sequence sets the
  string `prm-write dat` writes; a string no quoted text of a sequence gives (a line break, a `\` at its end,
  both `"` and `'`) is refused with the name of the parameter. The Python tool writes the JSON escapes
  (`\"`, `\\`, `\u00e9`), which a sequence keeps as those characters.
- `prm-write --defaults` writes the default of an enum parameter, which the dictionary gives with the name
  of the enum (`M.Mode.ON`); the Python tool stops on it.
- `prm-decode` warns when a string of the file is not UTF-8: its JSON is not written back unchanged.
- `seqgen` errors are `<file>:<line>:<column>: syntax error: unexpected ...`.
- The JSON text `seqgen` gives a string argument for an array or object writes a small float in the shortest
  form (`[0.00001]`, `[1e-7]`), where `fprime-seqgen` writes `[1e-05]`, `[1e-07]`: the same number in other
  characters.

## The page

The same tabs: Commanding, Events, Channels, Uplink, Downlink, Sequences, Dictionaries, Logs, Charts,
Dashboard, Advanced. What differs:

- Records are stored: a page that is loaded again, or a second window, shows the whole history. Nothing is
  polled: records arrive on a WebSocket.
- A run selector shows any stored run, read only.
- One table component on every tab: filter, sort, pages, column choice, CSV export.
- A command the GDS refuses has a history row with the outcome `rejected` and the reason.
- A file uplink is `finished` when the flight software confirms the file, not when the last packet left.
- Event text is shown as text: HTML in a string is never interpreted.
- A Data Products tab lists and decodes the products of a directory.
- Advanced counts what was received of each record kind and lists the decode problems with their reason.
- Channels marks a sample older than a minute as stale. `channels_display_last_received` of Advanced is the
  checkbox `Show the last sample received` of Channels.
- Logs has one log per record kind.
- Charts, in `Realtime`: a sample whose flight time is not the time of day (a time base other than the
  workstation clock, or a time more than a minute from the clock of the GDS) is plotted on an axis that ends
  at the newest sample, and a line under the chart says so. The Python page plots nothing for it.
- The Dashboard reads a JSON definition ([dashboard.md](dashboard.md)), not the XML and Vue templates of
  `fprime-gds`: a definition file holds no code.
- Dropped settings of Advanced, which tune the polling of the Python page: the polling intervals,
  `event_buffer_size`, `command_buffer_size`, `response_object_limit`, `compact_commanding`.

## Files and logs

| `fprime-gds` | `fprime-gk` |
|---|---|
| `<logs>/fprime-gds-<date>/` with `event.log`, `channel.log`, `command.log`, `recv.bin`, `sent.bin` | `<logs>/<start time>/` with `gk-run.db` (every record), `raw.log` (bytes of the link), `app.log` (output of the application), and `event.log`, `channel.log`, `command.log` written when the GDS stops in order or by `fprime-gk export-logs --database <gk-run.db>` (after a kill there are none until then). Same columns; the first is the time of reception in UTC, not the flight time in local time; the severity has no `EventSeverity.` before it; a command has no flight time (the Python GDS writes the time it was sent there) and its arguments are JSON by name, not a Python list; a control character is written out (`\n`), so a record is one line. No `recv.bin`, `sent.bin` |
| Text logs as files, in CSV | Made from the records, in another line format: the Logs tab, `GET /api/v1/logs/<name>?format=text`. The names are `fprime.event`, `fprime.channel` and `fprime.command`. The answer is the whole log, as `Download` of the tab; `limit` cuts it to its oldest lines, 10,000 at most. `fprime-gk events --history --no-follow` and `fprime-gk channels --history --no-follow` print the records too |
| `<file storage>/fprime-downlink/`, `fprime-uplink/` | `<run directory>/files/downlink/`, `files/uplink/`, or under `--files-directory` |
| A downlinked file is named by its flight path with `_` for each `/`: `./DpCat/a.fdp` is `._DpCat_a.fdp`, a hidden file | The same without a leading `./` or `/`: `DpCat_a.fdp`. A name that would still start with a dot takes a `_` before it |

## Integration tests

Tests written for `IntegrationTestAPI` (fixture `fprime_test_api`) run through `fprime_groundkit`, which reads a
running `fprime-gk` over its API and needs neither the Rust build nor the Python GDS.
[python-client.md](python-client.md) lists every method as supported, different or dropped, and the suites
that were run unchanged.

Both packages can be in one environment. The fixture `fprime_test_api` and the options `--dictionary` and
`--deployment-config` are then those of the Python GDS, and its tests run as before; `pytest -p no:fprime_test_api`
gives them to `fprime_groundkit`, and the same tests run against `fprime-gk`. The fixture `groundkit_api` is there in
both cases ([python-client.md](python-client.md#with-the-python-gds-in-the-same-environment)).

What the items of a test hold also differs in places. A test that uses one of these needs an edit:

| In the Python GDS | In `fprime_groundkit` |
|---|---|
| An array or a structure is a wrapper object | A `list` or a `dict` |
| `time_a - time_b` is a time, with `.seconds` and `.get_float()`; `time + 1` is a time | The seconds between the two, a `float`; nothing is added to a time (`TypeError`) |
| `time.timeBase` (an enumeration), `time.timeContext`, `time.compare(a, b)` | `time.base` and `time.context`, both numbers; `<`, `==` and `>` |
| `get_display_text()` of telemetry is the value | Always text; `get_val()` is the value |
| An array in the text of an event is `['RED', 'BLUE']` | `["RED","BLUE"]` |
| `EventSeverity` and `EnumType` values of `fprime_gds` in a predicate | `groundkit_api` raises `TypeError`: use `fprime_groundkit.EventSeverity`, and the name of the constant |
| `send_command` with an argument the command does not take raises `CommandArgumentsException` | It raises `ApiError` of `fprime_groundkit` (a name that is not in the dictionary is a `KeyError` in both) |
| `item.template` is the entry of the dictionary | It has the names and the identifier: `get_id`, `get_name`, `get_comp_name`, `get_full_name` |
| `fprime_gds.common.testing_fw.api`, `fprime_gds.common.data_types` and other modules | Only `testing_fw.predicates` and `utils.event_severity` are there without the Python GDS |

`await_event` and `await_telemetry` with a flight time as `start` take the first match that arrives during the wait,
also one of an earlier flight time, as the Python GDS does. The counts and the sequences leave it out.

## Customizing

`fprime-gds` loads Python plugins at start. `fprime-gk` plugins are Rust crates compiled into a project binary:
[plugins.md](plugins.md). A project that only needs another framing or another adapter writes that one plugin
and keeps the rest.

`fprime-gk` does not read the `fprime-gds.yml` of a deployment: its options go in `fprime-gk.toml`
([user-guide.md](user-guide.md#the-configuration-file)). What a project has there, or as a Python plugin, becomes:

| Python GDS | `fprime-gk` |
|---|---|
| `framing-selection: <plugin>`, a frame that is the F Prime one under another start word | No plugin: `framing = "fprime"` and `start-word` under `[plugins.framing-fprime]` ([user-guide.md](user-guide.md#the-link)) |
| `framing-selection: <plugin>`, any other frame | A framing layer in a project binary ([plugins.md](plugins.md#a-framing-layer)) |
| `communication-selection: <plugin>` | An adapter in a project binary ([plugins.md](plugins.md#an-adapter)) |
| `no-zmq` | Nothing: there is one process, and no ZeroMQ |
| A data handler plugin, for example a channel derived on the ground | A handler in a project binary ([plugins.md](plugins.md#a-handler)) |
| A dictionary of ground channels merged with `fprime-merge-dictionary` | The same file, merged with `fprime-gk merge-dictionary` |
