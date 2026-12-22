"""HTTP and WebSocket access to the `fprime-gk` API, standard library only."""

import base64
import http.client
import json
import math
import os
import socket
import struct
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Dict, Iterator, List, Optional, Sequence, Tuple, Union

from .data import _Bool

Json = Dict[str, Any]
Kinds = Union[str, Sequence[str], None]

API_VERSION = 1
DEFAULT_URL = "http://127.0.0.1:5000"


def _wire(value: Any) -> Any:
    """A request body as the API reads it: a float that is not finite is `"NaN"`, `"Infinity"` or `"-Infinity"`,
    a boolean argument read from an event is the boolean.

    JSON has no such number, and the server refuses the `NaN` and `Infinity` that `json.dumps` writes for them.
    """
    if isinstance(value, float) and not math.isfinite(value):
        return "NaN" if math.isnan(value) else "Infinity" if value > 0 else "-Infinity"
    if isinstance(value, _Bool):  # a boolean argument of an event, sent back
        return value.val
    if isinstance(value, dict):
        return {key: _wire(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [_wire(item) for item in value]
    return value


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """No redirect is followed: urllib sends a redirected POST again as a GET, whose answer is not that of the POST."""

    def redirect_request(self, *_: Any) -> None:
        return None


_OPENER = urllib.request.build_opener(_NoRedirect)


def _redirect(status: int, to: Optional[str]) -> "ApiError":
    """The error of an address that redirects, worded as `fprime-gk` words it."""
    to = to or "an address it does not name"
    return ApiError(status, "redirect", f"the address redirects to {to}: no redirect is followed, give the address of the GDS")


class ApiError(Exception):
    """An error answer of the API: HTTP status, error code and message."""

    def __init__(self, status: int, code: str, message: str) -> None:
        super().__init__(f"{status} {code}: {message}")
        self.status, self.code, self.message = status, code, message


class VersionMismatch(Exception):
    """The server speaks another API version than this client (SCR-2)."""


class Lagged(Exception):
    """The server closed the stream because this client fell behind; resume after `last_seq`."""

    def __init__(self, last_seq: int) -> None:
        super().__init__(f"stream lagged after record {last_seq}")
        self.last_seq = last_seq


class StreamLost(ConnectionError):
    """A stream ended and `close()` was not called; resume after `last_seq` (`None`: no record came, and no start was given)."""

    def __init__(self, reason: str, last_seq: Optional[int]) -> None:
        super().__init__(f"stream lost: {reason}; " + ("no record came" if last_seq is None else f"resume after record {last_seq}"))
        self.last_seq = last_seq


class OutcomeUnknown(OSError):
    """A request that acts was written and no whole answer came: the GDS may have acted on it, or may still do so.

    Do not send it again before the records show whether it was done. It is also the exception of what went wrong:
    a `TimeoutError` when no answer came in time, a `ConnectionResetError` (a `ConnectionError`) when the
    connection was lost.
    """


class OutcomeUnknownTimeout(OutcomeUnknown, TimeoutError):
    pass


class OutcomeUnknownLost(OutcomeUnknown, ConnectionResetError):
    pass


# The POST routes that only compute an answer. A route that is not known here, as one of a plugin, is taken to act.
_COMPUTES = ("sequences/check", "sequences/compile")


def _action(method: str, path: str, params: Dict[str, Any]) -> Optional[str]:
    """What the GDS does on this request, as `OutcomeUnknown` names it; `None` when it only answers."""
    path = path.strip("/")
    if method == "GET" or path in _COMPUTES:
        return None
    if path == "commands":
        return None if str(params.get("dry_run")).lower() == "true" else "the command was sent"
    if path == "files/uplink":
        return "the file was queued for uplink"
    return f"{method} {path} was carried out"


class Client:
    """One `fprime-gk` server. `url` is its address, with or without the `/api/v1` suffix."""

    def __init__(self, url: str = DEFAULT_URL, name: str = "python", timeout: float = 10.0, check_version: bool = True) -> None:
        url = (url.rstrip("/") + "/").split("/api/")[0].rstrip("/") + f"/api/v{API_VERSION}"
        self.api, self.name, self.timeout = url, name, timeout
        if check_version:
            self.check_version()

    # Generic routes (SCR-1).

    def get(self, path: str, **params: Any) -> Any:
        return self._call("GET", path, params, None)

    def post(self, path: str, body: Any = None, **params: Any) -> Any:
        return self._call("POST", path, params, {} if body is None else body)

    def get_bytes(self, path: str, **params: Any) -> bytes:
        """The answer of a route that is not JSON (a downlinked file), as bytes."""
        return self._call("GET", path, params, None, decode=False)

    def _call(self, method: str, path: str, params: Dict[str, Any], body: Any, decode: bool = True) -> Any:
        url = self.api + "/" + path.lstrip("/")
        pairs = []
        for key, value in params.items():
            if value is None:
                continue
            for one in value if isinstance(value, (list, tuple)) else [value]:
                pairs.append((key, "true" if one is True else "false" if one is False else str(one)))
        if pairs:
            url += "?" + urllib.parse.urlencode(pairs)
        data = None if body is None else body if isinstance(body, bytes) else json.dumps(_wire(body), allow_nan=False).encode()
        headers = {"content-type": "application/octet-stream" if isinstance(body, bytes) else "application/json",
                   "x-groundkit-client": self.name}
        request = urllib.request.Request(url, data=data, method=method, headers=headers)
        try:
            status, headers, text = self._exchange(request)
        except (urllib.error.URLError, http.client.InvalidURL):
            raise  # the request was not written whole: the GDS does not act on it
        except (OSError, http.client.HTTPException) as error:
            action = _action(method, path, params)
            if action is None:
                raise
            unknown, check = f"whether {action} is not known: ", "; check the records before sending again"
            if isinstance(error, TimeoutError):
                raise OutcomeUnknownTimeout(f"{unknown}the GDS did not answer within {self.timeout:g}s{check}") from error
            raise OutcomeUnknownLost(f"{unknown}the connection was lost before the answer of the GDS ({error}){check}") from error
        if 300 <= status < 400:
            raise _redirect(status, headers.get("location"))
        if status >= 400:
            try:
                detail = json.loads(text)["error"]
                code, message = detail["code"], detail["message"]
            except (ValueError, KeyError, TypeError):
                code, message = "http", text.decode(errors="replace")
            raise ApiError(status, code, message)
        if not decode:
            return text
        return json.loads(text) if text else None

    def _exchange(self, request: urllib.request.Request) -> Tuple[int, Any, bytes]:
        """The status, headers and body of the answer. A failure before the request is written whole is a `URLError`;
        a later one is raised as it is."""
        try:
            answer = _OPENER.open(request, timeout=self.timeout)
        except urllib.error.HTTPError as error:
            answer = error
        with answer:
            return answer.status, answer.headers, answer.read()

    def upload(self, path: Union[str, "os.PathLike[str]"], destination: Optional[str] = None, wait: Optional[float] = None,
               cooldown: Optional[float] = None) -> Json:
        """Queue a file for uplink (files plugin); the queue entry is returned.

        The start packet carries the name of the file in the uplink directory of the GDS as its source
        path, as with the Python GDS; the directory of `path` is not sent. A file of the same
        name still in the queue is not waited for: the GDS queues this one behind it. `wait` is not read.
        Without a destination nothing is sent and `ValueError` is raised, as `fprime-gk file-uplink` refuses it.
        `OutcomeUnknown` is raised when the file was sent to the GDS and no answer came: it may be in the queue.
        `cooldown` is the seconds between two packets of this file, at most 60; the one of the GDS when None.
        """
        path = str(path)
        name = os.path.basename(path)
        if not destination:
            raise ValueError(f"no destination on the spacecraft is given for {name}")
        query = {"name": name, "destination": str(destination)}
        if cooldown is not None:
            query["cooldown"] = repr(float(cooldown))
        with open(path, "rb") as file:
            content = file.read()
        return self._call("POST", "files/uplink", query, content)

    def downlinks(self) -> List[Json]:
        """File downlinks of this run (files plugin), oldest first: `name`, `state`, `size`, `reason`, ..."""
        return self.get("files/downlink")["transfers"]

    def download(self, name: str) -> bytes:
        """Content of a downlinked file, by its name in the downlink directory of the GDS."""
        return self.get_bytes("files/downlink/" + urllib.parse.quote(name, safe=""))

    def data_products(self) -> List[Json]:
        """Data products the GDS indexed in its watched directory (data-products plugin)."""
        return self.get("data-products")["products"]

    def data_product(self, product_hash: str, decompress: bool = True) -> Json:
        """Index entry of one product with its decoded header and records.

        Returns `{"product", "decoded", "error"}`; `decoded` is `None` and `error` says
        why when the file does not decode.
        """
        return self.get(f"data-products/{product_hash}", decompress=None if decompress else False)

    def version(self) -> Json:
        return self.get("version")

    def check_version(self) -> None:
        """Refuse a server of another API version, naming both versions (SCR-2).

        A server without `/api/v1` says which versions it serves at `/api`.
        """
        try:
            server = self.version().get("api")
        except ApiError as error:
            if error.status != 404:
                raise
            try:
                with _OPENER.open(self.api.rsplit("/", 1)[0], timeout=self.timeout) as answer:
                    server = json.loads(answer.read())["versions"]
            except (OSError, ValueError, KeyError, TypeError):
                server = "unknown"
        if server != API_VERSION:
            raise VersionMismatch(
                f"fprime_groundkit speaks API version {API_VERSION}, the server at {self.api} speaks version {server}"
            )

    def status(self) -> Json:
        return self.get("status")

    def dictionary(self) -> Json:
        return self.get("dictionary")

    def cursor(self) -> int:
        """Sequence number of the newest record: reading after it is "from now" (SCR-4)."""
        return int(self.get("cursor")["seq"])

    # Records of any kind (SCR-1).

    def records(self, kind: Kinds = None, after_seq: Optional[int] = None, filters: Sequence[str] = (), **query: Any) -> Iterator[Json]:
        """Yield the stored records matching the query, oldest first, across pages.

        `kind` is one record kind or a list; `filters` are `field:op:value` strings;
        other keywords (`id`, `run`, `before_seq`, `from`, `to`, `text`, `limit`) are
        passed as given. With `limit`, at most one page of that size is returned.
        """
        kinds = ",".join(kind) if isinstance(kind, (list, tuple)) else kind
        while True:
            page = self.get("records", kind=kinds, after_seq=after_seq, filter=list(filters), **query)
            yield from page["records"]
            after_seq = page.get("next")
            if after_seq is None or "limit" in query:
                return

    def latest(self, kind: Kinds = None, filters: Sequence[str] = (), **query: Any) -> List[Json]:
        """Current state: the latest matching record per identifier."""
        kinds = ",".join(kind) if isinstance(kind, (list, tuple)) else kind
        return self.get("records/latest", kind=kinds, filter=list(filters), **query)["records"]

    def stream(self, kind: Kinds = None, after_seq: Optional[int] = None) -> "Stream":
        """Yield records after `after_seq` (history, then live) with no gap and no repeat.

        Without `after_seq` only records created from now on are delivered. The
        returned `Stream` is iterated; it ends after `close()` only. It raises `Lagged`
        when the server says this client fell behind, and `StreamLost` when the connection
        ends in any other way: the GDS stopped or was killed, or it dropped a client that
        did not read for 10 s.
        """
        kinds = ",".join(kind) if isinstance(kind, (list, tuple)) else kind
        params = [(k, v) for k, v in (("kind", kinds), ("after_seq", after_seq)) if v is not None]
        return Stream(WebSocket(self.api + "/stream", params, self.timeout), after_seq)

    # Commands (SCR-1).

    def send_command(self, name: str, args: Union[Sequence[Any], Dict[str, Any], None] = None, dry_run: bool = False,
                     deadline: Optional[float] = None) -> Json:
        """Send a command by name with positional (list) or named (dict) arguments.

        Returns `{"seq", "entity"}` of the command record; with `dry_run`, nothing
        is sent and `{"dry_run", "packet" (bytes), "command"}` is returned.

        The GDS drops a command it could not write to the link within `deadline` seconds
        of receiving it (10 when not given, which is also the most): `ApiError` with the
        code `not_sent_in_time` is raised, and the command is not sent later. A GDS that does not
        answer at all (stopped, suspended) may still send it: `OutcomeUnknown` is raised, and the
        records say whether it was sent before it is sent again.
        """
        body = {"name": name, "args": [] if args is None else args}
        answer = self.post("commands", body, dry_run=True if dry_run else None, deadline=deadline)
        if dry_run:
            answer["packet"] = base64.b64decode(answer["packet"])
        return answer

    def commands(self, **query: Any) -> List[Json]:
        """The commands sent through this server (all clients), oldest first."""
        return list(self.records("fprime.command", **query))

    def events(self, **query: Any) -> List[Json]:
        return list(self.records("fprime.event", **query))

    def channels(self, **query: Any) -> List[Json]:
        return list(self.records("fprime.channel", **query))

    def definitions(self, what: str) -> List[Json]:
        """Dictionary definitions: `what` is `commands`, `events` or `channels`."""
        return self.get(f"{what}/definitions")


class Stream:
    """The records of one stream connection; `close()` may be called from another thread."""

    def __init__(self, socket_: "WebSocket", after_seq: Optional[int] = None) -> None:
        self.socket, self.last_seq = socket_, after_seq

    def __iter__(self) -> Iterator[Json]:
        try:
            for text in self.socket:
                message = json.loads(text)
                if message.get("type") == "record":
                    self.last_seq = int(message["record"]["seq"])
                    yield message["record"]
                elif message.get("type") == "lagged":
                    raise Lagged(int(message["last_seq"]))
        except ConnectionError as error:
            raise StreamLost(str(error), self.last_seq) from error

    def close(self):
        self.socket.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


class WebSocket:
    """A minimal RFC 6455 client for the text frames of the `fprime-gk` stream."""

    def __init__(self, url: str, params: List[Tuple[str, Any]], timeout: float) -> None:
        parts = urllib.parse.urlsplit(url)
        path = parts.path + ("?" + urllib.parse.urlencode(params) if params else "")
        port = parts.port or 80
        host = f"[{parts.hostname}]" if ":" in (parts.hostname or "") else parts.hostname
        self.sock = socket.create_connection((parts.hostname, port), timeout=timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        self.sock.sendall(
            (
                f"GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\n"
                f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ).encode()
        )
        self.buffer = b""
        while b"\r\n\r\n" not in self.buffer:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise ConnectionError("stream closed during the WebSocket handshake")
            self.buffer += chunk
        head, self.buffer = self.buffer.split(b"\r\n\r\n", 1)
        status = head.split(b"\r\n", 1)[0].decode(errors="replace")
        if " 101 " not in status + " ":
            length, to = 0, None
            for line in head.split(b"\r\n")[1:]:
                if line.lower().startswith(b"content-length:"):
                    length = int(line.split(b":")[1])
                if line.lower().startswith(b"location:"):
                    to = line.split(b":", 1)[1].strip().decode(errors="replace")
            while len(self.buffer) < length:
                chunk = self.sock.recv(4096)
                if not chunk:
                    break
                self.buffer += chunk
            self.sock.close()
            code = status.split()[1:2]
            if code and code[0].isdigit() and code[0].startswith("3"):
                raise _redirect(int(code[0]), to)
            try:
                detail = json.loads(self.buffer)["error"]
                raise ApiError(int(status.split()[1]), detail["code"], detail["message"])
            except (ValueError, KeyError, TypeError, IndexError):
                raise ConnectionError(f"WebSocket upgrade refused: {status}") from None
        self.sock.settimeout(None)
        self.closed = False

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def close(self):
        self.closed = True
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.sock.close()

    def _read(self, count):
        while len(self.buffer) < count:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("the server closed it")
            self.buffer += chunk
        data, self.buffer = self.buffer[:count], self.buffer[count:]
        return data

    def _send(self, opcode, payload):
        mask = os.urandom(4)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(bytes([0x80 | opcode, 0x80 | len(payload)]) + mask + masked)

    def __iter__(self) -> Iterator[str]:
        """Yield each text message until `close()`; `ConnectionError` when the connection ends otherwise."""
        message = b""
        while True:
            try:
                head = self._read(2)
                opcode, length = head[0] & 0x0F, head[1] & 0x7F
                if length == 126:
                    length = struct.unpack(">H", self._read(2))[0]
                elif length == 127:
                    length = struct.unpack(">Q", self._read(8))[0]
                payload = self._read(length)
                if opcode == 0x8:
                    raise ConnectionError("the server closed it")
                if opcode == 0x9:
                    self._send(0xA, payload[:125])
            except OSError as error:
                if self.closed:
                    return
                raise ConnectionError(str(error)) from error
            if opcode in (0x0, 0x1, 0x2):
                message += payload
                if head[0] & 0x80:
                    yield message.decode()
                    message = b""
