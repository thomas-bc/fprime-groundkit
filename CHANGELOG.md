# Changelog

One line per change a user or a plugin author can see. Versions follow `Cargo.toml`.

## 0.1.0

First version.

### GDS

- `fprime-gk run`: one process holding the flight link, the storage, the HTTP API and the page.
- A stop that is not finished 5 s after the signal ends the process all the same (plugin code that blocks,
  a storage that is slow): the flight application is killed and the records not written are counted in the log.
- A signal that comes while the GDS starts, up to the line `listening on`, stops it in order once the
  start is done: it was not seen, and 5 s later the process ended with status 1 and the application killed.
- A standard error that is not read (a full pipe, a terminal stopped with Ctrl-S) no longer holds the GDS nor
  its stop: 10,000 lines of the log wait for the reader, the next ones are dropped. The log says how many, and
  `GET /status` has a warning and the counter `log_lines_dropped`.
- Ctrl-C ends `fprime-gk events`, `channels` and `repl` at once while their output is not read (`| less`); it
  waited for the reader. The records not printed yet are not printed, and the last line can be cut.
- `--deployment` finds the dictionary and starts the flight application; `--app`, `--no-app`, `--open`.
  Only an executable file of `bin/` is an application: a `PrmDb.dat` saved there no longer refuses the deployment.
- `GET /status` has `application`: whether the application the GDS started (`--app`, `--deployment`) runs,
  or the exit code or signal it ended with; `null` when the GDS started none. The header of the page says
  `application ended` beside the link state.
- `fprime-gk run` and `check` without a dictionary find the deployment of the F Prime project they are
  started in, under `build-artifacts`; when none or several fit, the error names what was found.
- Adapters `tcp-server`, `tcp-client`, `udp`, `uart`; framing profiles `ccsds`, `ccsds-space-packet`, `fprime`.
  The help of `--comm`, `--framing` and `--storage` lists the names each takes and the default.
- The `udp` adapter reads its socket in a task of its own and holds up to 16 MiB for the link: a burst of
  datagrams (a 300 kB file downlink) is no longer dropped at the socket while the link decodes and stores.
- The link and the page listen on this machine only by default.
- A dictionary of F Prime v3 (by its `frameworkVersion`) gives a packet type field of 4 bytes; an
  XML dictionary is refused by that name.
- CCSDS framing refuses at start a value no frame can have, from the option or, with the profile `ccsds`,
  the dictionary: a TM frame size above 65,535 bytes (it took up to 1 MiB, and held that many bytes of a
  link that sends no such frame), a spacecraft identifier above 1023, a virtual channel above 7
  (`--framing-ccsds-vcid` took 8 to 63, which a TC frame carries and a TM frame does not, so no telemetry
  was read).
- A dictionary that gives twice a name or a number that must be unique is refused at start, with the item and
  the duplicate: two events, channels or parameters of one name, two parameters of one identifier, two
  arguments of one name, an enumeration constant or its value twice, two structure members of one index. It
  was loaded: a command with two arguments of one name was recorded with one, and sent one value twice.
- `fprime-gk check` prints the size of the packet type field and where it comes from (the dictionary, its
  F Prime version, or neither).
- Records stored in SQLite, one database per run or one across runs (`--database`), with migration, retention
  by run and a free-space warning; `--storage memory`.
- A history request still running when the GDS stops is ended with an error: the stop waited for it, ended
  with status 1 after 5 s, and the database file alone lacked the records of the run.
- A dictionary with many channels in telemetry packets loads in a time that grows with their number, not
  with its square: 30,000 channels in packets added 2 s to each start of a GDS or of a tool that reads it.
- `--replay` serves the runs of a database without a link.
  A send or a file transfer asked of it answers 503 `read_only`, "this GDS replays a stored run", where it
  answered 503 `link_down` or 507 `no_directory`; `GET /files/downlink` lists and serves the files of
  `files/downlink` beside the database. `SendError::ReadOnly`, `Uplink::read_only` and `Context::stored_dir`
  are new for plugins.
  `docs/known-limitations.md` says how long a large database takes to open (21 s for 8.1 GB) and why.
  The cursor of a GDS that only serves a database (`--replay`, `--read-only`) is the last record stored of
  its run, so `fprime-gk events --history --no-follow` prints the run.
- A database whose tables are not those a GDS writes (a table or a column missing, added or declared
  otherwise) is refused when it is opened, with what differs; a missing table is no longer made again.
- A command is written to the link within 10 s of the request or dropped: `POST /api/v1/commands` then
  answers the new error 504 `not_sent_in_time`, the record has `outcome: "rejected"` with the reason, and
  nothing is sent later. `?deadline=<seconds>` gives a shorter one (`fprime-gk command-send --deadline`,
  `send_command(deadline=)` in Python; the page gives 5 s). For plugins: `Uplink::send_within`,
  `Link::write_packet_within`, `SEND_WITHIN`, and the variants `SendError::NotInTime` and `LinkError::Late`.
- A request body sent slower than 8 KiB a second, however regularly, is refused: slow senders no longer
  hold the connections of the API.
- A client that reads nothing of its answer for 30 s is closed: it no longer holds a connection of the API.
- The record stream is closed by a text or binary message of its client and reads none of more than 125
  bytes (it read up to 64 MiB and dropped it). A ping is still answered.
- The record stream sends a WebSocket ping every 30 s and drops a client from which nothing came between
  two of them: the streams of clients that were gone without closing were held until the GDS was restarted,
  and 128 of them refused every later stream (503 `too_many_streams`). A client that reads answers by itself.
- An `x-groundkit-run` header whose value is not text is refused (409 `run_changed`), and so is an `Origin`
  whose value is not text (403); each was taken for an absent header.
- Configuration file `fprime-gk.toml`; `fprime-gk check` prints what would start, and takes `--deployment`,
  `--app` and `--no-app` as `run` does.
