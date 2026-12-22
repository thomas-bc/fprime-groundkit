"""A stand-in for `fprime-gk`: the routes and the record stream `fprime_groundkit` uses, filled by the test."""
import base64
import hashlib
import json
import socket
import struct
import threading
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

DEFINITIONS = {
    "commands": [{"name": "a.cmdDisp.CMD_NO_OP", "opcode": 0x10}, {"name": "a.b.RUN", "opcode": 0x11},
                 {"name": "a.b.STORE", "opcode": 0x12}],
    "events": [
        {"name": "a.cmdDisp.OpCodeDispatched", "id": 0x20},
        {"name": "a.cmdDisp.OpCodeCompleted", "id": 0x21},
        {"name": "a.cmdDisp.OpCodeError", "id": 0x22},
        {"name": "a.b.Done", "id": 0x101},
        {"name": "a.fileUplink.FileReceived", "id": 0x102},
        {"name": "a.b.Stored", "id": 0x103},
        {"name": "a.b.Ratios", "id": 0x104},
        {"name": "a.cfdpManager.RxFileTransferCompleted", "id": 0x105},
    ],
    "channels": [{"name": "a.b.Count", "id": 7}, {"name": "a.b.Mode", "id": 8}, {"name": "a.b.Usage", "id": 9},
                 {"name": "a.b.Ratio", "id": 10}],
}
U64 = {"name": "U64", "kind": "integer", "size": 64, "signed": False}
F32 = {"name": "F32", "kind": "float", "size": 32}
# The part of the dictionary the client reads: the types of the values the API writes as text.
DICTIONARY = {
    "metadata": {"deploymentName": "Fake"},
    "typeDefinitions": [
        {"kind": "alias", "qualifiedName": "a.Size", "type": U64},
        {"kind": "array", "qualifiedName": "a.Sizes", "elementType": {"name": "a.Size", "kind": "qualifiedIdentifier"}},
        {"kind": "struct", "qualifiedName": "a.Usage", "members": {
            "name": {"type": {"name": "string", "kind": "string"}},
            "sizes": {"type": {"name": "a.Sizes", "kind": "qualifiedIdentifier"}},
            "pair": {"type": U64, "size": 2}}},
        {"kind": "array", "qualifiedName": "a.Floats", "elementType": F32},
    ],
    "commands": [{"name": "a.b.STORE", "opcode": 0x12, "formalParams": [{"name": "usage", "type": {"name": "a.Usage", "kind": "qualifiedIdentifier"}}, {"name": "ratio", "type": F32}]}],
    "telemetryChannels": [{"name": "a.b.Usage", "id": 9, "type": {"name": "a.Usage", "kind": "qualifiedIdentifier"}},
                          {"name": "a.b.Ratio", "id": 10, "type": F32}],
    "events": [{"name": "a.b.Stored", "id": 0x103, "formalParams": [{"name": "size", "type": U64}, {"name": "name", "type": {"name": "string", "kind": "string"}}]},
               {"name": "a.b.Ratios", "id": 0x104, "formalParams": [{"name": "ratios", "type": {"name": "a.Floats", "kind": "qualifiedIdentifier"}}, {"name": "name", "type": {"name": "string", "kind": "string"}}]}],
    "records": [{"name": "a.b.SizeRecord", "id": 5, "type": U64, "array": False}, {"name": "a.b.RatioRecord", "id": 6, "type": F32, "array": True}],
}
IDS = {d["name"]: d.get("id", d.get("opcode")) for group in DEFINITIONS.values() for d in group}


