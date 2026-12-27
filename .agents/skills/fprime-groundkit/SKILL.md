---
name: fprime-groundkit
description: Operate F Prime flight software from a terminal with fprime-gk (F Prime GroundKit, a ground data system or GDS). Covers starting and stopping a GDS, sending commands and waiting for their outcome, reading events and telemetry channels as JSON, uplinking and downlinking files, decoding data products, and the HTTP API. Use when asked to command, monitor, test or debug an F Prime deployment such as Ref, when fprime-gk or fprime-gds is mentioned, or when a task needs events, telemetry or command results from running F Prime flight software.
---

# Operating F Prime flight software with fprime-gk

`fprime-gk run` is the GDS: one process that holds the link to the flight software, numbers and stores every
record (event, channel sample, command), and serves an HTTP API on `127.0.0.1:5000`. The other subcommands are
clients of that API or work on files. Everything below was run against the `Ref` deployment of F Prime.
`fprime-gk <subcommand> --help` lists every option; this text is the one of the binary that printed it
(`fprime-gk skill`).

## Start and stop

```sh
fprime-gk run --deployment <build-artifacts/Linux/Ref> --no-page > gk.log 2>&1 &   # the GDS and the flight software
timeout 30 sh -c 'until curl -sf http://127.0.0.1:5000/api/v1/status | grep -q "\"state\":\"connected\""; do sleep 0.2; done' \
  || tail gk.log logs/*/app.log     # not connected after 30 s: the two logs say why
kill <pid>                 # SIGTERM to the GDS: it stops, and the flight software it started
```

- `--deployment` takes the build artefact directory of a deployment (it holds `dict/` and `bin/`). Without it
  and without a dictionary, `fprime-gk run` in a directory of a built F Prime project finds the deployment
  under `build-artifacts`, and says which one or why not. For flight
  software started separately: `fprime-gk run --dictionary <dictionary.json> --no-page`; the GDS listens for it
  on `127.0.0.1:50000`.
- Flight software that listens instead of connecting (its `app.log` says it failed to listen on the port
  while the link stays `disconnected`): add `--comm tcp-client`. The GDS then connects to `--comm-tcp-address`,
  and gives the application it starts that address as `-a <host> -p <port>` in both cases.
- `fprime-gds.yml` (Python GDS) is not read: give its settings as options (`ip-client:` is `--comm tcp-client`).
- `fprime-gk check --deployment <directory>` starts nothing and prints what `run` would start: the dictionary,
  the application, the directory it would run in, the adapter and the framing. It exits 1 with the error of
  `run` for an application, a database or a `--logs` directory `run` could not use, and makes no file. `-d` is `--dictionary` wherever
  one is taken. A file `fprime-gk.toml` in the current directory sets options too: `check` shows the result.
- `--no-page` serves the API without the web page. The GDS writes its own messages to stderr, not to a file:
  `link connected: <peer>`, `link disconnected`, and `stopped: the run is in <directory>` as its last line.
- Stop with SIGTERM or Ctrl-C, not `kill -9`: a killed GDS leaves the flight software it started running, and
  the next `run --deployment` starts a second one. After one, `pkill -x <name>` (`pkill -x Ref`) before starting again.
  A process a script started with `&` ignores SIGINT.
- One GDS per address. Check that nothing holds ports 5000 and 50000 before starting: a GDS left running is
  the usual holder. A port in use fails with a message that names the option that moves it (`--bind`,
  `--comm-tcp-address`); name another `--bind` to the clients with `--url http://<address>`.
- The flight software runs in the directory the GDS was started in, and a relative path in a command or a
  file-uplink destination is relative to it: start `run` from a scratch directory.
- Flight software with `CfdpManager` in place of `FileUplink` and `FileDownlink` needs
  `fprime-gk run --files-protocol cfdp`. The protocol is never guessed: one that does not fit the commands of the
  dictionary gives one warning at start, in the log of the GDS and in `warnings` of `/api/v1/status`.

## Commands, events, telemetry

