# HTTP and WebSocket API, version 1

A running `fprime-gk` serves its API under `/api/v1`, on the address of `--bind` (default `127.0.0.1:5000`). The
page, the command-line tools and the Python client use nothing else. Bodies are JSON. There is no sign-in:
whoever reaches the address can read the data and send commands.

```
curl http://127.0.0.1:5000/api/v1/version
```

A request is served when its `Host` is `localhost`, a loopback address, the address of `--bind` (any address
when that is `0.0.0.0` or `::`) or a name given to `--allow-host`; any other answers 403, as does a request
whose `Origin` is not that host: a page of another site cannot read or command the GDS through the browser of
an operator. A program that is no browser sends no `Origin` and needs nothing.

`GET /api` (outside `/api/v1`) answers `{"versions": [1]}`: the API versions this server serves.

## Records

Everything the GDS receives, sends or reports is a record:

```json
{
  "seq": "2",
  "run": 1,
  "ground_time": "2026-12-19T00:23:17.281851Z",
  "kind": "fprime.event",
  "flight_time": {"base": 2, "context": 0, "seconds": 1797639796, "microseconds": 278203},
  "id": 83898374,
  "entity": null,
  "stored": true,
  "raw": "BQAwBgACAGslznQABD67AAAAAAAAAAAB",
  "meta": {"ccsds.apid": "2", "ccsds.scid": "68", "ccsds.seq_count": "0", "ccsds.vcid": "1"},
  "body": {
    "name": "FileHandling.prmDb.PrmFileReadError",
    "severity": "WARNING_HI",
    "args": {"stage": "OPEN", "record": 0, "error": 1},
    "display_text": "Parameter file read failed in stage OPEN with record 0 and error 1"
  }
}
```

| Field | Meaning |
|---|---|
| `seq` | Sequence number, given in order of acceptance and never reused, across runs of one database. A string: it is 64 bits |
| `run` | The run that recorded it |
| `ground_time` | When the GDS accepted it, UTC |
| `kind` | What it is; `GET /api/v1/kinds` lists the kinds with their description and their fields |
| `flight_time` | The time tag of the flight software, or `null`: `base`, `context`, `seconds` and `microseconds`, each an unsigned integer of at most 32 bits. A base or a context beyond 32 bits (`FwTimeBaseStoreType`, `FwTimeContextStoreType` wider than that) is an error: an event, a channel or a telemetry packet is not decoded, a data product is listed with `valid` false and the `error` that names the value |
| `id` | Identifier within the kind (event, channel, opcode), or `null` |
| `entity` | What several records of one kind are about (one command send, one file transfer), or `null` |
| `stored` | `false` on a record delivered before storage had answered for it: storage had failed, or its commit took more than 2 s. Such a record is in storage only if that commit ended well later; the `gk.storage_gap` record that follows names what is not |
| `raw` | The bytes it was decoded from, base64 |
| `meta` | What the framing layers reported about its packet |
| `body` | The content, defined by the kind |

In a body, an integer of 64 bits is a string, a float that is not finite is `"NaN"`, `"Infinity"` or
`"-Infinity"`, an enumeration is the name of its constant, an array is a list and a structure an object.

A record of a database whose stored `body` is not JSON is served with the body
`{"storage_error": "the stored body is not JSON"}`, and one whose stored `meta` is not a JSON object with the
meta `{"storage_error": "the stored meta is not a JSON object"}`: no GDS writes such a value, so the file was
changed by something else. The other fields of the record are as stored. The GDS counts these records in one
warning of its log when it opens the database (`--replay`, `--read-only`, `--database`).

The kinds of the stock binary: `fprime.event`, `fprime.channel`, `fprime.command`, `fprime.file.packet`,
`fprime.file.uplink`, `fprime.file.downlink`, `fprime.file.problem`, `fprime.data_product`, `raw.sent`,
`raw.discarded`, `gk.status`, `gk.decode_error`, `gk.unknown_packet`, `gk.plugin_fault`, `gk.storage_gap`,
`gk.storage_recovered`.

