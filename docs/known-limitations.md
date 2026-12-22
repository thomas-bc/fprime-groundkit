# Known limitations

What `fprime-gk` 0.1.0 does not do. Differences from the Python GDS that are deliberate are in
[migrating-from-fprime-gds.md](migrating-from-fprime-gds.md).

## Access

- There is no sign-in, token or role. Whoever reaches the address of `--bind` reads the data and commands the
  flight software; whoever reaches the address of the link is taken for the flight software. Both default to
  this machine only. The address of the client is not recorded with a command; a client names itself.
- The HTTP server does not serve TLS.

## Running

- `fprime-gk run --deployment` starts one application. It does not read `settings.ini` and has no `--root`.
- `disabled_plugins`, `framing_layers` and `[tab_order]` can be set in the configuration file only.
- The `tcp-server` adapter keeps listening while the link is disabled.
- A file uplink has no flow control: packets leave every `--files-cooldown` seconds (0.01) whether or not the
  flight software has read the ones before. Flight software that stops reading for longer than its file
  uplink queue covers (10 packets in `Ref`, so 0.1 s) gets them at once and may end on an assert, as `Ref`
  does. A longer cooldown widens the margin.
- A second Ctrl-C does not shorten the stop.
- The log of the GDS itself goes to the terminal, not to a file.

## Storage

- Retention is by run (`--storage-sqlite-keep-runs`), applied at start. There is no size limit: a disk that
  fills is a storage failure, with a warning before it.
- Records received while storage has failed are shown live and are not stored afterwards.
- The text logs are served for the live run only.

## The page

- In a stored run, Uplink, Downlink, Charts, Logs and Sequences are not available: they work on the live GDS.
- Events keeps the last 200,000 events in the browser; older ones are reached through the API.
- The Dashboard reads its own JSON format. The XML dashboards of `fprime-gds` are not read.
- A dashboard widget type of a project is found by the name of its custom element (`gds-widget-<name>`); there
  is no list of the widget types offered.
- The page has no build step and no automatic accessibility audit. Controls are labelled and reachable by
  keyboard; a chart is not described to a screen reader.

## CFDP

File transfer over CFDP ([user-guide.md](user-guide.md#file-transfer-over-cfdp)) is class 1 only, with what
`Svc.Ccsds.CfdpManager` sends by default. Not supported:

- Class 2 (acknowledged). A class 2 downlink is refused. `CfdpManager` sends a file it is given without a
  class (a data product of `DpCatalog`) as class 2 until its parameter is set:
  `FileHandlingCfdp.cfdpManager.FILEINDEFAULTCLASS_PRM_SET CLASS_1`.
- A CRC on PDUs, large-file PDUs (64-bit sizes), a checksum type other than the modular one.
- More than one CFDP channel.
- Segment metadata and TLV options.
- Starting a downlink from the ground other than by the flight command `SendFile`: there is no
  `file-downlink` tool.
- An empty file cannot be downlinked from `Ref`: `CfdpManager` refuses it (`TxZeroLengthFile`).
- A lost PDU is not asked for again: the transfer fails or stays unconfirmed, and is started again by hand.
- The pacing of the uplink queue is that of the defaults of `CfdpManager`, `MaxSimultaneousRx = 5` and an
  `ack_timer` of 2 s: with other values the queue waits without need, or files are refused with
  `RxTransactionLimitReached`.

Class 2 would add the ACK, NAK and Finished PDUs with their timers and retry limits, the retransmission of the
segments a NAK names from the file that is kept, a Finished PDU when closure is requested, and the state of a
transaction kept until it is acknowledged. The PDU layer (`plugins/files/src/cfdp/pdu.rs`) and the table of
transactions are already apart from the rest, so it is an addition, not a rewrite.

## Not built

- `fprime-comm-bridge`, the `udp-fast` adapter, running without a link adapter (`--communication-selection none`).
- The YAMCS and XTCE tools of `fprime-gds` (`fprime-yamcs`, `fprime-to-xtce`) and the Fpy sequence tools
  (`fprime-fpyc`, `fprime-fpy-asm`).
- Project rules checked before a command is sent.
- A packaged release: `fprime-gk` is built from source, and `fprime_groundkit` is installed from the `python/` directory.

## Requirements not met

[requirements.md](requirements.md) gives a status to each requirement. Those that 0.1.0 does not meet, or
meets in part:

| Requirement | What is missing |
|---|---|
| CUS-6, MNT-8 | `examples/` has no project adapter, encoder or storage. The stock plugins are the models |
| CUS-8 | A project cannot give the stock tabs a renderer for a channel or a type, or an input for a command argument |
| CUS-11 | No tool checks that a change of the plugin interface comes with a new version |
| LNK-9 | A downlinked file has no maximum size. It takes the disk space of the bytes received |
| LNK-9, MNT-6 | There is no fuzzing target |
| LNK-15 | No check shows that the UDP adapter keeps to one peer |
| CLI-4 | There is no bridge (`fprime-comm-bridge`) |
| CLI-6 | `fprime-gk --version` prints the version of the GDS only |
| DP-1 | Data products are indexed from the watched directory only. A downlinked product is listed when `--data-products-dir` is the downlink directory |
| API-2 | There is no OpenAPI document. [api.md](api.md) is written by hand |
| SEC-5 | The address of the client is not recorded |
| MNT-9 | macOS is reported to build unchanged; it is not built or tested by the workflow |

## Checks

- The workflow runs on Linux only. A user reports that macOS builds unchanged; no check builds or tests it.
  Windows is not built.
- There is no fuzzing target. Property tests give generated bytes to every framing layer and decoder.
- The file uplink and downlink are checked against `Ref`, not against a simulated flight side with losses.
- No check runs a GDS for hours (a soak), and none measures throughput: growth of memory or of the database
  over a long run, and a loss of speed, are not caught.
- `Ref` is the only deployment the checks run against.
- No test opens a database to show SQLite's defensive settings are in force (STO-13 is met by inspection).
