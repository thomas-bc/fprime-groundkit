# Requirements

What `fprime-gk` is required to do, each requirement with an identifier that the code and the checks name in their comments (`UI-3`, `STO-9`), and whether version 0.1.0 meets it. How it is built is in [architecture.md](architecture.md); what is not built is in [known-limitations.md](known-limitations.md).

Terms used with one meaning throughout:
- **Extension point**: a Rust trait (or the JavaScript tab contract) that a plugin implements.
- **Plugin**: a crate that registers one or more extension-point implementations under a unique name.
- **Capability**: something a user can do with the GDS (send a command, filter events).
- **Record**: one stored and streamed item (an event, a channel sample, a sent command, a status change).
- **Channel**: one telemetry channel sample. **Telemetry packet**: a packed group of channels.

## 1. Goals

| ID | Goal |
|---|---|
| G1 | Re-implement the F Prime Ground Data System (GDS) from scratch in Rust, in a new repository. |
| G2 | Feel familiar: similar tabs, similar command-line tools, similar test concepts. Parity of capability, not an identical copy. |
| G3 | Plugin-able by default: built-in features use the same public extension points projects use. A goal, not an absolute rule; exceptions are listed in [architecture.md](architecture.md#what-is-not-a-plugin). |
| G4 | Low maintenance for the F Prime team: small core, clear code, projects customize without us. |
| G5 | Scriptable from Python, for operations scripts and integration tests. |
| G6 | Persistent storage in a database. |
| G7 | Browse and view data products in the UI. |

## 2. Non-goals

- Compatibility with existing Python GDS plugins.
- XML dictionaries; the old threaded TCP server and ZeroMQ middleware; `fprime-seqgen` as a Python tool (its function moves to SEQ-1).
- A dedicated protocol for running an adapter or framing outside the GDS process. Framing always runs in the GDS process. A bridge that holds the link in another process is required by CLI-4 and is not built.
- Automatic deployment discovery (`fprime-gds -d`): the dictionary and application paths are given by option or configuration file.
- Compiling `FpySequencer` sequences (its own compiler is used; the GDS uplinks the result).
- More than one flight software link per GDS process.
- Publishing to PyPI or crates.io (PyPI: revisit later, [maintaining.md](maintaining.md#publishing-to-pypi-later)).
- Loading plugins without compiling (no dynamic libraries, no WebAssembly).
- Reading the current GDS dashboard file format.
- Windows without WSL.

## 3. Requirements

Verification: **UT** unit test, **IT** integration test against the `Ref` deployment or a scripted fake flight software, **INS** inspection. "Trace" names the goal served. "Verif." is how the requirement is to be verified. "Status" says whether 0.1.0 meets it: **Met** with the test or the file that shows it, **Partly** or **Not met** with what is missing. A test file named here is run by `scripts/check.sh`; "by inspection" means no test shows it.

### 3.1 Customization

| ID | Requirement | Trace | Verif. | Status |
|---|---|---|---|---|
| CUS-1 | A project shall be able to add plugins by building its own GDS binary with cargo, from a `main` that lists the default plugins and its own. | G3 | IT (example binary in CI) | Met: `examples/custom-gds`, `examples/custom-gds/check.py` |
| CUS-2 | The repository shall provide a stock binary containing all default plugins. | G4 | IT | Met: `crates/groundkit/src/main.rs`, `tests/ref/test_ref.py` |
| CUS-3 | Every capability of sections 3.2 to 3.8 shall be delivered by a plugin through the extension points ([plugins.md](plugins.md)), except the items listed in [architecture.md](architecture.md#what-is-not-a-plugin), each with its reason. | G3 | INS (that list against the crate graph) + UT (dependency check MNT-1) | Met: `scripts/check.sh` (crate graph), `crates/groundkit/src/lib.rs` (the list of plugins) |
| CUS-4 | A project shall be able to omit or replace any default plugin from its `main` without editing GDS source; the stock capabilities of the remaining plugins shall still work. | G3 | IT (build without Charts; build with a replaced framer) | Met: `examples/custom-gds` (built without `channels` and `charts`), `crates/groundkit-core/tests/registry.rs` (`override_decoder`) |
| CUS-5 | A single plugin crate shall be able to deliver backend logic, web routes, a UI tab, command-line arguments and subcommands together. | G3 | IT (example plugin does all five) | Met: `examples/custom-gds/src/lib.rs` (`NotesPlugin`: kind, route, tab, subcommand; options in `CameraPlugin`) |
| CUS-6 | A project framer shall be usable on the link, a project adapter shall carry the link, and a project UI tab shall appear in the browser, each selected or enabled without a GDS source change. | G3 | IT (example custom framer, adapter and tab) | Partly. Met: framing layer and tab, `examples/custom-gds/check.py`, `tests/browser/test_plugins.py`. Not met: no example of a project adapter ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| CUS-7 | A project plugin shall be able to add a new kind of record that is stored, queryable through the API, streamed to clients and readable from Python without changes to the core, the storage plugin or the Python client. | G3, G5 | IT (example record kind) | Met: `examples/custom-gds/check.py` (`example.note`) |
| CUS-8 | A project shall be able to register a custom renderer for a channel or a type, and a custom input for a command argument type, inside the built-in tabs. | G3 | IT | Not met: a module may run `setup(gds)`, but the stock tabs take no renderer and no input from it ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| CUS-9 | At run time an operator shall be able to select among compiled-in adapters, framing profiles and storage plugins, and disable any plugin other than the selected adapter, framing layers and storage, by option or configuration file. | G3 | IT | Met: `crates/groundkit/tests/cli.rs` (a plugin is disabled in the configuration file only) |
| CUS-10 | Startup shall fail with a message naming both plugins when two plugins register the same plugin name, route prefix, tab identifier, subcommand, argument, record kind or decoder match rule, when a required extension point (adapter, framing profile, storage) has no implementation, and when a plugin requires a record kind that no compiled-in plugin provides. | G3, G4 | UT | Met: `crates/groundkit-core/tests/registry.rs` |
| CUS-11 | The public extension points shall be versioned with semantic versioning; a breaking change shall change the major version (minor version before 1.0). | G4 | INS + UT (an automatic check of the interface) | Partly. Met: the interface is `groundkit_core::prelude`, its changes are listed in `CHANGELOG.md`. Not met: no automatic check of the interface ([known-limitations.md](known-limitations.md#requirements-not-met)) |

### 3.2 Flight link and data handling

| ID | Requirement | Trace | Verif. | Status |
|---|---|---|---|---|
| LNK-1 | The GDS shall load the F Prime JSON dictionary: commands, events, channels, parameters, types, constants, telemetry packets, data product containers and records. | G2 | UT | Met: `crates/groundkit-dictionary/tests/dictionary.rs` |
| LNK-2 | The GDS shall exit non-zero with a message naming the file and the first problem when the dictionary is missing, is not valid JSON (an XML dictionary is named as such), has duplicate identifiers, or has a type that contains itself. | G2 | UT | Met: `crates/groundkit-dictionary/tests/dictionary.rs` |
| LNK-3 | The GDS shall provide adapters for TCP client, TCP server, UDP and UART. | G2 | IT (TCP, UDP), UT with a pseudo-terminal (UART) | Met: `plugins/comm-tcp/tests/tcp.rs`, `tests/ref/test_ref.py` (TCP); unit tests of `plugins/comm-udp/src/lib.rs` and `plugins/comm-uart/src/lib.rs`. UDP and UART are not run against flight software |
| LNK-4 | The GDS shall provide framing profiles for the F Prime protocol and for CCSDS (Space Packet inside TM/TC Space Data Link frames). | G2 | UT (vectors from flight software), IT | Met: `plugins/framing-fprime/tests/framing.rs`, `plugins/framing-ccsds/tests/vectors.rs`, `tests/ref/test_ref.py`. The start word of the F Prime profile is an option (`--framing-fprime-start-word`): `tests/link/test_start_word.py` |
| LNK-5 | The GDS shall decode events, channels and telemetry packets, and shall record every decoded item. | G2 | UT, IT | Met: `plugins/events/tests/events.rs`, `plugins/channels/tests/channels.rs`, `tests/ref/test_ref.py` |
| LNK-19 | Facts a framing layer learns about a packet (with CCSDS framing: application identifier, virtual channel, spacecraft identifier, sequence count) shall be passed to the decoder with the packet and kept on the resulting records. With framing that provides none, the metadata shall be empty. | G2, G3 | UT, IT (`Ref` over CCSDS framing) | Met: `tests/ref/test_ref.py` (`records_carry_what_the_framing_knows`) |
| LNK-21 | A request to check a command without sending it (dry run) shall validate and encode it as LNK-10 does and return the packet bytes; nothing shall be sent and nothing recorded. A request with a parameter or a member of the body that the route does not have shall be refused, not sent. | G2 | UT, IT | Met: `plugins/commands/tests/routes.rs` |
| LNK-22 | An operator shall be able to disable the link through the API and the UI (the adapter is closed and not retried; sends are rejected as under LNK-11) and enable it again, without restarting the GDS. | G2 | IT | Met: `crates/groundkit-core/tests/core.rs`, `crates/groundkit-shell/tests/api.rs` |
| LNK-23 | Each sent command shall be one item whose state can be updated after sending (rejected, failed, sent, and later completed or failed on board when a plugin reports it); clients shall see the latest state. | G2 | IT | Met for rejected, failed and sent: `plugins/commands/tests/commands.rs`, `tests/browser/test_commanding.py`. No stock plugin reports completion on board in the command record; `fprime-gk command-send --wait` reads it from the events (`tests/cli/test_online.py`) |
| LNK-20 | A project shall be able to register a decoder for a packet type, for a packet metadata value (for example an application identifier), or for both, without a change to the core. | G3 | IT (example decoder registered by application identifier) | Met: `examples/custom-gds/check.py` (`CameraPlugin`), `crates/groundkit-core/tests/registry.rs` |
| LNK-24 | The value of the packet type of commands, channels, events, files and telemetry packets shall be the one the dictionary gives it (`FW_PACKET_COMMAND`, `FW_PACKET_TELEM`, `FW_PACKET_LOG`, `FW_PACKET_FILE`, `FW_PACKET_PACKETIZED_TLM` of the enumeration `ComCfg.Apid`), and the value of F Prime as distributed when the dictionary does not have it. | G2 | UT | Met: `plugins/channels/tests/channels.rs`, `plugins/commands/tests/commands.rs`, `plugins/files/src/packet.rs` |
| LNK-6 | When the link is absent at start or is lost, the GDS shall keep running, report the link state (LNK-12) and retry every second without restart. | G2 | IT | Met: `crates/groundkit-core/tests/core.rs`, `crates/groundkit-core/tests/link.rs` |
| LNK-7 | Every chunk of bytes received and sent shall be written, with its ground time and direction, to raw log files in the run's log directory. | G2 | IT | Met: `tests/link/test_link.py` |
| LNK-18 | The GDS shall give one text log per record kind (events, channels, commands), made from the stored records of the live run, in the Logs tab and at `GET /api/v1/logs/<name>`. | G2 | UT | Met: unit tests of `plugins/logs/src/lib.rs` |
| LNK-17 | The GDS shall write its own log to the terminal, directly and not through the database, so that storage and pipeline faults are logged. A log line that cannot be written shall be dropped; the link, storage and the API shall keep running. | G2, G4 | IT | Met: `tests/cli/test_visible.py` (`run_logs_no_control_character`), `tests/cli/test_log.py` |
| LNK-8 | Bytes that do not deframe, packets of an unknown type or identifier, and packets whose payload does not match the dictionary shall each be recorded with their bytes and a reason, and counted; none shall stop the processing of later data. | G2 | UT, IT | Met: `crates/groundkit-core/tests/core.rs`, `crates/groundkit-core/tests/link.rs` (the start of a frame when the connection ends), `plugins/framing-fprime/tests/framing.rs`, `plugins/framing-ccsds/src/lib.rs` (the parts of a packet that a TM frame does not complete) |
| LNK-9 | Every length or count read from the link, a file or the dictionary shall be checked against a configured maximum and against the bytes available before memory is allocated or data is read. Defaults: frame 1 MiB, file transfer 1 GiB, data product 256 MiB. A deframer shall hold at most one maximum frame of unmatched bytes and discard the oldest beyond that (recorded under LNK-8). | G4 | UT (fuzzing in CI, MNT-6) | Partly. Met: `crates/groundkit-dictionary/tests/dictionary.rs`, `plugins/framing-fprime/tests/framing.rs`, `tests/dp/robustness.rs`, `crates/groundkit/tests/hostile.rs`, `plugins/files/tests/routes.rs` (an upload over `max-upload-bytes` or into a full queue is refused; a downlink costs the bytes sent, whatever size it names). Not met: a downlinked file has no maximum size; no fuzzing target ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| LNK-10 | The GDS shall encode and send a command only after checking the opcode and every argument against the dictionary (type, range, enumeration value, string length); a failed check shall be returned to the caller as an error and nothing shall be sent. | G2 | UT, IT | Met: `plugins/commands/tests/commands.rs`, `plugins/commands/tests/routes.rs` |
| LNK-11 | A command or raw-send request made while the link is down shall be rejected with an error and shall never be held for later release. The reply to a send request shall be success only after the bytes were written to the adapter, and shall not wait for storage. | G2 | IT | Met: `crates/groundkit-core/tests/core.rs` |
| LNK-12 | The GDS shall report through the API and show in the UI at all times: link state, time of last received data, counts of frames decoded and bytes discarded, counts of decode errors and unknown packets, storage state, the state of each plugin. | G2, G4 | IT | Partly. Met: all but the time in the UI, `crates/groundkit-shell/tests/api.rs`, `tests/browser/test_shell.py`; the time of last received data in the API and `fprime-gk files queue`, `crates/groundkit-core/tests/link.rs`, `plugins/files/tests/routes.rs`, `tests/files/test_transfers.py`. Not met: the page does not show the time of last received data ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| LNK-13 | The GDS shall be able to start the flight software application as a child process (`--app`), capture its output to `app.log` in the directory of the run, log its exit, and terminate it when the GDS stops. The GDS shall also run without one. | G2 | IT | Met: `tests/launch/test_launch.py`, unit tests of `crates/groundkit/src/launch.rs`, `plugins/comm-tcp/tests/tcp.rs` (the adapter gives the arguments of the application) |
| LNK-14 | On an interrupt or terminate signal the GDS shall stop the link, write all accepted records to the database and terminate the child application before exiting; after 5 s it shall exit regardless, killing the child application and logging what was not written. | G6 | IT | Met: `crates/groundkit-core/tests/link.rs` (stop), `tests/launch/test_launch.py`, `examples/custom-gds/check.py` (`examples/custom-gds/src/bin/blocking.rs`: a handler, a route, a decoder and a framing layer that block for ever) |
| LNK-15 | TCP server and UDP adapters shall accept one peer, record the peer address, refuse or ignore any other host while that peer is connected, and take their listen address from an option. | G2 | IT | Partly. Met: TCP server, `plugins/comm-tcp/tests/tcp.rs`. Not met: no check shows it for the UDP adapter ([known-limitations.md](known-limitations.md#requirements-not-met)) |

### 3.3 Files, sequences, parameters

| ID | Requirement | Trace | Verif. | Status |
|---|---|---|---|---|
| FIL-1 | The GDS shall uplink files with a queue that supports pause, resume, remove and cancel, a configurable chunk size and cooldown, and progress reporting. An uplink that fails after its start packet shall be followed by a cancel packet, and the next file shall start only when the flight software has answered for the last one or 2 s have passed, so that no event about one file ends another. | G2 | IT | Met: `plugins/files/tests/routes.rs`, `tests/files/test_transfers.py` |
| FIL-4 | The uplink queue shall be paused whenever the link is not connected, including at start; when the link drops, the active uplink shall end as failed. The queue shall stay paused until an operator resumes it with the link connected. | G2 | IT | Met: `tests/files/test_transfers.py` |
| FIL-5 | An uplink that makes no progress for a configurable time (default 20 s) shall end as failed and visible, and the queue shall continue with the next file. | G2 | IT | Met: `tests/files/test_transfers.py` |
| FIL-2 | The GDS shall receive downlinked files, report progress, and end a transfer that receives no data for a configurable time (default 20 s) as failed and visible. | G2 | IT | Met: `plugins/files/tests/routes.rs`, `tests/files/test_transfers.py` |
| FIL-6 | When configured for CFDP (option `protocol`, default `fprime`), the GDS shall uplink a file through the queue of FIL-1 as a CFDP class 1 transaction to `Svc.Ccsds.CfdpManager`: Metadata, File Data and EOF PDUs with the configured entity ids and the modular checksum, each after the packet type of a file packet. A packet selection and the cancel packet of FIL-1 shall be refused. | G2 | IT | Met: `plugins/files/tests/routes.rs`, `tests/ref/test_ref_cfdp.py` |
| FIL-7 | A CFDP uplink shall end as finished when the flight software reports its transaction received, as failed when it reports it failed or refused for lack of room, and as sent, visible as unconfirmed, when it reports neither. The queue shall not start more transactions than `CfdpManager` receives at a time. | G2 | UT, IT | Met: `plugins/files/src/uplink.rs`, `plugins/files/tests/routes.rs`, `tests/ref/test_ref_cfdp.py` |
| FIL-8 | When configured for CFDP, the GDS shall build each downlinked file from the class 1 PDUs of one source entity and transaction, whatever their order and with duplicates, and finish it only when the EOF PDU is received and size and modular checksum agree. A PDU received after the transfer has ended, a Metadata PDU included, shall start no transfer. A transfer that receives no PDU for the time of FIL-2 while EOF or data is missing shall end as failed and leave no file. | G2 | IT | Met: `plugins/files/tests/routes.rs`, `tests/ref/test_ref_cfdp.py` |
| FIL-9 | A CFDP PDU that is malformed, of class 2, for another entity, with a checksum type other than modular, or of a directive that class 1 does not use shall be reported, shall not fault the plugin and shall give no file with content other than what was sent. | G4 | UT, IT | Met: `plugins/files/src/cfdp/pdu.rs`, `plugins/files/tests/routes.rs` |
| FIL-10 | When the dictionary has commands of an instance named `cfdpManager`, none of `fileDownlink`, and the protocol is `fprime`, or the reverse with `cfdp`, the GDS shall give one warning at start, in its log and in its status. The protocol shall stay the one configured. | G2 | IT | Met: `plugins/files/tests/routes.rs` |
| FIL-11 | A downlink of F Prime file packets that ends with a gap in its sequence indices shall end as failed, whatever its checksum. What was received shall be kept under a name that says it is incomplete, never under the name of the file. The partial file of any other downlink that fails, is canceled or is in progress when the GDS stops shall be removed. | G2 | IT | Met: `plugins/files/tests/routes.rs` |
| FIL-3 | Every name of a file on the ground machine that is received from the flight software or from an API client shall be reduced to a base name inside the configured storage directory (a destination path on the spacecraft is passed unchanged); a name that would resolve outside it shall be rejected, and no name given to a received file shall start with a dot. The same check shall be applied when a file is read or served, including for paths found in database records. | G4 | UT, IT (database with a crafted path) | Met: `plugins/files/tests/routes.rs`, `plugins/files/src/lib.rs` |
| SEQ-1 | The GDS shall validate a text command sequence against the dictionary and build the binary file that `Svc::CmdSequencer` accepts, equal to the output of `fprime-seqgen` for the valid files of the fixture corpus, in-process and without starting another program. | G2 | UT (valid files of the corpus compared with `fprime-seqgen` output; invalid input refused) | Met: `plugins/sequences/tests/fixtures.rs` |
| SEQ-2 | The GDS shall uplink a built sequence file, and any already-built sequence file, through FIL-1. | G2 | IT | Met: `tests/browser/test_sequences.py` |
| PRM-1 | The GDS shall decode a parameter database file to JSON and encode JSON to a parameter database file (functions of `fprime-prm-decode` and `fprime-prm-write`), with a parameter identifier of the size of `FwPrmIdType` in the dictionary ([difference from the Python tools](migrating-from-fprime-gds.md)). A string that a sequence cannot hold, or that the JSON does not give back unchanged, shall be reported with the name of its parameter. | G2 | UT (round trip, fixtures from flight software) | Met: `plugins/params/tests/vectors.rs`, `crates/groundkit/tests/cli.rs` |

### 3.4 Browser UI

| ID | Requirement | Trace | Verif. | Status |
|---|---|---|---|---|
| UI-1 | The GDS shall serve its user interface to a web browser; the frontend shall be JavaScript shipped inside the binary and shall load nothing from another host. | G2 | IT (browser test with network blocked) | Met: `tests/browser/test_shell.py` (`every_request_of_the_page_goes_to_the_gds_itself`) |
| UI-2 | The UI shall provide each capability of table 3.4-A. | G2 | IT (one browser test per row) | Met, with the limits of [known-limitations.md](known-limitations.md#the-page): `tests/browser/` has one file per tab; Dictionaries and Logs are loaded by `tests/browser/test_shell.py` only |
| UI-3 | A tab that fails to load or throws shall be replaced by an error panel naming the plugin; the other tabs shall keep working. | G3, G4 | IT | Met: `tests/browser/test_plugins.py` |
| UI-4 | All text that originates from the link, a file, the dictionary or the database shall be displayed as text, never interpreted as HTML or script. | G4 | IT (injection strings in events, file names, data products) | Met: `tests/browser/test_commanding.py`, `tests/browser/test_files.py`, `tests/browser/test_dashboard.py`, `tests/dp/test_dp_server.py` |
| UI-5 | The UI shall be served with a Content Security Policy that allows scripts, styles and connections from the GDS origin only forbids inline script and `eval`, and forbids showing the page inside a frame of another site. | G4 | IT | Met: `crates/groundkit-shell/tests/api.rs`, `tests/browser/test_shell.py` |
| UI-6 | Files downloaded through the UI shall be sent as attachments with content sniffing disabled. | G4 | IT | Met: `plugins/files/tests/routes.rs` |

Table 3.4-A, UI capabilities (parity list):

| Tab | Capabilities |
|---|---|
| Commanding | Pick a command by name with search; typed argument inputs with validation errors shown; send; history of sent commands with outcome; resend from history |
| Events | Live table; filter by text, severity, component; pause and resume scrolling; colour by severity; time display in flight time and ground time |
| Channels | Latest value per channel; filter; display of structures and arrays; limits highlighted; telemetry packet view when a packet set is loaded |
| Uplink | Choose files and destination; queue with pause, resume, remove, cancel; progress |
| Downlink | List of transfers with progress and state; download a received file |
| Dictionaries | Browse commands, events, channels, parameters with search; dictionary version shown |
| Charts | Plot one or more numeric channels over time; pause; zoom; several charts |
| Logs | View and follow the text log of each record kind and of the records the GDS writes about itself |
| Sequences | Edit sequence text; validate with errors shown by line; build; uplink |
| Dashboard | Arrange channel, event, chart and command widgets on a page; save and load a layout (new format: JSON data naming widgets by identifier, never code) |
| Advanced | Settings, GDS status and statistics, loaded plugins and versions |
| Data Products | See [3.6 Data products](#36-data-products) |

### 3.5 Command-line tools

| ID | Requirement | Trace | Verif. | Status |
|---|---|---|---|---|
| CLI-1 | `fprime-gk run` shall start the GDS; every option shall also be settable from a configuration file given by `--config`, or `fprime-gk.toml` in the current directory when present (its path is printed at start), with the command line taking precedence. | G2 | IT | Met: `crates/groundkit/tests/cli.rs` |
| CLI-2 | `fprime-gk check` shall load the configuration, dictionary and plugins, print what would be started (with the options of `run` that name the flight software: the dictionary, the application and the directory it would run in), and exit without opening the link. | G4 | IT | Met: `crates/groundkit/tests/cli.rs` |
| CLI-3 | Against a running GDS, the command line shall: list and follow events and channels with filters by identifier, component and search string and optional JSON output; list commands; send a command and, when asked, wait for its completion or error on board; send raw bytes; uplink a file (functions of `fprime-cli`). | G2 | IT | Met: `tests/cli/test_online.py`, `crates/groundkit/tests/cli.rs` (a search selects the same items with and without JSON output; `--timeout` with `--no-follow`; `send-raw` reads a regular file only), `plugins/online/src/lib.rs` (the groups of `--hex-string`) |
| CLI-4 | `fprime-gk comm-bridge` shall forward data between two adapters, with or without framing, without the rest of the GDS. A GDS shall work with its adapter connected to such a bridge that holds the flight software link. | G2 | IT (including the GDS behind a bridge) | Not met: there is no bridge ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| CLI-5 | Without a running GDS, the command line shall: decode and validate a data product file (`fprime-dp decode`, `validate`), decode and write parameter files (PRM-1), build a sequence (SEQ-1), and merge dictionaries (`fprime-merge-dictionary`). | G2 | UT, IT | Met: `tests/dp/test_dp_cli.py`, `plugins/params/tests/vectors.rs`, `plugins/sequences/tests/fixtures.rs`, `plugins/dictionary-tab/tests/merge.rs`, `crates/groundkit/tests/cli.rs` |
| CLI-6 | `fprime-gk --version` shall print the GDS version, the API version and each compiled-in plugin with its version. | G4 | IT | Not met: `fprime-gk --version` prints the version of the GDS only. `fprime-gk check` lists the plugins with their versions; `GET /api/v1/version` gives the version of the API ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| CLI-7 | `fprime-gk skill` shall print, byte for byte, the Agent Skill file of the repository on operating a GDS (`.agents/skills/fprime-groundkit/SKILL.md`), without reading a configuration file, a dictionary or a GDS. Every subcommand and option that file names shall exist. | G2 | IT | Met: `crates/groundkit/tests/cli.rs` |

### 3.6 Data products

| ID | Requirement | Trace | Verif. | Status |
|---|---|---|---|---|
| DP-1 | The GDS shall index data products from two sources: completed file downlinks, and a watched local directory given by option. | G7 | IT | Partly. Met: the watched directory, `tests/dp/index.rs`. Not met: a completed downlink is indexed only when the watched directory is the downlink directory ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| DP-2 | The Data Products tab shall list indexed products with container name, identifier, flight time, priority, size, source and validation result, and filter on each. | G7 | IT | Met: `tests/browser/test_data_products.py`, `tests/dp/test_dp_server.py` |
| DP-3 | Selecting a product shall show its decoded header and records; selecting it again shall close them. | G7 | IT | Met: `tests/browser/test_data_products.py` |
| DP-4 | The tab shall export a decoded product as JSON equal to the output of the command-line decoder (CLI-5) for the same file. | G7 | IT | Met: `tests/dp/test_dp_server.py` |
| DP-5 | A product that fails validation (checksum, truncated, unknown container, over the size limit) shall be listed with the error. | G7 | UT, IT | Met: `tests/dp/index.rs`, `tests/dp/test_dp_server.py` |
| DP-6 | A file in the watched directory shall be indexed only when it is a regular file (symbolic links are not followed) and its size has not changed for 2 s; a file that later changes shall be indexed again. | G7 | IT | Met: `tests/dp/index.rs` |
| DP-7 | The same product arriving from both sources (equal content hash) shall be listed once, with both sources. | G7 | IT | Met for equal content in the watched directory: `tests/dp/index.rs`. There is one source (DP-1) |
| DP-8 | The index shall hold the file name relative to the storage or watched directory and the content hash, not the content; a product whose file is gone, or lies outside the directories configured for this run, shall be listed as missing and shall not be read. | G7 | IT | Met: `tests/dp/index.rs`, `tests/dp/test_dp_server.py` |

### 3.7 Storage

| ID | Requirement | Trace | Verif. | Status |
|---|---|---|---|---|
| STO-1 | Every record (events, channels, sent commands with their outcome, discarded and undecodable data, file transfers, data product index entries, status changes) shall be stored in a database. | G6 | IT | Met: `crates/groundkit-core/tests/core.rs`, `tests/storage/test_storage.py` |
| STO-2 | The default storage plugin shall use SQLite compiled into the binary. | G6 | INS | Met: `Cargo.toml` (`rusqlite`, feature `bundled`) |
| STO-3 | With `--database <file>` the GDS shall open that file, creating it if absent, keep its existing records visible, and add new records to it. Without the option it shall create `<log directory>/<start time>/gds.db` and keep it after exit. | G6 | IT | Met: `plugins/storage-sqlite/tests/conformance.rs`, `tests/storage/test_storage.py` |
| STO-4 | Each start shall create a new run in the database holding the start time, the dictionary content and its versions, and the plugin list. Every record shall carry its run and the ground receive time. | G6 | IT | Met: `tests/storage/test_storage.py` |
| STO-5 | A record from an earlier run shall be displayed with the values decoded at the time; a dictionary that differs from an earlier run's shall produce a warning in the log and status, not a refusal. | G6 | IT | Met: `tests/storage/test_storage.py` |
| STO-6 | A release shall open databases of every earlier schema version, migrating a file opened for writing after copying it to `<file>.bak`. Opening a database with a newer schema version shall exit non-zero with a message naming the file, its schema version and the supported versions. | G6 | UT (fixture file per released schema version) | Met: `plugins/storage-sqlite/tests/conformance.rs` (newer schema), unit test of `plugins/storage-sqlite/src/lib.rs` (migration). Schema 1 is the only one released |
| STO-16 | The status shall report the database size and free disk space, with a warning below a configurable free-space threshold. | G6 | IT | Met: `plugins/storage-sqlite/tests/conformance.rs` |
| STO-7 | All clients shall see the same history, including records received before they connected. History and current-state requests shall default to the current run and shall accept a run; the UI shall show which run is displayed. State left unfinished by an earlier run (a transfer in progress) shall never be shown as current. | G6 | IT | Met: `tests/storage/test_storage.py`, `tests/browser/test_tables.py` (`a_stored_run_is_shown_read_only_with_its_records`) |
| STO-8 | A project shall be able to replace the storage plugin. | G3 | IT (in-memory storage plugin used by tests) | Met: `plugins/storage-memory/tests/conformance.rs` |
| STO-9 | A storage commit that fails, does not finish within 2 s, or would go to a database file that is no longer at its path (removed, renamed or replaced) shall be reported in the log, the API status and the UI; decoding, live delivery to clients and commanding shall continue. Records accepted meanwhile shall be delivered to clients marked as not stored and shall not be written later. When storage accepts records again, the range lost shall be reported as a gap, with the first and last missing sequence numbers, in the status, in the database, and to any client whose replay crosses the gap. | G6 | IT (fault injection: failing and hanging storage) | Met: `crates/groundkit-core/tests/storage_failure.rs` (a storage that fails, hangs or panics), `plugins/storage-sqlite/tests/conformance.rs`, `tests/storage/test_run_directory.py` (a run directory removed) |
| STO-14 | A sequence number shall never be used for two records, including after a restart that follows a storage failure. | G6 | IT | Met: `tests/storage/test_storage.py` |
| STO-15 | A database file that fails to open, fails its integrity check, or whose tables are not those the GDS writes (a table or a column missing, added or declared otherwise) shall cause a non-zero exit with a message naming the file; the GDS shall not repair or replace it. | G6 | UT | Met: `plugins/storage-sqlite/tests/conformance.rs` |
| STO-10 | A database file already opened for writing by another GDS shall cause a non-zero exit with a message naming the file. | G6 | IT | Met: `plugins/storage-sqlite/tests/conformance.rs`, `tests/cli/test_database_in_use.py` |
| STO-11 | After the GDS process is killed, at most the records accepted in the last 200 ms shall be missing, and the database shall open without repair. | G6 | IT | Met: `tests/storage/test_storage.py` |
| STO-12 | With `--read-only` and `--database`, the GDS shall serve the UI and API from the file without opening a link and without modifying the file; operator routes shall return an error. | G6 | IT (file hash unchanged) | Met: `plugins/storage-sqlite/tests/conformance.rs`, `tests/storage/test_storage.py` |
| STO-13 | A database file shall be opened with SQLite's defensive settings for untrusted files. | G4 | UT | Met by inspection: `plugins/storage-sqlite/src/lib.rs` (`SQLITE_DBCONFIG_DEFENSIVE`); no test |

### 3.8 Network API, scripting and testing

| ID | Requirement | Trace | Verif. | Status |
|---|---|---|---|---|
| API-1 | The GDS shall expose one network API (HTTP with JSON, and a WebSocket stream) used by the UI, the online command-line tools (CLI-3) and the Python client. | G5 | INS | Met: `crates/groundkit-shell/src/api.rs`, `crates/groundkit-client/src/lib.rs`, `python/fprime_groundkit` |
| API-2 | The API shall be described by an OpenAPI document kept in the repository and checked against the server in CI. | G4, G5 | UT | Not met: the API is described in [api.md](api.md), by hand ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| API-3 | The API shall carry its version in the path and in a version endpoint. | G5 | UT | Met: `crates/groundkit-shell/tests/api.rs` |
| API-4 | 64-bit integers shall be encoded as decimal strings, non-finite floats as the strings `NaN`, `Infinity`, `-Infinity`, bytes as base64, ground time as an ISO 8601 UTC string with microseconds, and flight time as an object with time base, context, seconds and microseconds. | G5 | UT | Met: `crates/groundkit-shell/tests/api.rs`, `crates/groundkit-dictionary/tests/dictionary.rs` |
| API-5 | Every record shall carry a sequence number that increases in storage order. A client shall be able to read records after a given sequence number and continue with live records with none repeated and none missing, except a gap reported under STO-9. | G5, G6 | IT | Met: `crates/groundkit-core/tests/core.rs`, `crates/groundkit-shell/tests/api.rs`, `tests/ref/test_ref.py` |
| API-6 | A client that reads the live stream too slowly shall be disconnected with a notice carrying the last sequence number sent; it shall not delay other clients, decoding or storage. | G5 | IT | Met: `crates/groundkit-shell/tests/api.rs` |
| API-7 | A history query shall return at most a configured number of records (default 1,000, maximum 10,000) with a cursor for the next page. A request body over a configured size shall be rejected. | G5 | UT | Met: `crates/groundkit-shell/tests/api.rs` |
| API-8 | A malformed or invalid request shall return an HTTP 4xx status with a JSON body holding an error code and message, and shall have no other effect. | G5 | UT | Met: `crates/groundkit-shell/tests/api.rs` |
| SCR-1 | A Python client package shall provide: send a command; read and await events and channels; read sent-command history; uplink and downlink files; read GDS status; and generic access to any record kind and any route. | G5 | IT | Met: `python/tests/unit/test_client.py`, `tests/cli/test_ref_integration.py` |
| SCR-2 | The Python client shall not depend on the Rust build and shall refuse to run against an unsupported API version with a message naming both versions. | G5 | UT | Met: `python/tests/unit/test_client.py` |
| SCR-3 | The Python package shall provide a pytest fixture, the predicates of the current Test API, and the operations of table 3.8-A under the same names. | G5 | IT (the `Ref` integration tests pass with edits limited to imports and fixture setup; tests that run `fprime-seqgen` call SEQ-1 instead) | Met: `tests/cli/test_ref_integration.py`, `python/tests/unit/test_test_api.py` |
| SCR-4 | A test shall be able to start from "now": the fixture shall take the current sequence number at start and search only later records; clearing a history shall move that client's starting point and shall delete nothing. | G5 | IT | Met: `python/tests/unit/test_test_api.py` |
| SCR-5 | The Python client shall write a test log file listing each command sent, each assertion with its result, and the records matched. | G5 | IT | Met: `python/tests/unit/test_test_api.py` |
| SCR-6 | Predicates shall be evaluated in the Python process; the server shall accept structured filters only and shall never evaluate client-supplied code. | G4 | INS | Met: `python/tests/unit/test_client.py` (`predicates_run_locally`) |

Table 3.8-A, Test API operations kept by name: `send_command`, `send_and_await_event`, `send_and_await_telemetry`, `send_and_assert_command`, `send_and_assert_event`, `send_and_assert_telemetry`, `await_event`, `await_event_sequence`, `await_event_count`, `assert_event`, `assert_event_sequence`, `assert_event_count`, `await_telemetry`, `await_telemetry_sequence`, `await_telemetry_count`, `assert_telemetry`, `assert_telemetry_sequence`, `assert_telemetry_count`, `get_event_pred`, `get_telemetry_pred`, `translate_command_name`, `translate_event_name`, `translate_telemetry_name`, `clear_histories`, `get_command_test_history`, `get_event_test_history`, `get_telemetry_test_history`, `uplink_file`, `uplink_file_and_await_completion`, `uplink_sequence`, `uplink_sequence_and_await_completion`, `dictionaries` (with `dictionary_path`), `start_test_case`, `log`, `get_latest_time`, `test_assert`, `predicate_assert`, `set_tlm_packet_level`. Not kept: the sub-history operations (`get_*_subhistory`, `remove_*_subhistory`), `set_event_log_filter`, `wait_for_dataflow`, `get_deployment`, `get_config_file_path`, `load_config_file`, `get_mnemonic`, `get_prm_db_path`; a filtered `client.records(...)` query replaces the sub-histories.

### 3.9 Security

Trust boundaries: bytes from the link, files (data products, downlinks, sequences, dictionaries), database files and API requests are untrusted. Plugins are compiled in by the project and are trusted code.

| ID | Requirement | Trace | Verif. | Status |
|---|---|---|---|---|
| SEC-1 | By default the API and UI shall listen on 127.0.0.1 only; another address shall require an explicit option. | G4 | IT | Met: `plugins/comm-tcp/tests/tcp.rs` (`the_default_address_is_local`, for the link); the default of `--bind`, and `crates/groundkit/tests/cli.rs` (another address is warned about at start and in the status) |
| SEC-9 | An earlier run's dictionary and records read from a database file shall be treated as untrusted data: parsed with the limits of LNK-2 and LNK-9, displayed under UI-4, and never used as a file path without FIL-3. | G4 | IT | Met by inspection: a stored dictionary is read by the loader of LNK-2; `tests/storage/test_storage.py` replays a run |
| SEC-5 | Each sent command, raw send, uplink, sequence and uplink-queue action record shall carry the client that requested it (client name, remote address). | G4 | IT | Partly. Met: the name the client gives, `crates/groundkit-core/tests/core.rs`. Not met: the remote address is not recorded ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| SEC-6 | Configuration values declared secret by a plugin shall not appear in the log, the API, the UI or the database. | G4 | UT | Met: `examples/custom-gds/check.py` (`examples/custom-gds/src/bin/secret.rs`: an option declared secret is `<set>` in `check`, is in nothing served or written, and is not in the error of a configuration file that does not parse); `crates/groundkit-core/src/config.rs` (tests: a refused value, a syntax error on its line and `Debug` of the options do not show it) |
| SEC-7 | The GDS shall start child processes only from its startup configuration, never from the content of an API request. | G4 | INS | Met by inspection: `crates/groundkit/src/launch.rs` is the only place that starts a process |
| SEC-10 | A request whose `Host` is not the GDS (`localhost`, a loopback address, the address of `--bind`, a name of `--allow-host`), or whose `Origin` is another site, shall be refused: a page of another site open in the browser of an operator shall neither read nor command the GDS. | G4 | UT | Met: `crates/groundkit-shell/tests/api.rs` |

Not required yet: the first use is a local run.
- Access tokens when the GDS listens on a network address.
- Operator and viewer roles.
- A browser sign-in page and session cookie.

To keep these cheap to add later, the shell is the single place every request passes through.

### 3.10 Maintainability

| ID | Requirement | Trace | Verif. | Status |
|---|---|---|---|---|
| MNT-1 | The core crate shall depend on no plugin crate. A plugin crate shall depend on the core and on no other plugin crate, except for its tests (`[dev-dependencies]`); plugins interact only through records, the uplink service and the API. | G4 | UT (dependency graph check in CI) | Met: `scripts/check-manifests.py`, `tests/checks/test_manifests.py` |
| MNT-2 | Each plugin shall be unit-tested against test doubles provided by the core (fake context, in-memory storage, scripted adapter). | G4 | INS | Met: `plugins/*/tests/`, on `crates/groundkit-core/src/testing.rs` |
| MNT-3 | An end-to-end test against the `Ref` deployment, built in CI, shall run on every change. | G4 | INS (CI configuration) | Met: `.github/workflows/check.yml` (job `ref`) |
| MNT-11 | A comparison test shall run the same `Ref` scenario against this GDS and against the current `fprime-gds`, and shall fail on any difference in the decoded data or in the bytes sent on the link ([CONTRIBUTING.md](../CONTRIBUTING.md#checks)). Wording, option reading and the order of refusals are not compared. | G2 | IT (CI) | Met: `tests/compare/compare.py`, nightly |
| MNT-4 | Every crate shall forbid `unsafe` code by attribute, and CI shall run `cargo fmt --check` and `cargo clippy` with warnings denied. | G4 | UT (CI) | Met: `scripts/check-manifests.py`, `scripts/check.sh` |
| MNT-5 | Every dependency of every crate shall be declared once, in the workspace `Cargo.toml`; adding a dependency shall be a reviewed change of that file and of `Cargo.lock`, and CI shall check licences and advisories with `cargo deny`. | G4 | UT (CI) | Met: `scripts/check-manifests.py`, `cargo deny check`, both in `scripts/check.sh fast` |
| MNT-6 | Framers, decoders, the data product decoder, the dictionary loader and the sequence compiler shall return an error, and never panic, on any input; CI shall fuzz each. | G4 | UT (fuzzing) | Partly. Met: `crates/groundkit/tests/hostile.rs`, `tests/dp/robustness.rs`, `plugins/sequences/tests/fixtures.rs`, `plugins/params/tests/vectors.rs`, `crates/groundkit-dictionary/tests/dictionary.rs` (generated and damaged input). Not met: no fuzzing target ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| MNT-7 | A panic in a plugin task shall be caught, recorded and shown in the status (LNK-12); the link, storage and the other plugins shall keep running. | G3, G4 | IT (example plugin that panics) | Met: `crates/groundkit-core/tests/core.rs`, `examples/custom-gds/check.py` (`FaultyPlugin`) |
| MNT-10 | Every storage plugin shall pass the storage conformance tests provided by the core (ordering, filters, paging, run scoping, replay). | G3, G4 | UT | Met: `plugins/storage-memory/tests/conformance.rs`, `plugins/storage-sqlite/tests/conformance.rs` |
| MNT-8 | Each extension point shall have one worked example plugin in `examples/` built in CI, and one how-to page. | G4 | INS | Partly. Met: record kind, decoder, handler, route, tab, framing layer, subcommand in `examples/custom-gds`; widget in `examples/browser-gds`; all in [plugins.md](plugins.md). Not met: no example of an adapter, an encoder or a storage; the stock plugins are the models ([known-limitations.md](known-limitations.md#requirements-not-met)) |
| MNT-9 | The GDS shall build and pass its tests on Linux and macOS. | G4 | UT (CI matrix) | Partly. Met: Linux, `.github/workflows/check.yml`; macOS builds and passes a part of the tests, `.github/workflows/release.yml`. Not met: the other tests on macOS ([known-limitations.md](known-limitations.md#requirements-not-met)) |