| Task | Command |
|---|---|
| Find commands, events, channels | `fprime-gk commands --json`, `fprime-gk events --list --json`, `fprime-gk channels --list --json` |
| Check a command without sending | `fprime-gk command-send <component>.<COMMAND> --arguments <a> <b> --dry-run` |
| Send a command | `fprime-gk command-send <component>.<COMMAND> --arguments <a> <b>` |
| Wait for a matching event, past or next | `fprime-gk events --json --history --timeout 10 -s <text>` (first match of the run; without `--history`, the next one only) |
| Read what already happened | `fprime-gk events --json --history --no-follow` |
| Current value of a channel | `fprime-gk channels --json --history --no-follow -s <channel name>` (last line) |
| Wait for the next sample of a channel | `fprime-gk channels --json --timeout 10 -s <channel name>` |
| Uplink a file and wait for the receipt | `fprime-gk file-uplink <file> <destination path>` (about 5 kB a second) |
| Downlink a file | `fprime-gk command-send FileHandling.fileDownlink.SendFile --arguments <source> <destination> --wait` |
| Downlink a file over CFDP | `fprime-gk command-send FileHandlingCfdp.cfdpManager.SendFile --arguments 0 100 CLASS_1 KEEP 0 <source> <destination>` |
| Wait until a downlinked file is whole | `fprime-gk files list --wait <destination> --timeout 60` (exit 0 when `finished`; the `--wait` of `SendFile` ends on the command, before the file is down) |
| List and fetch downlinked files | `fprime-gk files list` (a line per downlink, `finished` when whole, then a line per file kept), `fprime-gk files download <name>` (the destination name, into the current directory) |
| Build a command sequence | `fprime-gk seqgen <file.seq> -d <dictionary.json>` (writes `<file>.bin`) |
| Write parameter values to a file `PrmDb` loads | `fprime-gk prm-write dat <file.json> -d <dictionary.json>` (writes `<file>.dat`; `prm-write seq` writes a sequence that sets them; one parameter of running flight software is set with its command `<component>.<PARAMETER>_PRM_SET`); the JSON is `{"<component>": {"<parameter>": <value>}}`, as `{"Ref.typeDemo": {"CHOICE_PRM": "ONE"}}` |
| Read a parameter database file | `fprime-gk prm-decode <file.dat> -d <dictionary.json> --output <values.json>` (the JSON `prm-write` reads) |
| Send bytes that are no command of the dictionary | `fprime-gk send-raw --hex-string <hex>` (one packet, framed; to test what the flight software does with bad input). Under the default CCSDS framing the bytes begin with a packet type: `0000ffffffff` is sent, `deadbeef` is refused with `Value 57005 out of range!` |
| One dictionary from two (two deployments on one link) | `fprime-gk merge-dictionary <first.json> <second.json> --output <merged.json>` |
| Decode or check a data product | `fprime-gk dp decode -b <file.fdp> -d <dictionary.json>` (writes `<file>.json`), `fprime-gk dp validate -b <file.fdp> -d <dictionary.json>` |

- Names are full names, as `fprime-gk commands` lists them: `CdhCore.cmdDisp.CMD_NO_OP`. A name is never
  completed; a refusal lists the names that resemble it. `-s` matches text of the
  printed line, also with `--json` (not a JSON key); `-c <component>` and `-i <id>` filter too.
- `--json` prints one record per line: `seq`, `kind`, `id`, `ground_time`, `flight_time`, and `body` with
  `name`, `display_text` and `args` (event, an object by argument name) or `value` (channel). The time of
  a printed line is the flight time; `ground_time` is when the record reached the GDS. Lines,
  of `--json` too, are in the order of the flight times; `--order received` prints them in the order the
  GDS received them (that of `seq`).
- An argument that is an array or a structure is its JSON text: `--arguments '{"x": 1, "gains": [0.5, "NaN"]}'`.
  A member is taken in the forms of a value given alone, at any depth: a number or its text, `"NaN"`,
  `"Infinity"`, `"-Infinity"`. So the `args` of a command record can be given back. An argument that starts
  with a dash and is no number is written `--arguments=-x`.
- Exit code 0 is success. A refused command (unknown name, wrong argument, link down) prints the reason and
  exits 1; nothing was sent. `--timeout` with no match exits 1; `--timeout 0` does not wait:
  with `--history` it prints the first stored match, or exits 1. A wrong option exits 2.