`fprime.file.packet` is a transient kind (`"transient": true` in `GET /kinds`): one record per packet of a file
transfer, sent to the streams and never stored. Its records take sequence numbers, so the stored history has
gaps where they were; they are in no page of `/records`, a stream does not send them again after a
reconnection, and their `stored` is `true` although they are not in storage. What a transfer became is in the
stored `fprime.file.uplink` and `fprime.file.downlink` records.

## Core routes

| Route | Answer |
|---|---|
| `GET /version` | Versions of the API (`api`, and `revision`, raised with each addition to this version), the GDS, the dictionary and each plugin |
| `GET /status` | Link (`state`: `connected`, `disconnected` or `disabled`; `peer`, `error`, `last_received`: the ground time, ISO 8601 UTC, at which bytes were last read from the link in this run, `null` before the first; kept when the link is lost), `application` (`null` when the GDS started none; else `state`, `running` or `ended`, and how an application that ended by itself did: `exit_code` or `signal`, the other `null`), storage (`state`, `gap`, `unstored`, `size_bytes`, `free_bytes`, `low_space`), `warnings`, `counters` (`log_lines_dropped`, with a warning, once lines of the log of the GDS could not be written or were not read; absent before), the state of each plugin, `run`, `started` (the `started` of that run in `GET /runs`: it tells a GDS started again without `--database`, whose run has the same number), `cursor` (the last sequence number broadcast, which may be before the `seq` of `GET /cursor`) |
| `GET /dictionary?run=` | The dictionary of the run, as the file given to `--dictionary` |
| `GET /runs` | The runs of the database: number, start, versions (`gk_version`, `dictionary_version`), plugins, first sequence number |
| `GET /kinds` | The record kinds: `id`, `description`, `schema`, `transient` (sent to the streams, never stored), `has_entities`, `fields` (what `filter` accepts), `text_fields` (what `text` searches) |
| `GET /records` | A page of records in sequence order: `{"records": [...], "next": "<seq>"}`; `"next": null` on the last page |
| `GET /records/latest` | The newest record of each `id` of the kinds asked for (the current value of every channel) |
| `GET /cursor` | The last sequence number given, and the run. Of a GDS that only serves a database (`--replay`, `--read-only`): the last one stored of that run |
| `GET /stream` | WebSocket: stored records, then live ones |
| `POST /raw` | Body `{"data": "<base64>"}`: send the bytes as one packet. Answers `{"sent": <bytes>, "seq": "<seq>"}`. The framing layers must accept the packet: with CCSDS framing it starts with a packet type of the dictionary, or the answer is 422 `invalid`, `Value <n> out of range!` |
| `POST /link` | Body `{"enabled": false}` closes the link and keeps it closed; `true` opens it again: the state is `disconnected` at once, `connected` when the flight software connects. The state it already has changes nothing. A GDS that serves a stored run (`--replay`, `--read-only`) has no link and answers 503 `read_only` |

A route takes the query parameters this document names for it, and no other: a request with another one is
answered 400 `bad_request`, with the parameters the route takes, before anything is done (`POST
/link?enabled=false` does not switch the link). The same holds for a JSON body: one that is not an object, or
has a member the route does not have, is answered 400 and nothing is done, on `POST /raw`, `POST /link`,
`POST /commands`, `POST /sequences/check` and `POST /sequences/compile`. A request to a path that is no route,
`/api/v1/` included, answers 404 `not_found` whatever its query.

### Query parameters of `/records` and `/records/latest`

| Parameter | Meaning |
|---|---|
| `kind` | One or several kinds, repeated or separated by commas |
| `id` | One or several identifiers, repeated or separated by commas |
| `run` | A run number, or `all`; the live run by default. A run that is not in the database is an empty page, not an error |
| `after_seq`, `before_seq` | Records after, or before, this sequence number |
| `from`, `to` | Ground time: the `ground_time` of a record (ISO 8601) or microseconds since 1970; `from` inclusive, `to` exclusive |
| `text` | Records whose text fields contain this |
| `filter` | `<field>:<op>:<value>` on a field the kind declares; `op` is `eq`, `ne`, `lt`, `le`, `gt`, `ge`, `contains`, `in` (one of a comma-separated list) or `prefix` (text that starts with the value). A field of type `text` (`GET /kinds`) is compared as text (`007` is not `7`); any other as numbers when the field and the value are both numbers, else as text. Repeatable |
| `limit` | Records in the page: 1 or more, 1,000 by default; above 10,000 gives 10,000 |

