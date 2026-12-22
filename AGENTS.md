# F Prime GroundKit: guide for AI agents

`fprime-gk` commands, monitors and tests F Prime flight software: one process that holds the link, stores every
record, and serves an HTTP/WebSocket API, a web page and the command-line tools. This file is a router; the
details are in the documents it links.

## Operating a GDS (no page needed)

The page is one client of the API. Everything it does can be done from a terminal, Python or HTTP.

```sh
fprime-gk run --deployment <build-artifacts/Linux/Ref> --no-page   # starts the GDS and the flight software
curl -s http://127.0.0.1:5000/api/v1/status                   # ready when link.state is "connected"
```

For flight software started separately: `fprime-gk run --dictionary <dictionary.json> --no-page`; it connects to
`127.0.0.1:50000`. `fprime-gk check` prints what would start and starts nothing. SIGINT or SIGTERM stops the GDS
and the flight software it started.

| Task | Command |
|---|---|
| Find commands, events, channels | `fprime-gk commands --json`, `fprime-gk events --list --json`, `fprime-gk channels --list --json` |
| Check a command without sending | `fprime-gk command-send <name> --arguments ... --dry-run` |
| Send a command | `fprime-gk command-send <component>.<COMMAND> --arguments <a> <b>` |
| Wait for the next matching event | `fprime-gk events --json --timeout 5 -s <text>` |
| Read what already happened | `fprime-gk events --json --history --no-follow` |
| Read telemetry | `fprime-gk channels --json --timeout 5 -s <channel name>` |
| Uplink a file and wait for the receipt | `fprime-gk file-uplink <file> <destination path>` |
| Downlink a file over CFDP | `fprime-gk command-send FileHandlingCfdp.cfdpManager.SendFile --arguments 0 100 CLASS_1 KEEP 0 <source> <destination>` |
| Decode a data product | `fprime-gk dp decode -b <file.fdp> -d <dictionary.json>` |

What to rely on:

- **Exit codes.** A refused command (unknown name, wrong argument, link down) prints one line and exits 1;
  nothing was sent. `--timeout` with no match exits 1.
- **`command-send` does not wait.** Exit 0 means the command was written to the link, not that the flight
  software ran it. Read `OpCodeCompleted` or `OpCodeError` afterwards, or use the Python client, which has
  `send_and_assert_command`.
- **Flight software with `CfdpManager`** needs `fprime-gk run --files-protocol cfdp`; nothing detects it
  ([docs/user-guide.md](docs/user-guide.md#file-transfer-over-cfdp)).
- **`--json` is one record per line**, with `seq`, `kind`, `id`, `body` ([docs/api.md](docs/api.md#records)).
- **`seq` is the cursor.** Records are numbered and stored before they are shown. To read what happened after
  a point, note a `seq` and ask for what follows (`GET /records?after_seq=`); do not sleep and hope.
- **`entity` joins a send to its outcome.** `POST /commands` answers `{"seq", "entity"}`.
- **Errors of the API** are `{"error": {"code", "message"}}`, codes in [docs/api.md](docs/api.md#errors).
  409 `run_changed` means the GDS was restarted: read `/status` again.

## What a run leaves on disk

Each `fprime-gk run` makes one directory, `logs/<start time>/` (`--logs <directory>` moves it):

| Path | Content | Read it with |
|---|---|---|
| `gds.db` | Every record of the run (SQLite): events, channels, commands and their outcomes, file transfers | The API or the command line of the GDS that owns it. Earlier runs are readable only when one database is kept across runs (`--database <file>`): `GET /runs`, then `GET /records?run=<n>` |
| `raw.log` | The bytes received from and sent to the link | Any text tool |
| `app.log` | Output of the flight software started with `--deployment` or `--app`; look here when it crashed or asserted | Any text tool |
| `files/downlink/` | Downlinked files, data products (`.fdp`) among them; `.partial/` holds those in progress | `fprime-gk files`, `fprime-gk dp decode` |
| `files/uplink/` | Copies of the files uploaded | |

- There are no event, channel or command log files: those logs are made from the records on request
  (`GET /api/v1/logs`, `GET /api/v1/logs/<name>`). `fprime-gk events --json --history --no-follow` is the
  same content, structured.
- The GDS writes its own messages to its terminal (stderr), not to a file: redirect them when starting it.
- Do not write to `gds.db` or open it while its GDS runs; ask the GDS. A stored run is read-only.
- Details: [docs/user-guide.md](docs/user-guide.md#logs-and-files-of-a-run).

## Over HTTP

The full reference is [docs/api.md](docs/api.md):

```sh
curl -s -X POST http://127.0.0.1:5000/api/v1/commands -H 'content-type: application/json' \
     -d '{"name": "CdhCore.cmdDisp.CMD_NO_OP", "args": []}'          # {"seq":"268","entity":"1-3"}
curl -s 'http://127.0.0.1:5000/api/v1/records?kind=fprime.event&after_seq=268&limit=10'
curl -s http://127.0.0.1:5000/api/v1/kinds                            # record kinds and their filter fields
```

In Python ([docs/python-client.md](docs/python-client.md); standard library only, `pip install ./python`):

```python
from fprime_groundkit import TestApi

with TestApi("http://127.0.0.1:5000") as api:
    api.send_and_assert_command("CdhCore.cmdDisp.CMD_NO_OP", max_delay=5)
    print(api.await_telemetry("CdhCore.cmdDisp.CommandsDispatched", timeout=10).get_val())
```

There is no sign-in: whoever reaches the port can command the flight software. Keep the default bind
(`127.0.0.1`) unless told otherwise.

## Changing the code

| Path | Holds |
|---|---|
| `crates/groundkit-core` | Records, pipeline, link, uplink, the plugin traits; no feature |
| `crates/groundkit-shell` | HTTP server, core routes, page shell |
| `crates/groundkit` | The binary: builder, command line, launcher |
| `plugins/*` | One crate per feature; depends on the crates, never on another plugin (a check enforces it) |
| `python/` | `fprime_groundkit` |
| `tests/*` | pytest checks against a running `fprime-gk` |
| `examples/custom-gds` | A project binary with its own plugins |

- Build: `cargo build --locked --release` (Rust 1.89+). The page has no build step.
- Check: `scripts/check.sh fast` while working, `scripts/check.sh fast ref` before pushing, `compare` when
  bytes on the link or tool output change. [tests/README.md](tests/README.md) says what each needs.
- A new feature is a plugin, not a change of the core: [docs/plugins.md](docs/plugins.md).
- A behavior change updates its requirement and status in [docs/requirements.md](docs/requirements.md) and the
  document that describes it; `scripts/check.sh fast` checks documents against code.
- Tests use no fixed sleep and no fixed port (the checks refuse them). `unsafe` is forbidden.
- Intended differences from the Python GDS go in
  [docs/migrating-from-fprime-gds.md](docs/migrating-from-fprime-gds.md).
- Layout, checks and dependency rules in full: [CONTRIBUTING.md](CONTRIBUTING.md),
  [docs/architecture.md](docs/architecture.md). What is missing: [docs/known-limitations.md](docs/known-limitations.md).
