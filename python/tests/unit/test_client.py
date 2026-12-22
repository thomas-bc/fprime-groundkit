"""Parts of `fprime_groundkit` that need no running GDS."""
import contextlib
import http.client
import json
import pathlib
import socket
import threading
import tomllib
import urllib.error
from http.server import BaseHTTPRequestHandler, HTTPServer

import pytest

from fprime_groundkit import ApiError, ChData, Client, EventData, EventSeverity, History, OutcomeUnknown, StreamLost, Time, VersionMismatch, predicates


def record(seq, kind, identifier, seconds, body):
    time = {"base": 2, "context": 0, "seconds": seconds, "microseconds": 5}
    return {"seq": str(seq), "kind": kind, "id": identifier, "flight_time": time, "body": body}


def event(seq, seconds=10, args=None):
    body = {"name": "a.b.Done", "severity": "ACTIVITY_HI", "args": args or {"code": 3, "why": "x"}, "display_text": "Done 3 x"}
    return EventData(record(seq, "fprime.event", 0x101, seconds, body))


def serve(answers):
    """An HTTP server answering each path with (status, JSON)."""

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            status, body = answers.get(self.path, (404, {"error": {"code": "not_found", "message": self.path}}))
            self.send_response(status)
            self.end_headers()
            self.wfile.write(json.dumps(body).encode())

        def log_message(self, *_):
            pass

    server = HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, f"http://127.0.0.1:{server.server_port}"


def test_a_server_of_another_version_is_refused_naming_both_versions():
    server, url = serve({"/api/v1/version": (200, {"api": 7})})
    try:
        with pytest.raises(VersionMismatch, match="API version 1,.*speaks version 7"):
            Client(url)
    finally:
        server.shutdown()


@pytest.mark.parametrize("answers, served", [({"/api": (200, {"versions": [2, 3]})}, r"\[2, 3\]"), ({}, "unknown")])
def test_a_server_without_this_version_is_refused_naming_those_it_serves(answers, served):
    server, url = serve(answers)
    try:
        with pytest.raises(VersionMismatch, match=f"API version 1,.*speaks version {served}"):
            Client(url)
    finally:
        server.shutdown()


@pytest.mark.parametrize("suffix", ["", "/", "/api", "/api/", "/api/v1", "/api/v1/"])
def test_the_address_is_taken_with_or_without_the_path_of_the_api(suffix):
    assert Client("http://host:5000" + suffix, check_version=False).api == "http://host:5000/api/v1"