- `fprime-gk tui` is a screen for a person at a terminal (events, channels, a command line): an agent uses
  the commands of the table, which print lines and exit.
- A channel sent on change gives no sample until it changes: read its current value from the history.
- The component names (`FileHandling.fileDownlink`, `Ref.cmdSeq`) are those of `Ref`: find the ones of
  another deployment with `fprime-gk commands -s SendFile`. The directory of an uplink destination must exist
  on the flight side, and a destination equal to the source path overwrites it when both sides share a directory.
  `Ref` of F Prime 4.4 or later refuses a destination outside the directory it runs in (`FileOpenError`): give
  a relative one.
- A sequence is text, one command per line after a time relative to the previous line (`R00:00:01`) or
  absolute (`A2026-001T00:00:00`); `;` starts a comment. Arguments follow the name, separated by spaces or
  commas: a text in quotes, an array or a structure as `[ONE, TWO]` or `{name: value, ...}`. That form is of
  a sequence only: after `--arguments` the same structure is JSON (`'{"name": "value"}'`). Build it, uplink
  it, run it:

```sh
printf 'R00:00:00 CdhCore.cmdDisp.CMD_NO_OP\nR00:00:01 CdhCore.cmdDisp.CMD_NO_OP_STRING "from a sequence"\nR00:00:01 Ref.typeDemo.CHOICE_PAIR {firstChoice: ONE, secondChoice: TWO}\n' > demo.seq
fprime-gk seqgen demo.seq -d <dictionary.json>
fprime-gk file-uplink demo.bin demo-fsw.bin
fprime-gk command-send Ref.cmdSeq.CS_RUN --arguments demo-fsw.bin BLOCK --wait    # BLOCK: completed when the sequence ended (`--wait 60` for a long one)
```

## Waiting for the outcome of a command

`command-send` alone does not wait: exit 0 means the command was written to the link. The flight software
answers with the events `OpCodeCompleted` or `OpCodeError` of its command dispatcher, within a second or so.
`InvalidCommand` instead: it has no command of that opcode, the dictionary given to the GDS is not its own.

```sh
fprime-gk command-send CdhCore.cmdDisp.CMD_NO_OP --wait        # prints that event; exit 0 completed, 1 error or nothing in 10 s
```

These events name the opcode, not the send, and have no `entity`. `--wait` gives the n-th send of a command
that is not answered yet the n-th outcome; another sender of the same command at the same time (a sequence,
another ground system) can make it wrong. An error output that says `<name> was sent, ...` (nothing in time,
or `its outcome could not be followed`) means the command is on the link: read the events before sending it
again. By hand: records are numbered (`seq`) and stored before they are
shown, so note a `seq`, send, then read what follows; do not sleep and hope.
The sends themselves are the records of kind `fprime.command` (`/api/v1/records?kind=fprime.command`, `body` with
`name`, `opcode`, `args`, `outcome`); their `outcome` (`sent`, `rejected`, `failed`) is what the GDS did, never the answer of the flight software.

```sh
curl -s http://127.0.0.1:5000/api/v1/cursor                         # {"seq":"502","run":1}
fprime-gk command-send CdhCore.cmdDisp.CMD_NO_OP
curl -s 'http://127.0.0.1:5000/api/v1/records?kind=fprime.event&after_seq=502&text=OpCode'   # repeat until it holds the outcome
```

`fprime-gk events --json --timeout 10 -s <text>` after the send also works when the awaited event comes late
(a file transfer, a sequence); one that came before it started is in `--history`. In Python, the test API waits
by itself (below). `events` and `channels` follow by default, until
stopped or the one item of `--timeout`; `--no-follow` ends after what is stored.
With `--history --no-follow`, `--timeout` waits for nothing and exits 1 when no stored
item matched.

## Over HTTP

Bodies are JSON, under `http://127.0.0.1:5000/api/v1`. There is no sign-in: whoever reaches the port can
command the flight software, so keep the default bind.

```sh
curl -s -X POST http://127.0.0.1:5000/api/v1/commands -H 'content-type: application/json' \
     -d '{"name": "CdhCore.cmdDisp.CMD_NO_OP", "args": []}'          # {"seq":"503","entity":"1-7"}
curl -s 'http://127.0.0.1:5000/api/v1/records?kind=fprime.event&after_seq=503&limit=10'
curl -s 'http://127.0.0.1:5000/api/v1/records/latest?kind=fprime.channel'   # the current value of every channel
curl -s http://127.0.0.1:5000/api/v1/kinds                            # record kinds and the fields `filter` accepts
```