- `run` logs and `check` prints the directory the flight application runs in: the one `fprime-gk` is started from.
- An address whose port another program holds is refused with a message that says so and names the option
  that moves it (`--bind`, `--comm-tcp-address`, `--comm-udp-recv-port`).
- A downlinked file is never hidden: a leading `./` or `/` of its flight path is left out and a name that
  would start with a dot takes a `_` before it (`./DpCat/a.fdp` is `DpCat_a.fdp`, was `._DpCat_a.fdp`).
- `fprime-gk skill` prints an Agent Skill (`SKILL.md`) on operating a GDS, for the AI agent of a user to install.
- A flight application that cannot be started (`--deployment`, `--app`) ends `run` before storage is opened:
  a database kept across runs (`--database`) holds no run of it. The application is now started before the
  storage is opened, not after the link.
  `docs/known-limitations.md` says what follows from that order: what the application wrote stays when storage
  then refuses the database, and the application runs unread while a large database is opened.
- A failing decoder, handler, adapter or storage is reported and contained; the rest keeps running.
- A database replaced or removed during a run no longer leaves its write-ahead log for the next database of
  that name, which lost its own records to it: `<file>-wal` and `<file>-shm` are renamed to
  `<file>.lost-run-<run>-wal` and `-shm`, and the storage failure names them; at the stop too, when no
  record came after the database left its path.
- A log directory whose file system stops taking writes (a frozen or hung mount) no longer holds the whole GDS:
  the raw log is written by a thread of its own, the link, the API and commanding go on, and storage is `failed`
  after 2 s as for any commit that does not finish. Up to 16 MiB of raw log lines wait for the file; the lines
  beyond are dropped and counted in `raw log not written`, and a stop waits at most 2 s for those that wait.
- A database or its write-ahead log emptied during a run (`: > gds.db-wal`, `truncate -s 0 gds.db`), or one
  SQLite reports as damaged or unreadable (a malformed file, a disk I/O error), is a failed storage for the
  rest of the run: the status and a warning name the file, records are marked as not stored, and the database
  is neither read nor written again. The commits went on, the status said `ok`, and what was stored could not
  be read after the stop.
- A read that storage refuses (`/records`, `/records/latest`, `/runs`, a `/stream` with `after_seq`) answers
  503 `storage_failed` with what storage said, where it answered 500 `internal`. A `/stream` without
  `after_seq` reads nothing stored and is opened while storage is failed. `events` and `channels` open theirs
  with `after_seq`, so that no record falls between what is stored and what is live: one started then ends
  with the 503, and one that was following goes on.
- `command-send --wait` reads what is stored before it sends, and when storage refuses that read it says so
  and sends nothing. The command was sent, and then reported with the refusal as if it had no outcome.
- A read of storage is waited for 10 s at most: `/records`, `/records/latest`, `/runs` and a `/stream` with
  `after_seq` then answer 503 `storage_failed`, and `events` and `channels` end with that error. On a log file
  system that takes no write they were held until it took writes again, `--timeout` or not.
- A run directory, a database or a raw log removed, renamed or replaced during a run is reported: storage is
  `failed` in the status and records are marked as not stored, where they were lost while the status said `ok`.
  A storage failure of any cause is now also listed in the `warnings` of the status, until the GDS stops.
- The packet types are those of the dictionary: a project whose `ComCfg.Apid` gives `FW_PACKET_PACKETIZED_TLM`
  or another type a value of its own has its packets decoded and its commands and files sent with that value
  (`PacketType::in_dictionary`); they were `gds.unknown_packet` records.
- A storage that fails again while it writes the `gds.storage_gap` record loses no gap: the next gap record
  names what the lost one named. Records of a transient kind alone are no recovery of a failed storage.
- A handler that falls behind is no longer given records stored before it subscribed, those of an earlier
  run included: a file uplink is not stopped by an old `FATAL` event.
- `WS /api/v1/stream`: a stream with `kind` is sent the `gds.storage_gap` published after it went live, and a
  stream opened with `after_seq` during a commit slower than 2 s is sent the records of that commit before `live`.
- `--data-products-max-records` (100,000 by default): a data product with more records is listed with an
  error and is not decoded, by the GDS and by `fprime-gk dp decode`. A product of a few kilobytes could
  take gigabytes of memory.
- `GET /api/v1/data-products` lists every product of the run; it listed 10,000 at most.
- Decoding a data product for one client no longer delays the answers to the others.
- A telemetry packet with a channel that does not decode keeps its other channels; that channel is one
  `gds.decode_error` record. A packet whose values are not the size of its channels in the dictionary is a
  decode error, and a dictionary with several packet sets is a warning of the status: the first is used.
- An event, channel or telemetry packet identifier beyond 32 bits is a decode error; it was read as the
  identifier of its low 32 bits.
- The time base and the time context of a flight time are kept up to 32 bits (`FwTimeBaseStoreType`,
  `FwTimeContextStoreType`); a value beyond 32 bits is a decode error, and a data product with such a value
  is listed as not valid, with that error.