@contextlib.contextmanager
def taken(answer=None):
    """A server that reads each request whole, then sends the bytes `answer` and closes, or without `answer` keeps
    the connection and says nothing: (its address, the requests it read)."""
    requests, held = [], []

    def run():
        while True:
            try:
                connection, _ = listener.accept()
            except OSError:
                return
            held.append(connection)
            head, _, body = connection.recv(65536).partition(b"\r\n\r\n")
            size = next((int(line.split(b":")[1]) for line in head.lower().split(b"\r\n") if line.startswith(b"content-length")), 0)
            while len(body) < size:
                body += connection.recv(65536)
            requests.append(head.split(b"\r\n")[0].decode())
            if answer is not None:
                connection.sendall(answer)
                connection.close()

    with socket.create_server(("127.0.0.1", 0)) as listener:
        thread = threading.Thread(target=run, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{listener.getsockname()[1]}", requests
        finally:
            listener.shutdown(socket.SHUT_RDWR)
            thread.join(10)
            for connection in held:
                connection.close()


def acting(client, file):
    """Every kind of request that acts, and what its error names."""
    return [
        (lambda: client.send_command("a.b.GO"), "the command was sent"),
        (lambda: client.upload(file, "/x"), "the file was queued for uplink"),
        (lambda: client.post("raw", {"data": ""}), "POST raw was carried out"),
        (lambda: client.post("link", {"enabled": False}), "POST link was carried out"),
        (lambda: client.post("files/uplink/resume"), "POST files/uplink/resume was carried out"),
    ]


def test_a_request_that_acts_and_gets_no_answer_says_that_its_outcome_is_not_known(tmp_path):
    """The GDS read the request and can still act on it, as one that is stopped (SIGSTOP) and goes on does."""
    file = tmp_path / "f.bin"
    file.write_bytes(b"x")
    with taken() as (url, requests):
        for act, what in acting(Client(url, timeout=0.3, check_version=False), file):
            with pytest.raises(OutcomeUnknown) as raised:
                act()
            assert str(raised.value) == (f"whether {what} is not known: the GDS did not answer within 0.3s; "
                                         "check the records before sending again")
            assert isinstance(raised.value, TimeoutError) and not isinstance(raised.value, ConnectionError)
        assert len(requests) == 5, requests  # nothing is sent again by the client


@pytest.mark.parametrize("answer", [b"", b"HTTP/1.1 200 OK\r\ncontent-length: 99\r\n\r\n{", b"HTTP/1.1 500 X\r\ncontent-length: 99\r\n\r\n{"])
def test_a_request_that_acts_and_loses_its_connection_says_that_its_outcome_is_not_known(answer, tmp_path):
    file = tmp_path / "f.bin"
    file.write_bytes(b"x")
    with taken(answer) as (url, requests):
        for act, what in acting(Client(url, check_version=False), file):
            with pytest.raises(OutcomeUnknown) as raised:
                act()
            assert str(raised.value).startswith(f"whether {what} is not known: the connection was lost before the answer of the GDS")
            assert str(raised.value).endswith("; check the records before sending again")
            assert isinstance(raised.value, ConnectionError) and not isinstance(raised.value, TimeoutError)
        assert len(requests) == 5, requests


def test_a_request_that_does_not_act_times_out_as_before():
    with taken() as (url, _):
        client = Client(url, timeout=0.3, check_version=False)
        for ask in (client.status, lambda: client.send_command("a.b.GO", dry_run=True),
                    lambda: client.post("sequences/check", {"text": ""}), lambda: client.post("sequences/compile", {"text": ""})):
            with pytest.raises(TimeoutError) as raised:
                ask()
            assert not isinstance(raised.value, OutcomeUnknown)


def test_a_request_that_was_not_written_whole_is_not_one_of_unknown_outcome(tmp_path):
    """The GDS acts on whole requests only: nothing was sent, and sending again is safe."""
    with socket.create_server(("127.0.0.1", 0)) as listener:
        url = f"http://127.0.0.1:{listener.getsockname()[1]}"
        file = tmp_path / "large.bin"
        file.write_bytes(bytes(64 << 20))  # more than the buffers of a connection nobody reads
        with pytest.raises(urllib.error.URLError, match="timed out"):
            Client(url, timeout=0.3, check_version=False).upload(file, "/x")
    with pytest.raises(urllib.error.URLError, match="refused"):
        Client(url, check_version=False).send_command("a.b.GO")
    with pytest.raises(http.client.InvalidURL):
        Client(url, check_version=False).post("li nk", {"enabled": False})


def test_generic_routes_and_error_answers():
    server, url = serve({"/api/v1/version": (200, {"api": 1}), "/api/v1/anything?x=1": (200, {"got": True})})
    try:
        client = Client(url)
        assert client.get("anything", x=1) == {"got": True}
        with pytest.raises(ApiError) as error:
            client.get("missing")
        assert (error.value.status, error.value.code) == (404, "not_found")
    finally:
        server.shutdown()


def test_event_and_channel_items():
    item = event(1)
    assert (item.get_id(), item.get_name(), item.get_args(), item.get_severity()) == (0x101, "a.b.Done", [3, "x"], EventSeverity.ACTIVITY_HI)
    assert str(item.get_time()) == "(2(0)-10:5)"
    assert item.get_str(verbose=True).endswith(": a.b.Done (257) (2(0)-10:5) EventSeverity.ACTIVITY_HI : Done 3 x")
    channel = ChData(record(2, "fprime.channel", 7, 11, {"name": "a.b.Count", "value": 4, "display_text": "4"}))
    assert (channel.get_val(), channel.get_display_text()) == (4, "4")
    assert channel.get_time() - item.get_time() == pytest.approx(1.0)
    assert Time(2, 0, 1, 0) < Time(2, 0, 1, 1) < Time(2, 0, 2, 0)


def test_a_time_base_and_context_wider_than_the_defaults_are_kept():
    # FwTimeBaseStoreType = U32, FwTimeContextStoreType = U16: the record has them whole.
    time = Time.from_json({"base": 65538, "context": 258, "seconds": 1000, "microseconds": 500})
    assert (time.base, time.context, time.seconds, time.useconds) == (65538, 258, 1000, 500)
    assert str(time) == "(65538(258)-1000:500)"
    assert time.to_readable() == "65538: 1000.000500s, context=258"
    assert Time(2, 0, 1000, 500) < time < Time(65539, 0, 0, 0)


def test_predicates_run_locally():
    pred = predicates.event_predicate(predicates.equal_to(0x101), predicates.args_predicate([predicates.greater_than(2), None]))
    assert pred(event(1)) and not pred(event(1, args={"code": 1, "why": "x"}))
    assert predicates.within_range(1, 3)(2) and not predicates.within_range(1, 3)(4)
    assert predicates.satisfies_any([predicates.less_than(0), predicates.is_a_member_of([5])])(5)
    assert predicates.invert(predicates.equal_to(1))(2)
    assert "5" in predicates.get_descriptive_string(5, predicates.equal_to(5))


def test_history_orders_by_time_and_clears_on_the_client_only():
    history = History(threading.Condition())
    for seq, seconds in ((1, 30), (2, 10), (3, 20)):
        history.add(event(seq, seconds))
    assert [item.seq for item in history.retrieve()] == [2, 3, 1]
    assert [item.seq for item in history.retrieve(1)] == [3, 1]
    history.clear()
    assert history.size() == 0


def test_an_item_has_the_names_of_the_template_of_the_python_gds():
    template = EventData(record(1, "fprime.event", 0x101, 1, {"name": "Ref.typeDemo.Done"})).get_template()
    assert (template.get_id(), template.get_full_name()) == (0x101, "Ref.typeDemo.Done")
    assert (template.get_comp_name(), template.get_name()) == ("Ref.typeDemo", "Done")
    update = ChData(record(2, "fprime.channel", 7, 1, {"name": "Ref.typeDemo.Count", "value": 1}))
    assert update.template.get_name() == "Count"


def test_the_plugin_has_the_name_that_p_loads_it_under():
    """`-p <module>` registers the module name: an entry point of another name registers it twice, which pytest refuses."""
    project = tomllib.loads((pathlib.Path(__file__).parents[3] / "pyproject.toml").read_text())["project"]
    assert project["entry-points"]["pytest11"] == {"fprime_groundkit.pytest_plugin": "fprime_groundkit.pytest_plugin"}


def test_the_api_version_is_the_one_of_the_server():
    """`groundkit_core::API_VERSION` is the one definition; this client states the version it was written for."""
    import re

    import fprime_groundkit

    source = pathlib.Path(__file__).parents[3] / "crates/groundkit-core/src/lib.rs"
    served = re.search(r"pub const API_VERSION: u32 = (\d+);", source.read_text())
    assert served and int(served.group(1)) == fprime_groundkit.API_VERSION


def test_a_stream_that_is_cut_raises_and_one_closed_here_ends(gds):
    gds.event("a.b.Done")
    client = Client(gds.url)
    records = iter(client.stream("fprime.event", after_seq=0))
    assert next(records)["seq"] == "1"
    gds.cut()
    with pytest.raises(StreamLost, match="resume after record 1") as lost:
        next(records)
    assert isinstance(lost.value, ConnectionError) and lost.value.last_seq == 1

    records = iter(client.stream("fprime.event", after_seq=0))
    next(records)
    gds.cut(b"\x88\x02\x03\xe9")  # a close frame: a GDS that says it stops
    with pytest.raises(StreamLost, match="the server closed it; resume after record 1"):
        next(records)

    with client.stream("fprime.event", after_seq=0) as stream:
        for _ in stream:
            stream.close()


def test_the_stream_of_an_ipv6_address_names_the_host_in_brackets():
    """As the other requests do: `fprime-gk` answers 403 to a `Host` it cannot read as one of its names."""
    server = socket.create_server(("::1", 0), family=socket.AF_INET6)
    port, requests = server.getsockname()[1], []

    def answer():
        connection, _ = server.accept()
        with connection:
            requests.append(connection.recv(65536).decode())
            connection.sendall(b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n")

    thread = threading.Thread(target=answer, daemon=True)
    thread.start()
    try:
        with pytest.raises(ConnectionError, match="403"):
            Client(f"http://[::1]:{port}", check_version=False).stream("fprime.event")
        thread.join()
    finally:
        server.close()
    assert f"Host: [::1]:{port}" in requests[0].split("\r\n")


@pytest.fixture
def front(request):
    """An address that redirects every request to `/elsewhere`, where a GET is answered as a GDS lists its uplink queue."""
    seen, status = [], getattr(request, "param", 302)

    class Handler(BaseHTTPRequestHandler):
        def answer(self):
            self.rfile.read(int(self.headers.get("content-length", 0)))
            seen.append((self.command, self.path.split("?")[0]))
            if self.path.startswith("/elsewhere"):
                self.send_response(200)
                self.end_headers()
                self.wfile.write(json.dumps({"queue": [], "paused": False}).encode())
            else:
                self.send_response(status)
                self.send_header("location", "/elsewhere")
                self.send_header("content-length", "0")
                self.end_headers()

        do_GET = do_POST = answer

        def log_message(self, *_):
            pass

    server = HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{server.server_port}", seen
    server.shutdown()


@pytest.mark.parametrize("front", [301, 302, 303, 307, 308], indirect=True)
def test_a_redirect_is_an_error_that_names_where_and_nothing_is_sent_again(front, tmp_path, request):
    """A POST followed as a GET would be answered by the list of the queue, as if the file were queued."""
    url, seen = front
    client, status = Client(url, check_version=False), request.node.callspec.params["front"]
    (tmp_path / "a.bin").write_bytes(b"content")
    calls = {
        "/api/v1/files/uplink": lambda: client.upload(tmp_path / "a.bin", "/tmp/a.bin"),
        "/api/v1/commands": lambda: client.send_command("a.b.RUN", [1]),
        "/api/v1/version": client.version,
        "/api/v1/files/downlink/a.bin": lambda: client.download("a.bin"),
    }
    for call in calls.values():
        with pytest.raises(ApiError, match="redirects to /elsewhere: no redirect is followed") as error:
            call()
        assert (error.value.status, error.value.code) == (status, "redirect")
    assert seen == [("POST", "/api/v1/files/uplink"), ("POST", "/api/v1/commands"), ("GET", "/api/v1/version"),
                    ("GET", "/api/v1/files/downlink/a.bin")]


def test_a_stream_that_is_redirected_is_an_error_that_names_where(front):
    url, seen = front
    with pytest.raises(ApiError, match="redirects to /elsewhere: no redirect is followed") as error:
        Client(url, check_version=False).stream("fprime.event")
    assert (error.value.status, error.value.code) == (302, "redirect")
    assert seen == [("GET", "/api/v1/stream")]


def test_a_redirect_where_the_versions_are_listed_is_not_followed(front):
    url, seen = front
    with pytest.raises(ApiError, match="redirects to /elsewhere"):
        Client(url)
    assert seen == [("GET", "/api/v1/version")]