- `GET /records` answers `{"records": [...], "next": "<seq>"}`; pass `next` as `after_seq` for the following
  page (`null` after the last one). Other parameters: `id`, `text`, `filter=<field>:<op>:<value>`, `run`, `limit`.
  `<op>` is `eq`, `ne`, `lt`, `le`, `gt`, `ge`, `contains`, `in` (a comma-separated list) or `prefix`, on a
  field `GET /kinds` lists for the kind (the value of a channel is not one).
- In the body of a record an integer of 64 bits is a string (`"value":"18446744073709551615"`, as `seq`); smaller ones are numbers. A command takes both forms.
- Files and sequences: `POST /files/uplink?name=&destination=` (the body is the file), `GET /files/downlink`
  and `/files/downlink/<name>`, `POST /sequences/compile` with `{"text": "<the sequence>"}`. Names and
  argument names: `GET /commands/definitions`, `/events/definitions`, `/channels/definitions`; the types,
  with the member names of a structure (`typeDefinitions`, which `fprime-gk commands --json` does not
  print), are in `GET /dictionary`, the dictionary file.
- An error is `{"error": {"code", "message"}}`; read `code`. 422 `invalid`: the dictionary refuses the command.
  503 `link_down`: no flight software is connected. 503 `read_only`: the GDS replays a stored run and sends
  nothing. 504 `not_sent_in_time`: the command waited for the link longer than its deadline (10 s,
  `?deadline=` for less) and was dropped, it is not sent later. 409 `run_changed`: the GDS was restarted,
  read `/status` again.
- Python client (standard library only; in the package `fprime-groundkit`, with `fprime-gk`):

```python
from fprime_groundkit import TestApi

with TestApi("http://127.0.0.1:5000") as api:
    api.send_and_assert_command("CdhCore.cmdDisp.CMD_NO_OP", max_delay=5)
    print(api.assert_telemetry("CdhCore.cmdDisp.CommandsDispatched", timeout=10).get_val())
```

- With pytest installed next to the package, the fixture `groundkit_api` is that object, on the GDS at
  the URL of `$GROUNDKIT_URL` (default `http://127.0.0.1:5000`); nothing is imported or registered. `help(TestApi)` lists
  the methods, which are those of the test API of `fprime-gds`: `assert_*` fails the test when nothing matches
  in `timeout`, `await_*` returns `None` instead and asserts nothing. A value is compared for equality; for a
  condition give a predicate (`from fprime_groundkit import predicates`, `value=predicates.greater_than(3)`).
  The arguments of a command are a list after its name (`send_and_assert_command(name, ["hello"], max_delay=5)`).
  An enumeration constant is its name as text (`"ON"`), in Python and after `--arguments`; a name that is
  not one is refused with the constants of the enumeration. The arguments of
  an event are a list in order (`assert_event(name, args=["ON"])`, `.get_args()` of what is returned).
- Both see only what arrives after the object was made. The value a channel has now:
  `api.client.latest("fprime.channel", filters=["name:eq:<channel name>"])[0]["body"]["value"]`.

```python
def test_no_op(groundkit_api):
    groundkit_api.send_and_assert_command("CdhCore.cmdDisp.CMD_NO_OP", max_delay=5)
    groundkit_api.assert_event("CdhCore.cmdDisp.NoOpReceived", timeout=5)
```

## What a run leaves on disk

Each `fprime-gk run` makes one directory, `logs/<start time>/`, where it was started (`--logs <directory>`
moves it):