```
curl "http://127.0.0.1:5000/api/v1/records?kind=fprime.event&filter=severity:eq:WARNING_HI&limit=1"
```

`next` is the cursor of the following page: pass it as `after_seq`. A filter that matches few records reads a
bounded number of rows a page, so a page can be short, or empty, and still have a `next`; the history ends
when `next` is `null`. `/records/latest` answers the same object, in pages too. A value that does not parse, or a `kind` no plugin registered, is a 400.

### The stream

`GET /api/v1/stream?kind=&after_seq=` is upgraded to a WebSocket. The server sends text messages and reads
none: a text or binary message of the client closes the stream with close code 1003. One of more than 125
bytes is not read: the connection ends without a close frame. A ping is answered. The server sends a ping
every 30 s, which a WebSocket client answers by itself while it reads; a client from which nothing came
between two pings is taken for gone and its stream is dropped, so that it does not count among the open
streams for ever. The messages:

| Message | When |
|---|---|
| `{"type": "record", "record": {...}}` | Each record of the kinds asked for (all kinds without `kind`) |
| `{"type": "live", "seq": "<seq>"}` | Once, when the stored records after `after_seq` have all been sent; every later record is new. `seq` is the last one sent; when none was sent, `after_seq`, and `"0"` without `after_seq` |
| `{"type": "lagged", "last_seq": "<seq>"}` | The client read too slowly; the connection is then closed |

A stream with `kind` is also sent each `gk.storage_gap` that names records after its `after_seq`, or
after the moment it was opened without `after_seq`. A stream opened with `after_seq` while a commit is slower
than 2 s is sent the records of that commit before `live`, with `stored: false`, as a stream already open was.
Without `after_seq` only new records are sent. After `lagged`, or any cut, connect again with
`after_seq=<the last seq received>`: nothing is lost and nothing comes twice, except the records of a
transient kind sent meanwhile. The stored records are those of every run of the database, where `/records`
reads the live run by default; the stream takes no `run`. An `after_seq` beyond the last sequence number
given (one kept from another database) is taken as that number, which `live` then carries. A request from a browser must
come from the page of the same server. At most 128 streams are open at once: one more answers 503
`too_many_streams`, so that streams never take the connections of the other requests. Each refusal is counted
(`streams_refused`) and is a warning of the status; a page whose stream is refused says so. The 128 are not
128 clients: a page holds up to 9 streams ([known-limitations.md](known-limitations.md)).

A request of which a further part of the body takes more than 30 s to arrive is ended with 400 `bad_request`;
a header that does not arrive in that time closes the connection. So is a request whose body, as a whole,
arrives slower than 8 KiB a second after its first 30 s, however regularly its parts come (`the body of the
request arrives too slowly`): the largest upload accepted by default, 64 MiB, has 2 h 17 min. A client that
takes nothing of its answer for 30 s is closed too.

## Routes of the stock plugins