- File transfer over CFDP class 1 with `Svc.Ccsds.CfdpManager`: `--files-protocol cfdp`, with
  `--files-cfdp-ground-entity` and `--files-cfdp-flight-entity`. Uplink through the same queue and
  `file-uplink`; a downlink is started by the flight command `SendFile`
  ([user-guide.md](docs/user-guide.md#file-transfer-over-cfdp)).
- A CFDP Metadata PDU that comes within 2 s after its transfer has ended (the last PDU of a reordered
  transfer, or a second one) is reported as a problem and no longer adds a transfer that fails.
- A CFDP downlink in progress when the GDS stops ends as `failed` with the reason `the GDS stopped`, as one
  of file packets does. Its last record said `transferring`.
- A CFDP downlink whose Metadata and EOF PDUs give two sizes is `failed` in either order. It was `finished`,
  with the size of the EOF PDU, when the EOF PDU came first.
- A dictionary with `cfdpManager` commands and the files protocol `fprime`, or with `fileDownlink` commands
  only and `cfdp`, gives one warning at start, in the log and in the status. The protocol stays as configured.
- Bytes that wait for the rest of a frame when a connection ends, and with CCSDS framing the parts of a
  packet that a lost or wrong TM frame leaves without its start or its end, are `raw.discarded` records
  with a reason and are in `bytes_discarded`; they were in no record.
- A dictionary with a number in escaped braces in a format string (`{{0..1023}}`) loads: it was refused as a
  field with a width above 512.
- A field of a format string that does not fit its value (`{c}` with -1) is left as written, and the fields
  after it are filled: they were left as written too.
- A field of a format string with a width is what the Python GDS writes: a character is at the right of its
  width and takes the `0` flag (`{5c}`, `{05c}`; it was at the left, without zeros). A 64-bit integer under `{f}`,
  `{e}` and `{g}`, and a Boolean under any conversion (1 or 0), are written; the field was left as written.
- The text of a channel that is an array or a structure (`display_text`, which `fprime-gk channels`, the
  REPL and the TUI print) has each member without a format string as the record has it: `[0,1]`, where it
  was `["0","1"]`. A 64-bit integer stays text, as in the value.
- An `F32` without a precision in its format string (`{}`), and one of a channel value written as text, has
  the digits of 32 bits (`0.1`, `-3.4e+38`): it had those of the 64-bit number that carries it
  (`0.10000000149011612`). The number of the record JSON is unchanged.
- `commit_timeout_ms = 0` in the configuration file is refused at start and by `check`: it was accepted, every
  commit was then over its limit, and records were delivered and not stored.
- A plugin whose option has the name of an option of `run` or `check` (`--no-app` for an option `app` of a
  plugin `no`) is refused at start as a conflict with `core`; the command line panicked.

### Page

- Tabs: Commanding, Events, Channels, Uplink, Downlink, Sequences, Dictionaries, Logs, Charts, Dashboard,
  Advanced, Data Products.
- One table on every tab: filter, sort, pages, follow latest, column choice, CSV export.
- A sorted column has its numbers in the order of their values: negative numbers, decimals, exponents and
  `0x` identifiers were ordered as text. A held table counts the rows that arrive when its tab is full, and
  a table setting the browser holds in another type is no longer used.
- `Follow latest` on a sorted table drops the sort and shows the newest rows; it showed the oldest ones
  under a descending sort. A held table no longer filters and sorts its rows again for each row that
  arrives: with 200,000 events sorted by time, the page was busy more than a second per event.
- A table column of a plugin that throws for a row no longer ends its tab: the cell reads
  `(cannot be shown)`, the other rows stay, and the console of the browser has the error once.
- CSV export: `-Infinity` is written as the table shows it; it had an apostrophe before it, as a text that a
  spreadsheet would run as a formula has.
- Commanding: a float `-0.0` keeps its sign in the history, in a loaded row and when it is sent again: the
  row read `0` and Resend sent `+0.0`.
- Commanding: an `F32` argument is shown in the history with the digits of 32 bits, as it was typed (`0.1`,
  `-3.4e+38`), not with those of the 64-bit number that carries it (`0.10000000149011612`,
  `-3.3999999521443642e+38`). The value sent, and sent again, is unchanged.
- Events: the events of the run are read once for the header counters and the tab; each read the whole
  history and held a stream of its own. `gds.records.follow` takes `keep` for a reading that followers share.
- Run selector: any stored run, read only; the tabs that work on the live GDS only say so.
- Run selector: an address that names a run the database does not hold (`?run=99`) says `Run 99 is not
  stored` and to choose one, where it said that the tab "GDS" failed, with a stack. The notice of a GDS that
  was restarted is said once, by the page loaded because of it: it stayed over a run chosen afterwards, after a
  reload, and in a window opened from the page.
- Run selector: the notice of a GDS that was restarted names the run that is over with the time it started
  (`run 1, started 2026-12-22 15:03:11, is over`): without `--database` the new live run is run 1 as well.
- Light and dark themes on every tab.
- The header has two rows, the tabs on the second; the tab shown, and the sub-tab shown within a tab, is
  filled with orange (`--highlight` and `--on-highlight` for the tab of a plugin). Text of the page is 14 px.
- The status bar names `Last record` what it named `Records` (the last sequence number the GDS gave, over all
  the runs of the database, not a count of the run), and its items read `unknown` while the GDS does not
  answer: the peer, `Storage ok`, the run and the counts of the last answer stayed as if current.
- A stream of new records only that is cut before its first record is opened again for new records only:
  the page asked for every record stored, and the light of the header said data was arriving.
- A status request without an answer no longer replaces the answers of the requests sent after it: the
  header said `not answering` for a second while the GDS answered.
- The Dictionaries and Channels tabs show a dictionary the GDS loads whose packet set or packet has no
  `members`, whose `libraryVersions` is a text or whose `annotation` is no text: they showed an error panel.
- Channels marks a sample older than a minute as stale; its checkbox `Show the last sample received`
  replaces the setting of Advanced.
- `Clear All` of the problems of Advanced is kept for the run it was made in: it no longer hides the
  problems of another GDS at the same address whose run has the same number. `gds.run` has `started`.
- A value the browser holds for what `Clear All` cleared that is not a sequence number is not used: it
  ended the Advanced tab.
- Advanced keeps the last 200,000 problems in the page, as Events keeps its events; it kept every one.
- Sequences editor with completion and errors as the text is written.
- Sequences: the message of a build without a file name (`Supply filename with .seq suffix`) goes once a name
  ending in `.seq` is written, instead of staying under the toolbar.
- Sequences: the text and the name being written are still there after the page was loaded again because
  the GDS was restarted (they were lost). The page sends the event `gds-reload` to `window` before it does so.
- Sequences: the editor of a page loaded on the Sequences tab measures its column of line numbers again once
  its style sheets are applied. Made before them (in Firefox, each time), it kept a column as wide as the
  editor, and the text written was out of view.
- Sequences: `Uplink` says that the file is queued and not sent, and why, when the uplink queue is paused or
  the link is not connected; it said `Uplinking to ...` whatever the queue did.
- Sequences: `Run` is disabled when the flight software says that it could not open, write or check the file
  uplinked (a directory that does not exist, say), until a file is received at that path: it stayed enabled
  for a file that is not on board.
- Charts, and the `chart` widget of the Dashboard: a sample earlier than the newest one by more than the axis
  shows (a flight clock that stepped back: flight software started again with an earlier time) starts the
  series again from it. The samples of before stayed in the chart, in the future of the new ones: they were
  drawn in their place, as if current, and the new ones were not drawn; the widget drew nothing. `Export Data`
  holds what is shown. An earlier sample within what the axis shows joins the others as before, and the axis
  ends at the newest sample, not at the last one that arrived. `Earth Received Time` plots by the time of
  arrival and is as it was.
- Dashboard from a JSON definition file; a project adds widget types.
- Dashboard: a definition is refused when the `args` of a command widget hold a whole number beyond 2^53 or
  `-0` as a number, with a message that asks for it as text: the button sent another value (`9007199254740993`
  as `...992`, `-0.0` as `0.0`) and said `sent`. A definition the browser kept is refused in the same way.
- `/favicon.ico` answers 204: a browser asks for it by itself, and the 404 was an error in the console of the
  first visit of every address.
- Controls are labelled and reachable by keyboard; column titles sort with Enter.
- Tables: the arrow of a sorted column points up when its values go up and down when they go down; it was the
  other way round.
- Uplink and Downlink: the `Progress` of the CSV file is what the row shows (`2311 / 2311 bytes (100%)`), not the
  percentage alone; the column still sorts by the percentage.
- Data Products: `Flight time` is written as the other tables write one (`2026-12-22T10:08:14.289628Z`), not as
  the seconds and microseconds of the header.
- Commanding: the error under the Command String goes when an argument is edited, the arguments are cleared
  or a command is chosen; it stayed, in red, after the command was sent from the form.
- Commanding: the red line of a send that was refused (`... was not sent: ...`) goes when an argument is
  edited; it stayed under the form while the value it was about was corrected.
- Commanding: a refused command whose array or structure argument holds one value has a history row and no
  longer ends the tab; `Resend` sends its row whatever the Command String holds; the Command String writes a
  `\` of a text as `\\`, and refuses a member the structure does not have, more elements than the array has
  and an array or a structure given for one value.
- Commanding: `Resend` pressed twice sends the command once: it waits for the answer of the GDS, as
  `Send Command` does.
- Commanding: a float of the Command String or of a history row that its field cannot show is no longer sent
  from an empty field: `+1.5` and `5.` are written `1.5` and `5`; `inf` and `nan` mark the field and are
  refused ([known limitations](docs/known-limitations.md#the-page)).
- A tab module that is not read, or whose `setup` has not ended, after 10 seconds is given up: the other tabs
  are shown and its tab is the error panel naming it; the page stayed without any tab. A tab pressed while
  the modules are read is shown once they are; it was an error panel until the page was loaded again.

### Tools

- `prm-write seq` writes the value of an array or structure parameter as a quoted JSON text, so that
  `seqgen` compiles the sequence.
- `prm-write seq` sets a string parameter to the text `prm-write dat` writes when it has a quote, a `\`
  or a character beyond ASCII (it wrote JSON escapes, which a sequence keeps as characters), and refuses a
  string a sequence cannot hold.
- `prm-write --defaults` writes the default of an enum parameter (it stopped at `M.Mode.ON`).
- `prm-decode` warns on the error output when a value has no exact JSON, as a string that is not UTF-8.
- `seqgen`, `POST /sequences/check` and `/sequences/compile`: arrays and objects nested more than 128 deep are
  a syntax error (they ended the process); a whole number beyond 128 bits is the float written (was
  1.7014118e38); a number beyond a double is refused for a string argument too; an integer beyond 64 bits in
  an array or object given to a string argument is refused (it was rounded). The routes compile off the
  threads of the runtime. `parser::Statement` has the fields `wide` and `beyond_double`, one entry for each argument.
- `seqgen`, `POST /sequences/check` and `/sequences/compile`: a command of a sequence has the packet type of
  the dictionary (`FW_PACKET_COMMAND`); "any" time base is the `TB_DONT_CARE` of the dictionary, so a
  dictionary with a time base field of 8 bits no longer has every sequence refused; the size printed is
  that of the records whatever the width of the field, and a sequence without a command no longer panics.
- `seqgen`, `POST /sequences/check` and `/sequences/compile`: a point of a number is followed by a digit, as
  for `fprime-seqgen` (`100.` and `5.e1` are a syntax error); a whole number beyond 64 bits is taken by a
  float member of an array or struct argument (it was refused as text that cannot keep it).
- `seqgen`, `prm-write` and `prm-decode` refuse an output that is the file they read (the default output of
  an input that has its extension already, the input named again, a link to it), as `dp decode` does; the
  input was replaced by the output.
- `prm-write dat` and `prm-decode` start a `.dat` file as the F Prime version of the dictionary does: no
  checksum before v4.2, a little-endian one at v4.2 (either order is read), a big-endian one from v4.3. The
  flight software of an older version refused the file written, and its own file was refused.
- `fprime-gk command-send`, `commands`, `events`, `channels`, `send-raw`, `file-uplink`, `files`.
- `fprime-gk commands`, `events --list`, `channels --list` and a `command-send` of an unknown name read each
  definition of the dictionary once: with 30,000 commands they took 24 s.
- `command-send`, the prompt and a sequence take a member of an array or a structure in the forms of a value
  given alone: `"NaN"`, `"Infinity"`, `"-Infinity"`, a number as text. They refused text there.
- The refusal of an argument that starts with a dash names `--arguments=-x`; it named `-- -x`, which is refused.
- `fprime-gk command-send --wait [seconds]` waits for the completion or error event of the command and exits
  0 or 1 by it. The event names the opcode only, so sends of one command are answered in order. A name that is not known lists first the one command it is the end of.
- `command-send --wait` opens its streams before it sends: it reports the outcome while storage has failed
  (it said that the flight software said nothing, and exited 1, although the command had completed).
- `command-send --wait` no longer counts a send that the GDS recorded with a time after this one: after the
  clock of the GDS was put back, an unanswered command of the time before made every later wait for that
  command say that the flight software said nothing, until the clock had passed it.
- `command-send --wait` reads an outcome that the GDS numbered before the send it answers (the GDS numbers
  a send after it wrote it to the link): it said that the flight software said nothing, and exited 1,
  although the command had completed.
- `fprime-gk command-send --wait` says that the command was sent when the wait fails after the send (the
  GDS stopped, or could not be read): `nothing was reported: <name> was sent, its outcome could not be
  followed: <why>`, exit 1. It printed only the error, as if nothing had been sent.
- `events --history` and `channels --history` print the stored history while they read it, in memory that
  does not grow with it. The order is that of the flight times within 1000 items: an item that arrived after
  more than 1000 printable items of later flight times is printed after them (it was printed in its place).
- `--search` selects the same items with and without `--json`: it reads the text line (it read the JSON
  with `--json`, where text that is not ASCII or holds a quote was never found and a key matched every item).
- `events` and `channels` with `--history --no-follow --timeout` exit 1 when no stored item matched (was 0).
- `events --history` and `channels --history` start with the stored items of the current run, as with
  `--no-follow` and as the page (on a `--database` used before, they printed the earlier runs too).
- A gap of storage is never printed as an event or a channel sample: `events` and `channels` say it on the
  error output (`warning: storage failed: the records 47 to 115 were not stored, ...`), and no tab of
  the page takes it for a record of its kind (it was a line without a name, an empty row of Events, a command
  never sent in the history of Commanding, and the error panel in place of Data Products). The Advanced tab
  lists the gap under Problems, as before.
- A flight time whose microseconds are 1000000 or more is shown with them carried into the seconds, by the
  command line, the page and the Python client alike (`00:01:41.000000`; the first two showed
  `00:01:40.1000000`, and the Python client `100.1000000s` for a time base that is not a calendar time).
  The raw time `(base(context)-seconds:microseconds)` and the record keep the two fields as received.
- `send-raw --hex-string` decodes each group between spaces by itself and refuses a group with an odd number
  of digits (`"0x1 0x2"` sent the byte `12`). `send-raw --bin-path` reads a regular file of at most 256 MiB
  and refuses a pipe or a device (it waited on a pipe without end).
- `-d` is the short form of `--dictionary` on every subcommand that takes a dictionary.
- `--framing` on the command line wins over `framing_layers` of the configuration file, which silently kept
  its layers.
- `fprime-gk check` refuses an address of `--bind` that `run` refuses, read by the code of `run` (`a b:80`,
  `999.1.1.1:5` and a name that does not resolve passed); a name of `[tab_order]` that is no tab is refused;
  `dp decode` without `--dictionary` reads the dictionary of the configuration file.
- Messages: a `--url` without a host (`""`, `http://`, `:5000`) is refused by name; it became a request to a
  host named `api`. A value `nan`, `inf` or a date of `[plugins.<name>]` that is refused is named as the file
  holds it, not as `"null"` or a JSON object. `command-send --wait 0` says `in 0 s`, not `in 0ns`.
- `fprime-gk check` refuses what `run` refuses before it opens the link, and makes no file to find out: an
  `--app` that is missing or cannot be executed, a `--database` that is empty, a directory, in a missing
  directory or not writable (with `--read-only`: missing), a `--logs` that is a file or cannot be made. They
  passed.
- `fprime-gk commands -d <dictionary>` lists from the file without a GDS, as `command-send --list -d` does; it
  was refused. `command-send <name>` with `-s`, `-i` or `-c` and no `--list` is refused; the command was sent
  and the filter dropped. The notice about `fprime-gds.yml` no longer reads `ip-client: false` and
  `no-app: false` as set.
- `file-uplink` and `files upload` need a destination, and their usage says so: without one they exit 2 as
  any wrong usage. A refusal, a failed or unconfirmed uplink and a time-out are printed on the error output,
  exit 1; the standard output keeps the progress and the receipt.
- `file-uplink` and `files upload` wait as long as the uplink progresses, and end after 60 s (and the pause
  between two packets) with no byte sent of the file or of one before it in the queue: the wait was 60 s in
  all, so a file of 300 kB at the default pacing was reported `did not complete` and then arrived. `--timeout`
  is a limit on the whole wait only when given. The message of a wait that ends says that the file is still
  queued, or still being sent.
- `dp validate` without `--dictionary` reads the dictionary of the configuration file, as `dp decode` does;
  `--guess-size` or `--header-size` keep it unread.
- `file-uplink` names the receipt event of the protocol in use when an uplink is not confirmed:
  `no 'FileReceived' event received`, or `no 'RxFileTransferCompleted' event received` over CFDP, where it
  follows the state of its own transfer.
- `events`, `channels` and the other tools that follow the stream of records end with an error
  when the GDS does not answer the opening of the stream within 30 s (they waited for ever), and say what the
  GDS answered when it refuses the stream: the `--allow-host` to give, or that too many streams are open
  (was `HTTP error: 403 Forbidden`).
- The reason of a refused stream is printed also when the answer comes in two parts, the head and then the
  body, as behind a proxy: `repl`, `tui` and the tools that follow records printed `404 Not Found: no message`.
  The rest of the body is read for 2 s and 64 KiB at most.
- `files upload` and `file-uplink` give the GDS, besides the 30 s of any request, the time it gives the body:
  30 s and then 8 KiB a second (the request was cut after 30 s in all).
- An error answer with no message of the API (a proxy, a server that is no GDS) is reported by its status:
  `431 Request Header Fields Too Large: no message` (was `no message`).
- `--url` takes a scheme in upper case (`HTTP://`) for the streams as for the requests.
- The tools follow no redirect: behind an address that answers 301, 302 or 303, `file-uplink` printed `Queued`
  and exited 0 with nothing queued. A redirect is now an error that names where it leads; 307 and 308, which
  were followed, are too.
- `fprime-gk repl` and `fprime-gk tui`.
  `cmd` refuses a line that names a parameter twice (`arg1=a arg1=b`); the last value was sent.
- `fprime-gk tui`: a paste of several lines runs nothing before Enter, as at the prompt of `fprime-gk repl`;
  the first line was sent. The screen asks the terminal for bracketed paste and puts it back when it leaves.
- `fprime-gk tui`: a line feed (Ctrl-J) outside the marks of a paste is Enter, as a carriage return is and as
  at the prompt of `fprime-gk repl`; a carriage return and the line feed after it are one Enter. The line
  feed was dropped: lines pasted with it on a terminal without bracketed paste were joined and none ran.
- `fprime-gk repl` and `fprime-gk tui`: Tab counts an argument in quotes that holds spaces as one argument; it
  offered the values of the wrong parameter after one.
- `fprime-gk seqgen`, `prm-write`, `prm-decode`, `merge-dictionary`, `dp decode`, `dp validate`.
- The help of `check` says that it does not listen (an address of `--bind` that is in use passes), and the
  help of `seqgen` that a refusal is on the standard output, as with `fprime-seqgen`; `prm-write` and
  `prm-decode` print theirs on the error output.
- The help of `seqgen --timebase` says that the time base is a number and that its default is `0xFFFF`, any time
  base: it named `any`, which the option refuses, as `fprime-seqgen` does.
- `prm-write` and `prm-decode` take a time that grows with the number of parameters, not with its square:
  with 30,000 parameters `prm-write` took 3 s more and `prm-decode` 1 s more.
- `prm-write` and `prm-decode` give the parameter identifier of a `.dat` file the size of `FwPrmIdType` in
  the dictionary, as `Svc::PrmDb` reads it. The Python `fprime-prm-write` and `fprime-prm-decode` differ:
  they always use 4 bytes, so the files are the same only where `FwPrmIdType` has 32 bits (the default).

### Interfaces

- A send asked while the GDS stops, once its tasks have ended (a request still open then), is refused with 503 `stopping`
  before a byte is written: the command was written to the link and executed, answered 502 `send_failed`
  and had no record. `SendError::Stopping` and `LinkError::Stopping` are new.
- `groundkit_core::RESERVE_BLOCK`: how many sequence numbers a storage that keeps its records reserves when a
  run begins. It is 1,000,000,000,000 (it was 1,000,000), so that a run after a long storage failure does not
  use the numbers of records already delivered. The numbers of a run that follows a killed one start higher.
- `Records::unwritten()`: how many records are accepted and not yet written by the storage.
- HTTP and WebSocket API version 1 under `/api/v1`.
- `POST /commands`: the JSON text of an array or a structure takes each member as a JSON value does, as a
  number or as text. An integer beyond 64 bits given as a number is refused as out of range; the message
  was `is not an integer`.
- `GET /logs/<name>?format=text` without `limit` answers the whole log, sent as it is read, and so does `Download`
  of the Logs tab: they gave the oldest 1,000 and 10,000 lines without saying so.
- `limit=0` of `GET /records` and `/records/latest` answers 400; it gave the default page of 1,000 records.
- `GET /records` and `/records/latest` write their answer from the records read, the same bytes as before:
  a JSON value of the whole page was built first, 4 times the memory (116 MB for a page of 10,000, now 42 MB).
- `POST /link` with `{"enabled": true}` on a link that is enabled changes nothing; it closed the connection and
  opened it again, which paused the uplink queue.
- A link enabled again is `disconnected` in `GET /status` at once; it stayed `disabled` until the flight
  software connected.
- `filter` on a field of type `text` compares text: `eq:7` no longer matches `007`, and `eq:nan` finds `nan`.
- `GET /records` with `text` or `filter`: a full page still has a `next` when the rows read for it reached
  their bound; the history ended there.
- `GET /records/latest` from SQLite gives the entity `""` and no entity one record each, as memory storage does.
- SQLite storage answers a query of more than 32,766 identifiers.
- A record of a database whose stored `body` is not JSON, or whose `meta` is not a JSON object, is served with
  `{"storage_error": "..."}` in its place and counted in one warning when the database is opened; it was
  served with the body `null` or the meta `{}`.
- `groundkit_params::Param::id` is a `u64` (it was a `u32`): a parameter identifier has the size of
  `FwPrmIdType`, up to 64 bits.
- `groundkit_dictionary::Type::Enum::constants` holds `i128` values (they were `i64`): a dictionary whose `U64`
  enumeration has a constant above 2^63-1 loads; it was refused with `enum constant without value`.
- A request whose `Host` is not `localhost`, a loopback address, the address of `--bind` or a name of
  `--allow-host`, or whose `Origin` is another site, answers 403.
- `StatusHandle::warn`: a plugin adds a warning to the status.
- A query parameter a route does not take answers 400 on every route under `/api/v1`, before the route acts:
  `GET /status?bogus=1`, `POST /link?enabled=false` and `POST /files/uplink/pause?x=1` were answered as if it
  were not there. The message names the parameters the route takes.
- A query parameter given twice answers 400 on every route under `/api/v1`, with the name of the parameter:
  `GET /records?limit=1&limit=2` was answered with one of the two. `kind`, `id` and `filter` of `/records`,
  `/records/latest` and `/stream` are lists and may be repeated. `GET /api/v1/` answers the 404 `not_found`
  of a path that is no route; its body was empty.
- `Registry::add_query` declares the query parameters of a plugin route; a route nothing is declared for takes
  none. A project plugin whose route reads a query declares it, or its requests answer 400.
- `POST /link`, `POST /raw`, `POST /sequences/compile` and `POST /sequences/check` answer 400 to a JSON body
  that is not an object or has a member the route does not read, and do nothing: `{"enabled": false,
  "enable": true}` switched the link. `groundkit_core::only_members` is the check, for a plugin route.
- `Storage::check`, optional: what `open` would be refused for, seen without opening or making a file.
  `fprime-gk check` calls it. `groundkit_core::check_new_file` answers it for one file.
- `POST /commands` answers 400 to a body with a member other than `name` and `args`, and sends nothing; the
  member was ignored, so `"dry_run": true` in the body sent the command (a dry run is `?dry_run=true`).
- A JSON `true` or `false` for an integer or float argument is refused (`POST /commands` 422, `seqgen`,
  `prm-write`), as `command-send` refuses the word; it was sent as 1 or 0.
- `POST /commands` answers 400 to a body with a member written twice, at any depth (`name`, `args`, an
  argument name, a member of a structure), and sends nothing; the last value was sent and the first dropped.
- `Dictionary::packet_sets` names the telemetry packet sets of the dictionary.
- `GET /api` lists the API versions served; `/version` has `revision`; `from` and `to` take ISO 8601.
- A plugin route prefix is one segment of `a-z`, `0-9`, `-` that is no core route; record kinds under `gds.`
  and `raw.` are the core's.
- `FramingLayer` is built by a `FramingFactory` (`Fn(&PluginConfig, &Dictionary) -> Result<Arc<dyn FramingLayer>>`);
  `deframer` takes the peer, `framer` and `trial_framer` take nothing. `Adapter::app_arguments` tells
  `--app` how a local flight application reaches the adapter. `StatusHandle::link` gives a `LinkState`.
- File uplink: the pause between two packets is 0.05 s as given (`--files-cooldown`), short of the queue of
  ten of `Ref`, and 60 s at most; an upload names its own with `cooldown` of `POST /files/uplink`, `--file-uplink-cooldown` of
  `fprime-gk file-uplink`, `cooldown=` of `Client.upload`, or `Seconds between packets` of the Uplink tab.
- Files: a downlink of F Prime file packets that lost a packet is `failed`, also when the checksum agrees (a
  packet of zeros), and its file is kept and listed as `<name>.incomplete`. One in progress when the GDS stops
  ends as `failed`.
- Files: a data packet or CFDP File Data PDU of no bytes changes neither the file nor its progress. One that
  came ahead of the data failed a downlink whose bytes all arrived.
- Files: a downlink is written under `.partial/` until it is finished and removed when it fails for another
  reason, is canceled or the GDS stops, so a finished file of any name is listed; an upload is written to disk as it arrives and answers
  429 `queue_full` beyond 100 files or 1 GiB waiting or arriving; without `--logs` and `--files-directory` transfers are refused.
- Data products: a downlink that is still being received (under `.partial/` of the watched directory) is not
  indexed. Half of a file was listed as an invalid product when its packets came further apart than
  `--data-products-settle-ms`, and `await_data_product` of the Python client returned it.
- Data products: a file named `*.fdp.<n>` is indexed too. A second product downlinked under a name already
  taken is saved as `<name>.fdp.1` and was not listed.
- Uplink with file packets: a file for a destination whose previous file the flight software has not answered
  for yet waits for that answer (2 s at most), so each of two uplinks to one destination gets its own outcome.
- Uplink with file packets: every file of the queue waits for the answer of the flight software about the one
  before. When the flight software sends no `FileReceived`, each file starts up to 2 s after the one before.
- Uplink with file packets: the `FileReceived` of a file that ended `sent` no longer confirms the next file
  sent to its destination: a late answer made that file `finished` when the flight software had refused it.
  The next `FileReceived` or refusal that names the destination of a `sent` file is taken as its late answer.
  A refusal that comes after the receipt of a file, until 2 s after its end packet or until the next file
  starts, makes it `failed`.
- `POST /files/uplink`: the rest of a refused body is read (up to 1 GiB) so that the client reads the refusal,
  a 413 for a file above `max-upload-bytes`, and not a closed connection. The copies of the uplinks that
  still wait when the GDS stops are removed, and an upload that ends after that answers 503 `stopped`.
- `POST /files/uplink` refuses with 422 `invalid` a `packets` list that names a packet beyond the end of
  the file, with the number and the count of data packets of the file: the upload was queued, sent the packets
  before that number and ended `sent` or `finished` with a part of the file.
- A stop of the GDS sends nothing of the files that wait in the uplink queue. Over CFDP it sent a Metadata
  PDU and a cancel for the first of them, and the flight software emptied their destinations.
- `POST /files/uplink/<id>/cancel` answers 409 `conflict` once the last packet of the uplink is sent (it
  answered 200 and did nothing): the uplink ends by the answer of the flight software.
- `POST /files/uplink` answers 422 when the name of the file holds a control character, whatever the
  destination (it was accepted with a destination of its own): the name is sent in the source path.
- A request with the header `x-groundkit-run` that names a run that is no longer the live one answers 409
  `run_changed`; a file route of a GDS that has no directory for files answers 507 `no_directory`.
- Page modules: a tab module exports `{ element, live? }`; `gds.records.follow` is the one way to read
  records (`gds.records.subscribe` and `gds.session` are gone).
- The packages of the stock plugins are named `groundkit-<name>`; every dependency is declared in
  `[workspace.dependencies]`. `groundkit_core::hex`, `unhex` and `seconds`; `groundkit-client` has `url_arg`,
  `Client::for_cli`, `block_on` and `Client::dictionary`.
- `fprime_groundkit` needs Python 3.12 or newer.
- `fprime_groundkit`: `Client.stream()` raises `StreamLost`, a `ConnectionError` with the `last_seq` to resume after,
  when its connection ends and `close()` was not called (the loop ended without a word).
- `THIRD_PARTY_RUST.txt` holds the licence texts of the crates compiled into the binaries.
- The server speaks HTTP/1.1 only. At most 128 record streams are open at once (503 `too_many_streams`);
  a request whose header or body stops arriving for 30 s is ended.
- `GET /status` has `started`, the time the live run started (`revision` 3 of `GET /version`). A page left
  open while a GDS without `--database` is restarted is loaded again on the new run, as with `--database`:
  it kept showing the run before.
- A request with the header `x-groundkit-started` that names another time than `started` of `GET /status`
  answers 409 `run_changed`, as one that names another run in `x-groundkit-run`, which is unchanged. The
  page sends both: a command pressed in a page left open while a GDS without `--database` is restarted is
  refused; it was sent until the page read the state of the new GDS. A request without the header is
  served as before.
- A record stream asked to start after a sequence number not yet given (`after_seq` kept from another
  database) starts at the last one given, which its `live` message carries; it sent nothing before.
- `fprime-gk` and `fprime_groundkit` name the API versions (`GET /api`) of a GDS that does not serve theirs.
- `fprime_groundkit`: an uplink without a destination raises `ValueError` before any request (the GDS answered 422).
- `fprime_groundkit`: a float argument that is not finite (`math.nan`, `math.inf`) is sent as `"NaN"`, `"Infinity"` or
  `"-Infinity"` (the request was not JSON and the GDS answered 400).
- `fprime_groundkit` follows no redirect: behind an address that answers 301, 302 or 303, `Client.upload` returned
  the list of the queue with nothing queued. A redirect is now an `ApiError` with the code `redirect` that names
  where it leads, for a GET and a stream too.
- `fprime_groundkit`: `TestApi.send_command` sends arguments given by name (a `dict`) by name; it sent the names
  of the parameters as the values. `uplink_file_and_await_completion` and `uplink_sequence_and_await_completion`
  wait for `RxFileTransferCompleted` when the GDS transfers files by CFDP (they raised `KeyError` for `FileReceived`).
  They follow their own uplink, and return `False` as soon as it ends without being `finished` (they returned
  `True` at the receipt of any file, and waited the whole time for one that had failed).
- `fprime_groundkit`, `TestApi`: `await_file_downlink` called again for a name waits for a second downlink and
  returns its content (it returned the first file at once). A subhistory filter that raises is written to the
  test log and the item still reaches the other histories. After `teardown()` a search raises `RuntimeError`
  (it returned `None` after its time) and `setup()` again reads records. The reader tries a GDS that does not
  answer for 30 s (`TestApi.RECONNECT_SECONDS`; it gave up after 2 s).
- `fprime_groundkit`, `Client`: a boolean argument read from an event is sent as the boolean (`TypeError`);
  an address that ends with `/api` is taken (`/api/api/v1` was asked); `upload` no longer names a wait for a
  file of the same name, which the GDS never asked for (`wait` is not read).
- `fprime_groundkit`: a failed `send_and_assert_command`, `assert_event_sequence` or `assert_telemetry_sequence`
  says, before the text of the predicate it said (`F(1), where F(x) evaluates x == 3`), the names searched in
  order, the ones found, and the first not found with its predicate. The test log has the same lines.
- A timeout or cooldown above 1e9 s is refused. A link address that is not of this machine is a warning of
  the status, for TCP and UDP.
- Page: `gds.api.post(path, body, query)` sends bytes as they are; `gds.records.follow` leaves out kinds
  that no plugin registers, so the shell works without the events or channels plugin. A page that shows a
  stored run stays on it, read only, when the GDS is restarted.
- `GET /data-products/<hash>` finds a product of any stored run, also before the live run indexed its file.
- The option checks `check_directory`, `check_address`, `seconds` and `exposure_warning` are no longer in
  the prelude. They are in `groundkit_core::options`, which is not part of the plugin interface.
- Releases: one wheel `fprime-groundkit` per platform (Linux x86_64 and aarch64, macOS arm64 and x86_64) with
  `fprime-gk`, the Python client and the pytest fixture, attached to a GitHub release with `SHA256SUMS`. It replaces
  the package of `python/`: `pip install ./python` is now `pip install .`, which builds `fprime-gk` too.
- A plugin subcommand named `help` or `skill` is refused when it is registered, naming the plugin: the names
  are the command line's own.
- Python client `fprime_groundkit`, with the integration-test API and the `fprime_test_api` fixture.
- `fprime_groundkit` next to `fprime-gds` in one environment: pytest starts (both declared `--dictionary`). The names
  both plugins know are those of `fprime-gds`; `-p no:fprime_test_api` gives them to `fprime_groundkit`.
  `groundkit_api` raises `TypeError` for an enumeration value of `fprime-gds`, also in a predicate (it never matched).
  A list or a dictionary that holds itself is compared as any other there.
- Plugins as Rust crates compiled into a project binary: adapters, framing layers, decoders, encoders,
  handlers, storages, routes, tabs, dashboard widgets, subcommands.
- `link` of `GET /status` has `last_received`: the time bytes were last read from the link in this run, `null`
  before the first. `GET /files/uplink` has it too and `fprime-gk files queue` prints it; `Status::received`,
  `Status::last_received` and `StatusHandle::last_received` for a plugin.