| Path | Content |
|---|---|
| `gk-run.db` | Every record of the run (SQLite). While its GDS runs, ask the GDS; never write to the file or compact it then |
| `raw.log` | The bytes received from and sent to the link: text, one line per read or write with its time and the bytes in hexadecimal |
| `event.log`, `channel.log`, `command.log` | Only after the GDS stopped in order: one line per event, channel value and command sent, `<time received>,<flight time>,<name>,<identifier>,...`. After a kill (`kill -9`, out of memory) or a stop that ran out of time there are none: `fprime-gk export-logs --database <gk-run.db>` writes them from the database |
| `app.log` | Output of the flight software the GDS started; look here when it crashed or asserted |
| `files/downlink/` | Downlinked files, data products (`.fdp`) among them. `<name>.incomplete` is what came of a file that lost packets: its transfer is `failed`, downlink it again |
| `files/uplink/` | Each file being uplinked, removed when its uplink ends or the GDS stops |

- During the run there are no event, channel or command log files: `fprime-gk events --json --history --no-follow`
  is that content, and `GET /api/v1/logs` lists text logs made on request.
- A finished run is read with `fprime-gk run --replay <gk-run.db> --no-page` (no link, read only: it is ready
  when `/api/v1/status` answers, with the link `disabled`), then `fprime-gk events --json --history --no-follow`
  for its last run, or `GET /api/v1/runs` and `GET /api/v1/records?run=<n>` for any.
  `--database <gk-run.db>` is not that: it starts a new live run in that file.
- A data product (`*.fdp`) is indexed, for `GET /api/v1/data-products` and the Data Products tab, only from the
  directory of `--data-products-dir`; without the option none is. For the products that are downlinked:
  `fprime-gk run --files-directory files --data-products-dir files/downlink` (a file is indexed 2 s after its
  last change).

## A dashboard file

`Load` of the Dashboard tab reads a JSON file: `title` (optional) and `widgets`, each an object with a `type`
and the options of that type. Names are full names of the dictionary.

```json
{"title": "Ref", "widgets": [
  {"type": "text", "text": "Signal generator 1"},
  {"type": "row", "widgets": [
    {"type": "channels", "channels": ["Ref.SG1.Output", "CdhCore.cmdDisp.CommandsDispatched"]},
    {"type": "chart", "channel": "Ref.SG1.Output", "window": 120}]},
  {"type": "command", "command": "Ref.SG1.Toggle", "label": "Start or stop"},
  {"type": "events", "rows": 5}
]}
```

The types, with their options: `text` (`text`), `box` (`title`, `widgets`), `row` (`widgets`), `tabs` (`tabs`:
a list of `{"title", "widgets"}`), `channels` (`title`, `channels`), `events` (`title`, `rows`, `severities`,
`component`), `chart` (`channel`, `title`, `window` in seconds, `history`: `false` to plot only what
arrives), `command` (`command`, `label`, `args`: a list of values; without it the widget has an input per
argument).

## Common errors

| Message | Cause |
|---|---|
| `no GDS answers at http://127.0.0.1:5000/api/v1` | No `fprime-gk run` at that address: start one, or give `--url` |
| `503 Service Unavailable: link down` | The GDS runs and no flight software is connected: see `app.log`, `/status`. No `app.log`: the GDS started none, `run` was given neither `--deployment` nor `--app <executable>`. Link error `Connection refused` under `--comm tcp-client`: this flight software connects and does not listen, drop the option |
| Link `connected`, no event or channel arrives | Read `warnings` and `counters` of `/api/v1/status`. `bytes_discarded` grows, or `bytes_received` grows and `packets_received` does not: wrong `--framing` (`ccsds`, the default, which `check` prints as `ccsds-tm-tc > ccsds-space-packet`; `ccsds-space-packet`; `fprime`). `kind.gk.decode_error` grows: the dictionary is not the one of this flight software (`GET /api/v1/records?kind=gk.decode_error` gives the `reason` of each) |
| An uplinked file stays `queued` | The uplink queue pauses when the link drops and stays paused when it is back: `fprime-gk files queue` prints `queue: paused, link: connected`, `fprime-gk files resume` starts it |
| `<name> is not a known command` | Not a full name of the dictionary: `fprime-gk commands --json` |
| `<name> takes 1 arguments, 0 given` | The arguments follow `--arguments`, in order |
| `--<option> is an option of fprime-gk run` | That subcommand talks to a running GDS and cannot honour it: drop the option |

More, at https://github.com/thomas-bc/fprime-groundkit/blob/main/docs/: `user-guide.md`, `api.md`,
`python-client.md`, and `dashboard.md` for the definition file of the Dashboard tab.
