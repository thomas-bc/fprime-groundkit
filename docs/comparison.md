# fprime-gk and the Python fprime-gds compared

What `fprime-gk` 0.1.0 does next to `fprime-gds` (the `devel` branch of
[nasa/fprime-gds](https://github.com/nasa/fprime-gds), read at commit `a94f1a6f`). Each row was checked in the
source of both, and the `fprime-gk` side by running it against `Ref`. The option-by-option mapping is in
[migrating-from-fprime-gds.md](migrating-from-fprime-gds.md); what `fprime-gk` does not do is in
[known-limitations.md](known-limitations.md).

Both talk to the same flight software with the same bytes: `scripts/check.sh compare` compares the frames,
command packets, file packets, sequence binaries and parameter files of the two against `Ref`.

## Feature by feature

### Install and start

| | `fprime-gds` | `fprime-gk` |
|---|---|---|
| Install | `pip install fprime-gds` (Python 3.10 or newer, with Flask, pyzmq and 14 more packages) | `pip install` of the wheel of a release, by its address (not on PyPI), or built from source. One binary, no Python at run time |
| Start | `fprime-gds` | `fprime-gk run --deployment <directory>` |
| Deployment | `-d`, by default the current directory; reads `settings.ini` with `--root` | `--deployment <directory>`, by default the deployment found under `build-artifacts` from the current directory; no `settings.ini`, no `--root`. Or `--dictionary` and `--app` |
| Processes | Several: the communication process, the web server, the flight application, joined by ZeroMQ (or the threaded TCP server) | One process, and the flight application |
| Browser | Opened unless `--skip-browser-open` | Opened only with `--open` |
| Configuration | Command line; `fprime-gds.yml` or `-c`, a YAML file | Command line; `fprime-gk.toml` or `--config`, a TOML file |
| What would start | none | `fprime-gk check` prints the dictionary, adapter, framing, storage, plugins and their options, tabs and subcommands, and starts nothing |
| Platforms | Where Python runs (Unix, POSIX); its workflow runs on Linux | Linux and macOS (x86_64, arm64). Every change is checked on Linux; macOS is built and checked in part for a release |

### The page

| Tab | `fprime-gds` | `fprime-gk` |
|---|---|---|
| Commanding, Events, Channels, Uplink, Downlink, Dictionaries, Charts, Logs, Sequences, Advanced | yes | yes, in the same order |
| Dashboard | yes, from an XML file of Vue components | yes, from a JSON file of widgets ([dashboard.md](dashboard.md)); the XML files are not read |
| Data Products | none | yes: lists the products of a directory, decodes one, downloads it as the file or as JSON |
| How data reaches the page | The page polls the server; a page loaded again starts from what the server still holds in memory | Records arrive on a WebSocket from the database; a page loaded again, or a second window, shows the whole run |
| Earlier sessions | none | A run selector shows any stored run, read only |
| Channel rendering by a project | The `channel-render` addon | none: a project cannot give a stock tab its own renderer (CUS-8) |
| Project additions | JavaScript addons listed in `addons/enabled.js`, of the installed package | A tab is part of a plugin compiled into the project binary |

### Command-line tools

| `fprime-gds` | `fprime-gk` | Note |
|---|---|---|
| `fprime-gds` | `fprime-gk run` | |
| `fprime-cli command-send` | `fprime-gk command-send` | A refusal prints the reason and exits 1; `--dry-run` prints the packet; `--wait` waits for the completion or error event |
| `fprime-cli events`, `channels` | `fprime-gk events`, `fprime-gk channels` | `fprime-gk` adds `--history`, `--no-follow`, `--list`, `--order` |
| `fprime-cli command-send --list` | `fprime-gk commands`, `fprime-gk command-send --list` | Lists and searches the commands of the dictionary |
| `fprime-cli file-uplink` | `fprime-gk file-uplink` | Both wait until the flight software confirms the file; `fprime-gk` needs the destination |
| `fprime-cli send-raw` | `fprime-gk send-raw` | |
| `fprime-seqgen` | `fprime-gk seqgen` | Same binary, but for a microsecond `fprime-seqgen` loses in some fractions of a second; errors name file, line and column |
| `fprime-prm-write`, `fprime-prm-decode` | `fprime-gk prm-write`, `fprime-gk prm-decode` | Same files |
| `fprime-merge-dictionary` | `fprime-gk merge-dictionary` | |
| `fprime-dp decode`, `fprime-dp validate` | `fprime-gk dp decode`, `fprime-gk dp validate` | Same options. `dp decode` writes plain values where `fprime-dp` wraps each in a description of its type |
| `fprime-dp comlog` (after 4.4.0) | none | The products of `Svc.ComLoggerDp` are not turned back into events and channels |
| `fprime-comm-bridge` | none | No bridge to another ground system |
| none | `fprime-gk files` | The uplink queue and the downlinked files |
| none | `fprime-gk tui` | An interactive command line on a three-pane terminal screen |
| none | `fprime-gk check` | See above |

The command-line tools of `fprime-gk` talk to the running GDS over HTTP (`--url`); those of `fprime-gds` join its
ZeroMQ bus.

### Integration tests and scripting

| | `fprime-gds` | `fprime-gk` |
|---|---|---|
| Test API | `IntegrationTestAPI`, on the standard pipeline, in the test process | `fprime_groundkit.TestApi`, on the HTTP API of a running `fprime-gk`; standard library only |
| pytest fixture | `fprime_test_api` | `fprime_test_api` (also `groundkit_api`); the predicates are importable under their Python GDS names |
| Methods | | Same names and arguments, with the differences and the few dropped ones listed in [python-client.md](python-client.md#compared-with-integrationtestapi) |
| Test log | `.xlsx` (openpyxl) | Text |
| Files and data products in a test | Read from the disk of the GDS | `await_file_downlink`, `await_data_product` return the content over the API |
| Scripting outside tests | The standard pipeline, in Python | `fprime_groundkit.Client`, or any HTTP and WebSocket client ([api.md](api.md)) |

### Plugins and customization

| | `fprime-gds` | `fprime-gk` |
|---|---|---|
| Kind | Python packages found through entry points when the GDS starts | Rust crates compiled into a project binary; nothing is loaded at run time |
| Categories | `framing`, `communication`, `data_transport`, `gds_function`, `gds_app`, `data_handler` | Adapter, framing layer, decoder, encoder, record handler, storage, HTTP route, tab, subcommand, option |
| Built-in features | Part of the package | The stock features are plugins on the same interface: a project leaves one out (`without`, `disabled_plugins`) or replaces it |
| Existing Python plugins | work | do not work; each is written again in Rust |
| Skill needed | Python | Rust, and JavaScript for a tab |
| Example | | `examples/custom-gds`, built and run by the checks ([plugins.md](plugins.md)) |

### Link: adapters and framing

| | `fprime-gds` | `fprime-gk` |
|---|---|---|
| TCP | `ip` (server, or client with `--ip-client`; also listens for UDP) | `tcp-server` (default), `tcp-client` |
| UDP | `udp` | `udp` |
| Serial | `uart` | `uart` |
| Others | `tcp-fast-server`, `tcp-fast-client`, `udp-fast`, `none` | none |
| Default framing | `space-packet-space-data-link` (CCSDS Space Packets in TM and TC frames) | `ccsds`, the same |
| Other framings | `fprime`, `raw-space-packet`, `raw-space-data-link`, `space-packet-space-data-link-asm`, `space-packet-splitter`, `tm-frame-aggregator`, `no-op` | `fprime`, `ccsds-space-packet`; `framing_layers` of the configuration file stacks the layers by name |
| Bytes no frame matches | `--output-unframed-data` writes them to a file | Stored as records with a reason, listed in the Advanced tab |

### Storage and history

| | `fprime-gds` | `fprime-gk` |
|---|---|---|
| History | In memory, for the life of the processes | SQLite, one database per run or one across runs (`--database`); `--storage memory` for none |
| On disk | `event.log`, `channel.log`, `command.log`, `recv.bin`, `sent.bin` in the log directory | `gk-run.db` (every record), `raw.log`, `app.log` in the run directory; the text logs are made from the records on request |
| After a restart | The text logs remain; the page starts empty | The runs remain and are browsed in the page; `fprime-gk run --replay <database>` serves them without a link |
| Retention | The log directories are kept | `--storage-sqlite-keep-runs`, at start; no size limit |

### Data products

| | `fprime-gds` | `fprime-gk` |
|---|---|---|
| Decode and validate a file | `fprime-dp decode`, `validate` | `fprime-gk dp decode`, `validate` |
| ComLogger products | `fprime-dp comlog` (after 4.4.0) | none |
| In the page | none | The Data Products tab, for the directory of `--data-products-dir` |
| Over the API, in tests | The Python decoder class | `GET /api/v1/data-products`, `Client.data_products`, `TestApi.await_data_product` |

### Security defaults

| | `fprime-gds` | `fprime-gk` |
|---|---|---|
| Sign-in, roles, TLS | none | none |
| Page and API address | `127.0.0.1:5000` | `127.0.0.1:5000` |
| Link address | `0.0.0.0:50000`: every interface | `127.0.0.1:50000`: this machine, unless another address is named; a warning is logged for one that is not local |
| Host and origin of a request | No check in the Flask application | Checked against `--bind` and `--allow-host` |

Both are tools for a development machine or a trusted laboratory network, not for operations.

### Performance

Not measured. No claim is made either way.

## What fprime-gk has on top

- A database of every record, runs that can be browsed later, and replay without a link.
- The Data Products tab and the data-product routes of the API.
- One process and one binary, with the page and every tool inside.
- A documented HTTP and WebSocket API that the page, the tools and the Python client all use.
- `fprime-gk tui`, `fprime-gk files`, `fprime-gk check`.
- Stock features built as plugins, so a project binary can leave out or replace any of them.
- Local-only defaults for the link, and host and origin checks on the API.
- Records for what went wrong: discarded bytes, unknown packets, decode errors, plugin faults, storage gaps.
- Commands, sequences and parameter values that the types refuse are refused before anything is sent.

## What fprime-gds has that fprime-gk does not, or does differently

- A package on PyPI: the wheel of `fprime-gk` is installed by its address. Every change is checked on Linux only.
- Plugins in Python loaded at start, and the plugins that exist today. `fprime-gk` plugins are Rust, compiled in.
- `fprime-comm-bridge`, the `tcp-fast` and `udp-fast` adapters, running with no adapter (`none`), the
  `data_transport` plugins that reach another ground system (YAMCS).
- The framings `space-packet-space-data-link-asm`, `raw-space-data-link`, `space-packet-splitter` and
  `tm-frame-aggregator`.
- `fprime-dp comlog`, which 4.4.0 does not have yet.
- `settings.ini` and `--root`.
- XML dashboards and Vue addons; a project renderer for channels.
- Text logs written as files during the run, and the `.xlsx` test log.
- The JSON of `fprime-dp decode`, with each value wrapped in its type.
- A few members of the test API (`data_callback`, `pipeline.client_socket`, `uplink_file(packets=...)`).

## What stays the same for the operator

- The tabs, their names and their order; the page at `http://127.0.0.1:5000`; the flight link on port 50000.
- The same dictionary (JSON), the same default framing, the same `Ref` out of the box.
- The names and main options of the tools: `command-send`, `events`, `channels`, `file-uplink`, `send-raw`,
  `seqgen`, `prm-write`, `prm-decode`, `merge-dictionary`, `dp decode`, `dp validate`.
- The sequence text format and the binaries written from it; the parameter files.
- Integration tests: the fixture `fprime_test_api` and its methods.
- The uplink and downlink of files, with the same packets.