class FakeGds:
    """Records are published by the test, by `on_command(name, args)` when a command arrives, or by
    `after_records()` once the next `GET /records` is answered: while the client waits for more.
    `before_command(name, args)` publishes before the send is numbered, as a flight side that answers at once
    has its answer numbered. While `held` is a list, records are stored and not streamed until `release()`."""

    def __init__(self):
        self.records, self.sockets, self.lock = [], [], threading.Lock()
        self.uploads, self.downlinked, self.products, self.cooldowns = {}, {}, {}, []
        self.on_command = self.before_command = lambda name, args: None
        self.held = None
        self.protocol = "fprime"  # of the files plugin: "cfdp" when CfdpManager receives the files
        self.on_uplink = self.receive
        self.uplinks = 0
        self.after_records = None
        self.clock = 100
        fake = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                fake.route(self, None)

            def do_POST(self):
                fake.route(self, self.rfile.read(int(self.headers.get("content-length", 0))))

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()

    def restart(self):
        """Forget the records and cut the streams, as a GDS started again does."""
        with self.lock:
            self.records.clear()
        self.cut()

    def cut(self, last=b""):
        """End every stream, after the bytes `last`."""
        with self.lock:
            sockets, self.sockets = self.sockets, []
        for _, connection in sockets:
            connection.sendall(last)
            connection.shutdown(socket.SHUT_RDWR)

    # What the test publishes.

    def receive(self, entry):
        """The flight software confirms the file, then the GDS ends its uplink."""
        received = "a.cfdpManager.RxFileTransferCompleted" if self.protocol == "cfdp" else "a.fileUplink.FileReceived"
        self.event(received, {"file": entry["name"]})
        self.uplink(entry, "finished")

    def uplink(self, entry, state, reason=None):
        """The record of the uplink `entry` in this state."""
        self.publish("fprime.file.uplink", entry["name"], {**entry, "state": state, "reason": reason}, entity=entry["id"])

    def publish(self, kind, name, body, seconds=None, entity=None):
        """Store a record and send it to every stream; flight time advances by one second each."""
        with self.lock:
            self.clock += 1
            time = {"base": 2, "context": 0, "seconds": self.clock if seconds is None else seconds, "microseconds": 0}
            record = {"seq": str(len(self.records) + 1), "kind": kind, "id": IDS.get(name), "entity": entity,
                      "flight_time": time, "body": {"name": name, **body}}
            self.records.append(record)
            frame = json.dumps({"type": "record", "record": record}).encode()
            if self.held is not None:
                self.held.append((kind, frame))
            else:
                self._stream(kind, frame)
        return record

    def _stream(self, kind, frame):
        for kinds, connection in list(self.sockets):
            if kind in kinds:
                try:
                    connection.sendall(text_frame(frame))
                except OSError:
                    self.sockets.remove((kinds, connection))

    def release(self):
        """Stream what was held, and hold no more."""
        with self.lock:
            held, self.held = self.held or [], None
            for kind, frame in held:
                self._stream(kind, frame)

    def event(self, name, args=None, severity="ACTIVITY_HI", seconds=None):
        text = f"{name.rsplit('.', 1)[-1]} {' '.join(str(v) for v in (args or {}).values())}".strip()
        return self.publish("fprime.event", name, {"severity": severity, "args": args or {}, "display_text": text}, seconds)

    def channel(self, name, value, seconds=None):
        return self.publish("fprime.channel", name, {"value": value, "display_text": str(value)}, seconds)

    # The routes.

    def route(self, request, body):
        url = urllib.parse.urlsplit(request.path)
        path, query = url.path.removeprefix("/api/v1/"), dict(urllib.parse.parse_qsl(url.query))
        if path == "stream":
            return self.stream(request, query)
        status, answer = 200, None
        if path == "version":
            answer = {"api": 1}
        elif path == "cursor":
            answer = {"seq": str(len(self.records))}
        elif path == "dictionary":
            answer = DICTIONARY
        elif path.endswith("/definitions"):
            answer = DEFINITIONS[path.split("/")[0]]
        elif path == "records":
            kinds, after = query["kind"].split(","), int(query.get("after_seq", 0))
            before, only = int(query.get("before_seq", len(self.records) + 1)), query.get("id")
            answer = {"records": [r for r in self.records if r["kind"] in kinds and after < int(r["seq"]) < before
                                  and only in (None, str(r["id"]))], "next": None}
        elif path == "commands":
            try:
                command = json.loads(body, parse_constant=refuse_constant)
            except ValueError as error:
                command = {"name": None, "error": str(error)}
            if "error" in command:
                status, answer = 400, {"error": {"code": "bad_request", "message": command["error"]}}
            elif command["name"] not in IDS:
                status, answer = 400, {"error": {"code": "unknown_command", "message": command["name"]}}
            else:
                self.before_command(command["name"], command["args"])
                sent = self.publish("fprime.command", command["name"], {"args": named(command["args"]), "client": request.headers["x-groundkit-client"]})
                answer = {"seq": sent["seq"]}
                self.on_command(command["name"], command["args"])
        elif path == "files/uplink":
            self.uploads[query.get("destination", query["name"])] = body
            self.cooldowns.append(query.get("cooldown"))
            self.uplinks += 1
            answer = {"id": f"up-{self.uplinks}", "name": query["name"], "state": "queued", "protocol": self.protocol}
            self.uplink(answer, "queued")
            self.on_uplink(answer)
        elif path == "files/downlink":
            answer = {"directory": "/fake/downlink", "transfers": [], "files": [{"name": n, "size": len(c)} for n, c in self.downlinked.items()]}
        elif path.startswith("files/downlink/") and urllib.parse.unquote(path.split("/", 2)[2]) in self.downlinked:
            answer = self.downlinked[urllib.parse.unquote(path.split("/", 2)[2])]
        elif path.startswith("data-products/") and path.split("/")[1] in self.products:
            answer = self.products[path.split("/")[1]]
        elif path == "data-products":
            answer = {"directory": "/fake/dp", "products": [p["product"] for p in self.products.values()]}
        else:
            status, answer = 404, {"error": {"code": "not_found", "message": path}}
        content = answer if isinstance(answer, bytes) else json.dumps(answer).encode()
        request.send_response(status)
        request.send_header("content-length", str(len(content)))
        request.end_headers()
        request.wfile.write(content)
        if path == "records" and self.after_records:
            publish, self.after_records = self.after_records, None
            publish()

    def stream(self, request, query):
        accept = hashlib.sha1((request.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
        request.wfile.write(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                            b"Sec-WebSocket-Accept: " + base64.b64encode(accept) + b"\r\n\r\n")
        request.wfile.flush()
        kinds, after = query["kind"].split(","), int(query.get("after_seq", 0))
        with self.lock:
            for record in self.records:
                if record["kind"] in kinds and int(record["seq"]) > after:
                    request.connection.sendall(text_frame(json.dumps({"type": "record", "record": record}).encode()))
            self.sockets.append((kinds, request.connection))
        while request.connection.recv(4096):  # until the client closes
            pass


def refuse_constant(name):
    """`NaN`, `Infinity` and `-Infinity` are not JSON: `fprime-gk` refuses a body that holds one."""
    raise ValueError(f"Failed to parse the request body as JSON: {name} is not a JSON value")


def named(args):
    """The arguments of a command as its record holds them: by name."""
    return args if isinstance(args, dict) else {f"arg{at}": value for at, value in enumerate(args, 1)}


def text_frame(payload):
    if len(payload) < 126:
        return bytes([0x81, len(payload)]) + payload
    return bytes([0x81, 126]) + struct.pack(">H", len(payload)) + payload