| Route | Does |
|---|---|
| `POST /commands` | Body `{"name": "<component>.<command>", "args": [...]}`; `args` may be an object by argument name. `args` left out, `null`, `[]` or `{}` are the same, no argument: a command that has none is sent, one that has any is refused with 422. Any other member of the body is refused with 400 and nothing is sent. An argument is the JSON value of its type or its text (`5`, `"5"`, `"0x5"`, `"NaN"`); an array or a structure is a list or an object, or the JSON text of one. A member is taken in the forms of a value given alone, at any depth, so the `args` of a command record can be sent as they are. A number argument takes a JSON number or its text, not `true` or `false`: that is refused with 422, as any value the type does not have. Answers `{"seq", "entity"}` of the `fprime.command` record. With `?dry_run=true` nothing is sent and the answer is `{"dry_run": true, "packet": "<base64>", "command": {...}}`. With `?deadline=<seconds>` (above 0, at most 10, the default) a command the GDS could not write to the link within that long of receiving the request is dropped: 504 `not_sent_in_time`, the record has `outcome: "rejected"` with the reason, and nothing is sent later |
| `GET /commands/definitions`, `/events/definitions`, `/channels/definitions` | Name, identifier and argument names of each definition. The types are in `GET /dictionary` |
| `GET /files/uplink` | The uplink queue: `paused`, `link`, `last_received` (as `link.last_received` of `GET /status`), `directory`, `cooldown` (the seconds between two packets of an upload that names none), `max_cooldown` (the most an upload may name: 60), `protocol` (`fprime` or `cfdp`), `files` |
| `POST /files/uplink?name=&destination=` | Queue a file; the body is its content. Also `directory`, `store` (the directory the start packet names as the source: `<store>/fprime-uplink/<name>`; nothing is written there), `packets` (the numbers of the data packets to send, separated by commas, from 1: packet `n` carries the bytes from `(n - 1)` times `chunk`; every packet when absent; a number beyond the last data packet of the file is refused with 422 `invalid`, which names the number and how many data packets the file has, and nothing is queued), `chunk`, and `cooldown`: the seconds between two packets of this file, from 0 to 60, `--files-cooldown` of the GDS when absent. The answer is the transfer, with its `state` ([user-guide.md](user-guide.md#states)) and the `protocol` (`fprime` or `cfdp`) that carries it. 429 `queue_full` when 100 files or 1 GiB wait to be sent or are arriving, checked before the body is read (against its `Content-Length`) and while it arrives; the body is written to disk as it arrives. A refusal is answered at once; what the client still sends of the body is read and dropped, up to 1 GiB, so that a client that sends the whole body first reads the refusal. 422 when the destination or the source path of the start packet (the name in the uplink directory, or under `store`) is longer than 255 bytes or holds a control character |
| `POST /files/uplink/pause`, `/resume`, `/cancel-packet`, `/<id>/cancel` | Act on the queue. `pause` also cancels the file being sent (`canceled`; `resume` does not send it again). `/<id>/cancel` removes a file that waits and cancels the one being sent; once its last packet is sent it answers 409 `conflict`: the uplink ends by the answer of the flight software. A link that is not connected pauses the queue and fails the file being sent; the queue stays paused after the link is back, until `resume` |
| `GET /files/downlink` | The downlinks of the run and the files received whole, whatever their name, with those that lost packets, as `<name>.incomplete`: their transfer is `failed` and its `reason` names the file. A file that is being received is not among them, and any other that failed or was canceled is removed ([user-guide.md](user-guide.md#logs-and-files-of-a-run)) |
| `GET /files/downlink/<name>` | A downlinked file |
| `POST /sequences/check`, `/sequences/compile` | The errors of a sequence text; its binary. The body is `{"text": "<the sequence>"}`; `compile` also takes `name`, the path its messages name (`sequence.seq` when absent). `check` answers `{"diagnostics": [{"line", "column", "message"}]}`, lines and columns from 1, empty for a sequence that builds. `compile` answers `{"hex", "size", "output"}`: the bytes of the file `fprime-gk seqgen` writes as hexadecimal, their number, and what the tool prints; a sequence with an error is a 422 `invalid` with the message of the tool. Arrays and objects nest to 128 levels; deeper is a syntax error |
| `GET /logs` | The text logs there are: `[{"name", "description", "kinds"}]`. `gk` is what the GDS reports about itself (the kinds that start with `gk.` or `raw.`); every other record kind is a log of its own name, such as `fprime.event` |
| `GET /logs/<name>?after_seq=&limit=&format=` | Lines of one log, oldest first: `{"lines": [{"seq", "text"}], "next"}`. `format` is `json` (the default) or `text`, which answers the lines alone as `text/plain`; another value is a 400, a name that `GET /logs` does not list a 404. `limit` is 1,000 by default, from 1 to 10,000; `0` gives 1 line. `format=text` without `limit` is the whole log up to the request (after `after_seq` when given), sent as it is read; an answer broken off before its end is a log that could not be read further |
| `GET /data-products` | The data products indexed in this run |
| `GET /data-products/<hash>`, `/<hash>/export`, `/<hash>/raw` | One product: decoded, as the JSON of `fprime-gk dp decode`, as its file |

The `fprime.command` record has `name`, `opcode`, `args` and `outcome` (`sent`, `rejected` or `failed`): what
the GDS did. The answer of the flight software is not in the answer to `POST /commands`, and no record has it with the `entity` of
the send: the flight software reports it in the events `OpCodeCompleted` and `OpCodeError`, whose `entity` is
`null` and which name the opcode only (`body.args.opcode`, the `id` of the command record). Sends of one
opcode are answered in order; `fprime-gk command-send --wait` counts them ([user-guide.md](user-guide.md#on-a-running-gds)). A project binary adds its own routes under `/api/v1/<prefix>` ([plugins.md](plugins.md#a-route)).

## Errors

A request that fails answers with its HTTP status and

```json
{"error": {"code": "invalid", "message": "unknown command Nope"}}
```

| Status | `code` | When |
|---|---|---|
| 400 | `bad_request` | A parameter or a body that cannot be read; a query parameter the route does not take; a member the JSON body of the route does not have |
| 403 | `forbidden` | A `Host` that is not this server, or a request sent by a page of another site |
| 429 | `queue_full` | An upload while 100 files or 1 GiB wait to be sent |
| 507 | `no_directory` | A file route on a GDS without `--logs` and `--files-directory` |
| 404 | `not_found`, `unknown_kind`, `unknown_product`, `missing` | No such run, log, file, product, or request kind |
| 405 | `method_not_allowed` | A route that exists, asked with a method it does not have |
| 409 | `conflict` | An uplink that cannot be canceled or resumed in its state |
| 409 | `run_changed` | The request names, in the header `x-groundkit-run`, a run that is not the live one, or, in the header `x-groundkit-started`, a time that is not `started` of `GET /status`: the GDS was restarted since the client read it. Both headers are optional; a GDS without `--database` writes run 1 at every start, which only the second tells apart |
| 413 | `too_large`, `payload_too_large` | An upload or a body beyond the limit |
| 415 | `unsupported_media_type` | A body that is not `application/json` where JSON is expected |
| 422 | `invalid`, `decode_failed` | A request the dictionary refuses (unknown command, wrong argument); a data product that cannot be decoded |
| 502 | `send_failed` | The link refused the bytes |
| 503 | `link_down` | Nothing is connected |
| 503 | `read_only` | A send, a file transfer or a switch of the link asked of a GDS that serves a stored run (`--replay`, `--read-only`): it has no link |
| 503 | `stopped` | An upload that ends once the uplink queue has stopped: the file is not queued. One that ends after the stop signal and before that is answered `queued`, and is not sent |
| 503 | `stopping` | A send asked while the GDS stops and takes no more records: nothing is written to the link |
| 504 | `not_sent_in_time` | The command could not be written to the link within its deadline: it is dropped, not sent later |
| 503 | `storage_failed` | Storage refused the read (a damaged database, a disk error) or did not answer it in 10 s (a file system that takes no write): `message` is what it said. `GET /stream` without `after_seq` reads nothing stored and is not refused |
| 503 | `too_many_streams` | `GET /stream` while 128 streams are open |
| 500 | `internal` | A fault of the GDS; the handler that failed is reported as a problem |

`message` is a sentence for a person. Programs read `code`.

## Compatibility

Routes, parameters and fields are added, not changed or removed, within version 1. A client ignores the
fields and the message types it does not know.

## Python client

[`python/fprime_groundkit`](../python/fprime_groundkit) wraps this API with the standard library alone: `Client` has a
method for the routes a script uses most and `get`, `post` and `get_bytes` for the others, `TestApi` is the integration-test API built on it. See [python-client.md](python-client.md).
