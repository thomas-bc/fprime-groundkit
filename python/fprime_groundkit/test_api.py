"""The integration test API over `fprime-gk`, with the operation names of the F Prime
`IntegrationTestAPI` (SCR-3).

One background thread reads the record stream from the sequence number the server
had when the API was set up ("from now", SCR-4) and files each event, channel
update and command into a history. Searches and assertions run here, on those
histories (SCR-6); clearing a history only forgets it in this client.
"""

import bisect
import datetime
import json
import os
import shutil
import subprocess
import tempfile
import threading
import time
from typing import Any, Callable, Dict, List, Optional, Sequence, TextIO, Union

from . import predicates
from .client import Client, Lagged
from .data import KINDS, ChData, CmdData, EventData, EventSeverity, Time

__test__ = False

Path = Union[str, "os.PathLike[str]"]
Predicate = Callable[[Any], bool]
# Where a search starts: an index, a flight time, a predicate marking the first item, `TestApi.NOW`, or everything.
Start = Union[int, Time, Predicate, str, None]


_ENDED = (".OpCodeCompleted", ".OpCodeError", ".InvalidCommand")
# `InvalidCommand`: the dispatcher knows no such opcode, and says nothing else of it.
_BEGUN = (".OpCodeDispatched", ".InvalidCommand")
# An event answers the send recorded after it within this long, in microseconds: the GDS records a send once
# it is written to the link, and the flight software can have answered by then. Such an event is at most
# `_RECORDS_BEFORE` records before its send.
_RECORDED_AFTER, _RECORDS_BEFORE = 1_000_000, 1_000


def _ground(record):
    """The ground time of a record in microseconds, or `None`."""
    try:
        at = datetime.datetime.strptime(record["ground_time"], "%Y-%m-%dT%H:%M:%S.%fZ").replace(tzinfo=datetime.timezone.utc)
    except (KeyError, TypeError, ValueError):
        return None
    return (at - datetime.datetime(1970, 1, 1, tzinfo=datetime.timezone.utc)) // datetime.timedelta(microseconds=1)


def _opcode(record):
    """The opcode an event of the command dispatcher names, or `None`. The argument was `Opcode` before F Prime 4."""
    args = (record.get("body") or {}).get("args")
    args = args if isinstance(args, dict) else {}
    try:
        return int(args.get("opcode", args.get("Opcode")))
    except (TypeError, ValueError):
        return None


def _unanswered(sends, answers):
    """How many of `sends` none of `answers` answered: each is (sequence number, ground time), in order.

    An answer is of the oldest send that waits. One that finds none is of the next send when that one was
    recorded within `_RECORDED_AFTER` of it, and of no send otherwise (something else sent the command)."""
    waiting, early, answers = 0, None, list(answers)
    for seq, sent in sends:
        while answers and answers[0][0] < seq:
            at = answers.pop(0)[1]
            if waiting:
                waiting -= 1
            else:
                early = at
        if early is None or sent is None or sent - early > _RECORDED_AFTER:
            waiting += 1
        early = None
    return max(waiting - len(answers), 0)


class _answers(predicates.predicate):
    """An event numbered after `after` whose name ends with one of `endings` and that names `opcode`."""

    def __init__(self, opcode, endings, after):
        self.opcode, self.endings, self.after = opcode, endings, after

    def __call__(self, event):
        return event.seq > self.after and str(event.name).endswith(self.endings) and _opcode(event.record) == self.opcode

    def __str__(self):
        return f"an event {' or '.join(self.endings)} of the opcode {self.opcode:#x} after the record {self.after}"


class _is(predicates.event_predicate):
    """The event `event`, when it satisfies `pred`."""

    def __init__(self, event, pred):
        super().__init__()
        self.event, self.pred = event, pred

    def __call__(self, event):
        return event.seq == self.event.seq and self.pred(event)

    def __str__(self):
        return f"the record {self.event.seq}, and {self.pred}"


class History:
    """Items of one type received by this client, ordered by flight time.

    Items with equal times keep their order of arrival. `arrivals` keeps every
    item in order of arrival, for searches that wait for new items. With
    `filter_pred`, only the items satisfying it are kept.
    """

    def __init__(self, changed: threading.Condition, by_time: bool = True, filter_pred: Optional[Predicate] = None) -> None:
        self.changed, self.by_time, self.filter_pred = changed, by_time, filter_pred
        self.items: List[Any] = []
        self.keys: List[Any] = []
        self.arrivals: List[Any] = []
        self._retrieved = 0

    @staticmethod
    def time_key(item: Any) -> Any:
        return item.get_time()._key()

    def add(self, item: Any) -> None:
        if self.filter_pred is not None and not self.filter_pred(item):
            return
        with self.changed:
            if self.by_time:
                at = bisect.bisect_right(self.keys, item.get_time()._key())
                self.keys.insert(at, item.get_time()._key())
                self.items.insert(at, item)
            else:
                self.items.append(item)
            self.arrivals.append(item)
            self.changed.notify_all()

    def size(self) -> int:
        with self.changed:
            return len(self.items)

    __len__ = size

    def __getitem__(self, index: Any) -> Any:
        with self.changed:
            return self.items[index]

    def retrieve(self, start: Start = None) -> List[Any]:
        """Items from `start` on: an index, a flight time, a predicate marking the first item, or all."""
        with self.changed:
            self._retrieved = len(self.arrivals)
            return self._from(start)

    def _arrived_from(self, start: Start, items: List[Any]) -> List[Any]:
        """Of `items` that arrived during a search, those not before `start`, when it is a flight time."""
        return [item for item in items if item.get_time() >= start] if self.by_time and isinstance(start, Time) else items

    def retrieve_new(self) -> List[Any]:
        """Items that arrived since the last `retrieve` or `retrieve_new`, in order of arrival."""
        with self.changed:
            new = self.arrivals[self._retrieved:]
            self._retrieved = len(self.arrivals)
            return new

    def _from(self, start):
        if start is None:
            return list(self.items)
        if isinstance(start, Time) or predicates.is_predicate(start):
            reached = start if predicates.is_predicate(start) else lambda item: item.get_time() >= start
            for index, item in enumerate(self.items):
                if reached(item):
                    return self.items[index:]
            return []
        return self.items[start:]

    def clear(self, start: Start = None) -> None:
        """Forget everything, or everything before `start` (as for `retrieve`)."""
        with self.changed:
            kept = [] if start is None else self._from(start)
            self.items = kept
            self.keys = [item.get_time()._key() for item in kept] if self.by_time else []
            self.arrivals = list(kept)
            self._retrieved = len(kept)


class Dictionaries:
    """Names and identifiers of the dictionary the server loaded."""

    def __init__(self, client: Client, dictionary_path: Optional[Path] = None) -> None:
        self._path = dictionary_path
        self._fetched: Optional[str] = None
        self.command_name = {d["name"]: d for d in client.definitions("commands")}
        self.command_id = {d["opcode"]: d for d in self.command_name.values()}
        self.event_name = {d["name"]: d for d in client.definitions("events")}
        self.event_id = {d["id"]: d for d in self.event_name.values()}
        self.channel_name = {d["name"]: d for d in client.definitions("channels")}
        self.channel_id = {d["id"]: d for d in self.channel_name.values()}
        self._dictionary = client.dictionary()
        self._definitions = {d["qualifiedName"]: d for d in self._dictionary.get("typeDefinitions", [])}
        self._types: Dict[Any, Any] = {("fprime.channel", d["id"]): d["type"] for d in self._dictionary.get("telemetryChannels", [])}
        self._types.update({("fprime.event", d["id"]): {p["name"]: p["type"] for p in d["formalParams"]}
                            for d in self._dictionary.get("events", [])})
        self._types.update({("fprime.command", d["opcode"]): {p["name"]: p["type"] for p in d["formalParams"]}
                            for d in self._dictionary.get("commands", [])})
        self._products = {d["id"]: d["type"] for d in self._dictionary.get("records", [])}

    def exact(self, record: Dict[str, Any]) -> Dict[str, Any]:
        """The record with its 64-bit integers as `int` and its non-finite floats as `float`: the API gives both as text."""
        types, body = self._types.get((record["kind"], record["id"])), record.get("body") or {}
        if record["kind"] == "fprime.channel" and types:
            body["value"] = self._exact(types, body.get("value"))
        elif types and isinstance(body.get("args"), dict):
            body["args"] = {name: self._exact(types[name], value) if name in types else value for name, value in body["args"].items()}
        return record

    def exact_product(self, detail: Dict[str, Any]) -> Dict[str, Any]:
        """The answer of `Client.data_product` with the numbers of its records as `exact` gives them."""
        for record in (detail["decoded"] or {}).get("Records", []):
            kind = self._products.get(record["Record"]["record_id"])
            if kind is not None:
                array, data = record["Record"]["is_array"], record["Data"]
                record["Data"] = [self._exact(kind, item) for item in data] if array else self._exact(kind, data)
        return detail

    def _exact(self, kind: Dict[str, Any], value: Any) -> Any:
        if kind["kind"] == "integer":
            return int(value) if isinstance(value, str) else value
        if kind["kind"] == "float":
            return float(value) if isinstance(value, str) else value
        definition = self._definitions.get(kind["name"], {}) if kind["kind"] == "qualifiedIdentifier" else {}
        if definition.get("kind") == "alias":
            return self._exact(definition["type"], value)
        if definition.get("kind") == "array" and isinstance(value, list):
            return [self._exact(definition["elementType"], item) for item in value]
        if definition.get("kind") == "struct" and isinstance(value, dict):
            members = definition["members"]
            return {name: item if name not in members
                    else [self._exact(members[name]["type"], one) for one in item] if "size" in members[name]
                    else self._exact(members[name]["type"], item)
                    for name, item in value.items()}
        return value

    @property
    def dictionary_path(self):
        """A file holding the dictionary: the given path, or a copy fetched from the server."""
        if self._path is None:
            with tempfile.NamedTemporaryFile("w", suffix=".json", prefix="groundkit-dictionary-", delete=False) as out:
                json.dump(self._dictionary, out)
                self._path = self._fetched = out.name
        return self._path

    def remove_fetched(self) -> None:
        """Remove the copy `dictionary_path` fetched, if any; a later read fetches it again."""
        if self._fetched is not None:
            try:
                os.remove(self._fetched)
            except FileNotFoundError:
                pass
            self._path = self._fetched = None


class Pipeline:
    """What test files read from `fprime_test_api.pipeline` of the Python GDS."""

    def __init__(self, api):
        self._api = api

    @property
    def dictionaries(self) -> Dictionaries:
        return self._api.dictionaries

    @property
    def down_store(self) -> str:
        """Directory the GDS writes downlinked files to: a path on the machine of the GDS."""
        return self._api.client.get("files/downlink")["directory"]


def _receipt(entry: Dict[str, Any]) -> str:
    """The event of the flight software that confirms the uplink `entry`: of `FileUplink`, or of `CfdpManager`
    when the GDS transfers files by CFDP, as `fprime-gk file-uplink` picks it."""
    return "RxFileTransferCompleted" if entry.get("protocol") == "cfdp" else "FileReceived"


class TestApi:
    """Send commands, await and assert events and telemetry against a running `fprime-gk`."""

    __test__ = False  # not a pytest test class
    NOW = "NOW"
    #: Seconds the reader goes on trying to reach a GDS that does not answer, before the searches raise `ConnectionError`.
    RECONNECT_SECONDS = 30.0

    # Set by `setup()`.
    _dictionaries: Dictionaries
    _last_seq: int
    _filed_seq: int
    _case_seq: int

    def __init__(self, client: Union[Client, str, None] = None, logpath: Optional[Path] = None, dictionary_path: Optional[Path] = None, deployment_config: Optional[Path] = None) -> None:
        self.deployment_config = deployment_config
        self._sequence_tempdirs: List[str] = []
        self.client = client if isinstance(client, Client) else Client(client) if client else Client()
        self.logpath, self._dictionary_path = logpath, dictionary_path
        self._log_file: Optional[TextIO] = None
        self._changed = threading.Condition()
        self.event_history = History(self._changed)
        self.telemetry_history = History(self._changed)
        self.command_history = History(self._changed, by_time=False)
        self._answered: Dict[int, int] = {}  # by opcode: the record up to which every send of it is answered
        self._histories = {EventData: [self.event_history], ChData: [self.telemetry_history], CmdData: [self.command_history]}
        self.event_log_filter = self.get_event_pred()
        self.pipeline = Pipeline(self)
        self.latest_time = Time()
        self._stop = threading.Event()
        self._reader: Optional[threading.Thread] = None
        self._reader_error = None
        self._stream = None

    # Life cycle.

    def setup(self) -> "TestApi":
        if self.logpath is not None:
            os.makedirs(self.logpath, exist_ok=True)
            name = datetime.datetime.now().strftime("test-%Y%m%d-%H%M%S-%f.log")
            self._log_file = open(os.path.join(self.logpath, name), "w", encoding="utf-8")
        self._dictionaries = Dictionaries(self.client, self._dictionary_path)
        self._last_seq = self._filed_seq = self._case_seq = self.client.cursor()
        self._downlinks: Dict[str, int] = {}
        self._stop, self._reader_error, self._stream = threading.Event(), None, None
        self.__log(f"Connected to {self.client.api}; reading records after {self._last_seq}")
        self._reader = threading.Thread(target=self._read, name="groundkit-records", daemon=True)
        self._reader.start()
        return self

    def teardown(self) -> None:
        for directory in self._sequence_tempdirs:
            shutil.rmtree(directory, ignore_errors=True)
        self._sequence_tempdirs = []
        if getattr(self, "_dictionaries", None) is not None:
            self._dictionaries.remove_fetched()
        self._stop.set()
        if self._stream is not None:
            self._stream.close()
        if self._reader is not None:
            self._reader.join()
            self._reader = None
        if self._log_file is not None:
            self._log_file.close()
            self._log_file = None

    def __enter__(self):
        return self.setup()

    def __exit__(self, *_):
        self.teardown()

    def _read(self):
        """File every record after the starting cursor, resuming after the last one seen."""
        lost, connected = None, False
        while not self._stop.is_set():
            try:
                newest = self.client.cursor() if connected else None
                if newest is not None and newest < self._last_seq:
                    self.__reader_ended(ConnectionError(
                        f"the GDS was restarted with another database (its newest record is {newest}, "
                        f"the last one received was {self._last_seq})"))
                    return
                connected = True
                self._stream = self.client.stream(list(KINDS), after_seq=self._last_seq)
                lost = None
                if self._stop.is_set():  # `teardown` ran before this stream was there for it to close
                    self._stream.close()
                    return
                for record in self._stream:
                    lost = None
                    seq = int(record["seq"])
                    if seq <= self._last_seq:
                        continue
                    self._last_seq = seq
                    item = KINDS[record["kind"]](self._dictionaries.exact(record))
                    # Logged before a search can find it: the log holds an event the test has seen.
                    if isinstance(item, EventData) and self.event_log_filter(item):
                        self.__log(f"Received EVR: {item.get_str(verbose=True)}", sender="GDS")
                    # With `start_test_case`: a record of before the case is not filed after its clearing.
                    with self._changed:
                        histories = self._histories[type(item)]
                        for history in list(histories if seq > self._case_seq else histories[1:]):
                            try:
                                history.add(item)
                            except Exception as error:  # noqa: BLE001 - of a filter of the test: the other histories still get the item
                                self.__log(f"Error: the filter of a subhistory raised {error!r} for {item}; the item is not in that subhistory")
                        self._filed_seq = seq  # `__from_now` waits for it
                        self._changed.notify_all()
            except Lagged:
                continue
            except Exception as error:  # noqa: BLE001 - reported to the test thread
                lost = time.monotonic() if lost is None else lost
                if time.monotonic() - lost > self.RECONNECT_SECONDS:
                    self.__reader_ended(error)
                    return
            self._stop.wait(0.1)

    def __reader_ended(self, error):
        self._reader_error = error
        with self._changed:
            self._changed.notify_all()

    def _alive(self):
        if self._reader_error is not None:
            raise ConnectionError(f"record stream of {self.client.api} lost: {self._reader_error}")
        if self._reader is None:
            raise RuntimeError("TestApi.setup() was not called, or teardown() was")

    # Logging (SCR-5).

    def __log(self, message, sender="Test API"):
        if self._log_file is not None:
            stamp = datetime.datetime.now().isoformat(timespec="milliseconds")
            try:
                self._log_file.write(f"{stamp} [{sender}] {message}\n")
                self._log_file.flush()
            except ValueError:
                pass

    def log(self, msg: Any, color: Any = None) -> None:
        self.__log(str(msg), sender="API user")

    def start_test_case(self, case_name: str, case_id: Any) -> None:
        self.__log(f"[STARTING CASE] {case_name} ({case_id})")
        cursor = self.client.cursor()
        with self._changed:
            self._case_seq = cursor
            self.get_latest_time()
            self.clear_histories()

    # Assertions.

    def test_assert(self, value: Any, msg: Any = "", expect: bool = False) -> bool:
        kind = "User expectation" if expect else "User assertion"
        text = f"{kind} {'succeeded' if value else 'failed'}: {msg}"
        self.__log(text)
        if not expect:
            assert value, text
        return value

    def predicate_assert(self, predicate: Predicate, value: Any, msg: Any = "", expect: bool = False) -> bool:
        predicates.refuse_python_gds_enums(predicate)
        return self.__assert_pred("User", predicate, value, msg, expect)

    def __assert_pred(self, name, predicate, value, msg="", expect=False, missing=None):
        name += " expectation" if expect else " assertion"
        described = predicates.get_descriptive_string(value, predicate)
        passed = bool(predicate(value))
        if not passed and missing:
            described = f"{missing()}\n{described}"
        self.__log(f"{name} {'succeeded' if passed else 'failed'}: {msg}\nassert {described}")
        if not expect:
            assert passed, described
        return passed

    def __missing(self, what, asked, pred, history, start, timeout):
        """What a failed `assert_event` or `assert_telemetry` says before the predicate: the name asked for and
        the items of that identifier that did arrive, the last ones, so that a wrong argument or value is seen."""
        name = asked if isinstance(asked, str) else None
        if name is None and isinstance(asked, int):
            names = self.dictionaries.event_id if what == "event" else self.dictionaries.channel_id
            name = names.get(asked, {}).get("name", str(asked))
        named = f"{what} {name}" if name else f"{what} of the predicate"
        same = [item for item in history.retrieve(start) if pred.id_pred is None or pred.id_pred(item.get_id())]
        if not same:
            return f"no {named} arrived in {timeout} s of waiting; the search starts when TestApi is made"
        last = "\n".join(f"    {item.get_str()}" for item in same[-5:])
        return f"no {named} satisfied the assertion in {timeout} s of waiting; {len(same)} arrived, the last:\n{last}"

    def __sequence_missing(self, preds, results, by_id):
        """What a sequence search looked for, in order, what it found, and the first it did not find."""

        def named(pred):
            # By the names of the dictionary where the search is for identifiers, else by the text of the predicate.
            ids = getattr(pred, "id_pred", None)
            wanted = [ids.value] if isinstance(ids, predicates.equal_to) else None
            wanted = list(ids.set) if isinstance(ids, predicates.is_a_member_of) else wanted
            if wanted and all(identifier in by_id for identifier in wanted):
                return " or ".join(by_id[identifier]["name"] for identifier in wanted)
            return str(pred)

        found = ", ".join(str(item.get_name()) for item in results) or "nothing"
        lines = [f"searched, in order: {', '.join(named(pred) for pred in preds)}", f"found: {found}"]
        if len(results) < len(preds):
            first = preds[len(results)]
            text = str(first)
            lines.append(f"not found: {named(first)}" + ("" if named(first) == text else f" ({text})"))
        return "\n".join(lines)

    # Histories.

    @property
    def dictionaries(self) -> Dictionaries:
        return self._dictionaries

    def get_latest_time(self) -> Time:
        for history in (self.event_history, self.telemetry_history):
            items = history.retrieve()
            if items:
                self.latest_time = max(self.latest_time, items[-1].get_time())
        return self.latest_time

    def clear_histories(self, time_stamp: Optional[Time] = None) -> None:
        """Forget what this client received; nothing is deleted on the server (SCR-4)."""
        self.event_history.clear(time_stamp)
        self.telemetry_history.clear(time_stamp)
        self.command_history.clear()
        self.__log("Clearing Test Histories" + (f" after {time_stamp}" if time_stamp is not None else ""))

    def get_command_test_history(self) -> History:
        return self.command_history

    def get_telemetry_test_history(self) -> History:
        return self.telemetry_history

    def get_event_test_history(self) -> History:
        return self.event_history

    def get_telemetry_subhistory(self, telemetry_filter: Optional[Predicate] = None, fsw_order: bool = True) -> History:
        """A history of the telemetry updates received from now on that satisfy the filter.

        It can be given as `history` to the await and assert operations.
        """
        return self.__subhistory(ChData, telemetry_filter, fsw_order)

    def remove_telemetry_subhistory(self, subhist: History) -> bool:
        """Stop filling the subhistory; whether it was one of this API."""
        return self.__remove_subhistory(ChData, subhist)

    def get_event_subhistory(self, event_filter: Optional[Predicate] = None, fsw_order: bool = True) -> History:
        """A history of the events received from now on that satisfy the filter."""
        return self.__subhistory(EventData, event_filter, fsw_order)

    def remove_event_subhistory(self, subhist: History) -> bool:
        return self.__remove_subhistory(EventData, subhist)

    def __subhistory(self, kind, filter_pred, fsw_order):
        predicates.refuse_python_gds_enums(filter_pred)
        history = History(self._changed, by_time=fsw_order, filter_pred=filter_pred)
        self._histories[kind].append(history)
        return history

    def __remove_subhistory(self, kind, subhist):
        if subhist in self._histories[kind][1:]:
            self._histories[kind].remove(subhist)
            return True
        return False

    def set_event_log_filter(self, event: Any = None, args: Optional[Sequence[Any]] = None, severity: Any = None, time_pred: Optional[Predicate] = None) -> None:
        """Write only the events matching this specification to the test log; no argument writes all."""
        self.event_log_filter = self.get_event_pred(event, args, severity, time_pred)

    # Commands.

    def translate_command_name(self, command: Union[str, int]) -> int:
        """Opcode of a command given by name or opcode; `KeyError` when unknown."""
        if isinstance(command, str):
            if command in self._dictionaries.command_name:
                return self._dictionaries.command_name[command]["opcode"]
            raise KeyError(f"The command mnemonic, {command}, wasn't in the dictionary")
        if command in self._dictionaries.command_id:
            return command
        raise KeyError(f"The command id, {command}, wasn't in the dictionary")

    def send_command(self, command: Union[str, int], args: Union[Sequence[Any], Dict[str, Any], None] = None,
                     dry_run: bool = False, deadline: Optional[float] = None) -> Dict[str, Any]:
        """Send a command, its arguments in order (a list) or by the names of its parameters (a dict).
        With `dry_run` it is only validated and encoded; the answer holds the packet.
        `deadline` is the seconds within which the GDS writes it to the link or drops it (10 at most)."""
        args = [] if args is None else dict(args) if isinstance(args, dict) else list(args)
        self.__log(f"Sending Command: {command} {args}" + (" (dry run)" if dry_run else ""))
        opcode = self.translate_command_name(command)
        answer = self.client.send_command(self._dictionaries.command_id[opcode]["name"], args, dry_run=dry_run, deadline=deadline)
        self.__log(f"Command answer: {answer}")
        return answer

    def set_tlm_packet_level(self, level: int = 3, timeout: float = 10, commander: str = "cmdDisp") -> None:
        matches = [name for name in self._dictionaries.command_name if name.endswith(".SET_LEVEL")]
        if not matches:
            self.__log("SET_LEVEL command not found in dictionary; skipping set_tlm_packet_level")
        for name in matches:
            self.send_and_assert_command(name, [level], timeout=timeout, commander=commander)

    def send_and_await_telemetry(self, command: Union[str, int], args: Optional[Sequence[Any]] = None, channels: Any = None, timeout: float = 5) -> Any:
        return self.__send_then(self.telemetry_history, self.await_telemetry_sequence, self.await_telemetry, command, args, channels, timeout)

    def send_and_await_event(self, command: Union[str, int], args: Optional[Sequence[Any]] = None, events: Any = None, timeout: float = 5) -> Any:
        return self.__send_then(self.event_history, self.await_event_sequence, self.await_event, command, args, events, timeout)

    def send_and_assert_telemetry(self, command: Union[str, int], args: Optional[Sequence[Any]] = None, channels: Any = None, timeout: float = 5) -> Any:
        return self.__send_then(self.telemetry_history, self.assert_telemetry_sequence, self.assert_telemetry, command, args, channels, timeout)

    def send_and_assert_event(self, command: Union[str, int], args: Optional[Sequence[Any]] = None, events: Any = None, timeout: float = 5) -> Any:
        return self.__send_then(self.event_history, self.assert_event_sequence, self.assert_event, command, args, events, timeout)

    def __send_then(self, history, for_list, for_one, command, args, items, timeout):
        items = [] if items is None else items
        deadline = time.monotonic() + timeout
        start = self.__from_now(history, deadline)[0]
        self.send_command(command, args)
        search = for_list if isinstance(items, list) else for_one
        return search(items, start=start, timeout=max(deadline - time.monotonic(), 0))

    def __from_now(self, history, deadline):
        """Where a search for what a send causes begins: the size of `history`, and the newest record of the GDS.

        Taken before the send is asked, since the GDS numbers a send once it is written to the link and the
        flight software can have answered by then: what is recorded from here on may be of the send. What was
        recorded before is not, so this waits (until `deadline`) for the reader to have filed it."""
        before = self.client.cursor()
        with self._changed:
            behind = self._filed_seq
        newest = max((int(r["seq"]) for r in self.client.records(list(KINDS), after_seq=behind, before_seq=before + 1)), default=0)
        with self._changed:
            while self._filed_seq < newest and time.monotonic() < deadline:
                self._alive()
                self._changed.wait(min(max(deadline - time.monotonic(), 0), 0.05))
            return history.size(), before

    def send_and_assert_command(self, command: Union[str, int], args: Optional[Sequence[Any]] = None, max_delay: Optional[float] = None, timeout: float = 5, events: Any = None, commander: str = "cmdDisp") -> List[EventData]:
        """Send a command and assert its dispatch, the given events, then its completion, in order.

        The events of the dispatcher name the opcode and not the send. The earlier sends of the command in
        this run of the GDS that are not dispatched, or not ended, yet take the next of these events, in
        order, and this send takes those after: a completion that comes late is the one of the earlier send."""
        opcode = self.translate_command_name(command)
        dispatch = self.get_event_pred(f"{commander}.OpCodeDispatched", [opcode, None])
        complete = self.get_event_pred(f"{commander}.OpCodeCompleted", [opcode])
        deadline = time.monotonic() + timeout
        start, before = self.__from_now(self.event_history, deadline)
        sent = int(self.send_command(command, args)["seq"])
        ahead = self.__sends_ahead(opcode, before, sent)
        if any(ahead):
            # Of the events numbered since the send was asked: those of the earlier sends come first.
            mine = []
            for count, ending in zip(ahead, (_BEGUN, _ENDED)):
                found = self.find_history_count(predicates.greater_than_or_equal_to(count + 1), self.event_history, _answers(opcode, ending, before), start, max(deadline - time.monotonic(), 0))
                mine.append(sorted(found, key=History.time_key)[count:count + 1])
            self.__assert_pred("Command outcome", predicates.equal_to(2), sum(map(len, mine)), f"checks if the events of this send came after those of {max(ahead)} earlier send(s) of the command")
            dispatch, complete = _is(mine[0][0], dispatch), _is(mine[1][0], complete)
        results = self.assert_event_sequence([dispatch] + list(events or []) + [complete], start=start, timeout=max(deadline - time.monotonic(), 0))
        if max_delay is not None:
            delay = results[-1].get_time() - results[0].get_time()
            assert delay < max_delay, f"The delay, {delay}, between the two events should be < {max_delay}"
        return results

    def __sends_ahead(self, opcode, before, sent):
        """How many sends of `opcode` before the one numbered `sent` are not dispatched, and not ended, yet.

        `before` is the last record made before that send was asked: the events after it are in the history
        of this search, those up to it are counted here from what the GDS stored."""
        after = self._answered.get(opcode, 0)
        sends = [r for r in self.client.records("fprime.command", after_seq=after, id=opcode, before_seq=sent + 1)
                 if (r.get("body") or {}).get("outcome", "sent") == "sent"]
        this = next((_ground(r) for r in sends if int(r["seq"]) == sent), None)
        # One recorded with a later time, by a clock that was put back since, is not earlier.
        sends = [(int(r["seq"]), _ground(r)) for r in sends
                 if int(r["seq"]) < sent and (this is None or _ground(r) is None or _ground(r) <= this)]
        if not sends:
            self._answered[opcode] = max(after, before)
            return 0, 0
        stored = [r for r in self.client.records("fprime.event", after_seq=max(after, sends[0][0] - _RECORDS_BEFORE), before_seq=before + 1)
                  if _opcode(r) == opcode]
        ahead = tuple(_unanswered(sends, [(int(r["seq"]), _ground(r)) for r in stored if r["body"]["name"].endswith(ending)])
                      for ending in (_BEGUN, _ENDED))
        if not any(ahead):
            # Every send up to `before` is answered: the next count begins there.
            self._answered[opcode] = max(after, before)
        return ahead

    # Telemetry.

    def __translate(self, what, by_name, key, name, force_component):
        if isinstance(name, str):
            if name in by_name:
                return by_name[name][key]
            matching = [d[key] for full, d in by_name.items() if full.endswith(f".{name}")]
            if force_component or not matching:
                raise KeyError(f"The {what} mnemonic, {name}, wasn't in the dictionary")
            return matching
        if any(d[key] == name for d in by_name.values()):
            return name
        raise KeyError(f"The {what} id, {name}, wasn't in the dictionary")

    def translate_telemetry_name(self, channel: Any, force_component: bool = True) -> Any:
        return self.__translate("telemetry", self._dictionaries.channel_name, "id", channel, force_component)

    def translate_event_name(self, event: Any, force_component: bool = True) -> Any:
        return self.__translate("event", self._dictionaries.event_name, "id", event, force_component)

    @staticmethod
    def __id_pred(identifier):
        if isinstance(identifier, list):
            return predicates.is_a_member_of(identifier)
        return predicates.equal_to(identifier)

    def get_telemetry_pred(self, channel: Any = None, value: Any = None, time_pred: Optional[Predicate] = None) -> predicates.telemetry_predicate:
        predicates.refuse_python_gds_enums(channel, value, time_pred)
        if not predicates.is_predicate(value) and value is not None:
            value = predicates.equal_to(value)
        if isinstance(channel, predicates.telemetry_predicate):
            if value is None and time_pred is None:
                return channel
            return predicates.telemetry_predicate(
                channel.id_pred,
                value if value is not None else channel.value_pred,
                time_pred if time_pred is not None else channel.time_pred,
            )
        if not predicates.is_predicate(channel) and channel is not None:
            channel = self.__id_pred(self.translate_telemetry_name(channel, force_component=False))
        return predicates.telemetry_predicate(channel, value, time_pred)

    def await_telemetry(self, channel: Any, value: Any = None, time_pred: Optional[Predicate] = None, history: Optional[History] = None, start: Start = "NOW", timeout: float = 5) -> Optional[ChData]:
        pred = self.get_telemetry_pred(channel, value, time_pred)
        return self.find_history_item(pred, self.telemetry_history if history is None else history, start, timeout)

    def await_telemetry_sequence(self, channels: Any, history: Optional[History] = None, start: Start = "NOW", timeout: float = 5) -> List[ChData]:
        preds = [self.get_telemetry_pred(channel) for channel in channels]
        return self.find_history_sequence(preds, self.telemetry_history if history is None else history, start, timeout)

    def await_telemetry_count(self, count: Union[int, Predicate], channels: Any = None, history: Optional[History] = None, start: Start = "NOW", timeout: float = 5) -> List[ChData]:
        search = self.__any_of(channels, self.get_telemetry_pred)
        return self.find_history_count(count, self.telemetry_history if history is None else history, search, start, timeout)

    def wait_for_dataflow(self, count: Union[int, Predicate] = 1, channels: Any = None, start: Start = None, timeout: float = 120) -> None:
        """Assert that telemetry flows: at least one update arrives within `timeout`, not before the flight time `start`
        if given. The wait ends early once `count` updates came; fewer than `count` is not a failure, as with the Python GDS."""
        history = self.get_telemetry_subhistory()
        try:
            found = self.await_telemetry_count(count, channels, history, start, timeout)
        finally:
            self.remove_telemetry_subhistory(history)
        if not found:
            message = f"Failed to detect any data flow for {timeout} s."
            self.__log(message)
            raise AssertionError(message)

    def assert_telemetry(self, channel: Any, value: Any = None, time_pred: Optional[Predicate] = None, history: Optional[History] = None, start: Start = None, timeout: float = 0) -> Optional[ChData]:
        pred = self.get_telemetry_pred(channel, value, time_pred)
        result = self.await_telemetry(channel, value, time_pred, history, start, timeout)
        searched = self.telemetry_history if history is None else history
        self.__assert_pred("Telemetry received", pred, result, "checks if item search found a correct update",
                           missing=lambda: self.__missing("channel", channel, pred, searched, start, timeout))
        return result

    def assert_telemetry_sequence(self, channels: Any, history: Optional[History] = None, start: Start = None, timeout: float = 0) -> List[ChData]:
        results = self.await_telemetry_sequence(channels, history, start, timeout)
        missing = lambda: self.__sequence_missing([self.get_telemetry_pred(channel) for channel in channels], results, self._dictionaries.channel_id)  # noqa: E731
        self.__assert_pred("Telemetry sequence", predicates.equal_to(len(channels)), len(results), "checks if sequence search found every update", missing=missing)
        return results

    def assert_telemetry_count(self, count: Union[int, Predicate], channels: Any = None, history: Optional[History] = None, start: Start = None, timeout: float = 0) -> List[ChData]:
        results = self.await_telemetry_count(count, channels, history, start, timeout)
        self.__assert_pred("Telemetry count", self.__count_pred(count), len(results), "checks if count search found a correct amount of updates")
        return results

    # Events.

    def get_event_pred(self, event: Any = None, args: Any = None, severity: Any = None, time_pred: Optional[Predicate] = None) -> predicates.event_predicate:
        predicates.refuse_python_gds_enums(event, args, severity, time_pred)
        if isinstance(event, predicates.event_predicate):
            return event
        if not predicates.is_predicate(event) and event is not None:
            event = self.__id_pred(self.translate_event_name(event, force_component=False))
        if not predicates.is_predicate(args) and args is not None:
            args = predicates.args_predicate(args)
        if not predicates.is_predicate(severity) and severity is not None:
            if not isinstance(severity, EventSeverity):
                raise TypeError(f"Given severity was not a valid Severity Enum Value: {severity} ({type(severity)})")
            severity = predicates.equal_to(severity)
        return predicates.event_predicate(event, args, severity, time_pred)

    def await_event(self, event: Any, args: Optional[Sequence[Any]] = None, severity: Any = None, time_pred: Optional[Predicate] = None, history: Optional[History] = None, start: Start = "NOW", timeout: float = 5) -> Optional[EventData]:
        pred = self.get_event_pred(event, args, severity, time_pred)
        return self.find_history_item(pred, self.event_history if history is None else history, start, timeout)

    def await_event_sequence(self, events: Any, history: Optional[History] = None, start: Start = "NOW", timeout: float = 5) -> List[EventData]:
        preds = [self.get_event_pred(event) for event in events]
        return self.find_history_sequence(preds, self.event_history if history is None else history, start, timeout)

    def await_event_count(self, count: Union[int, Predicate], events: Any = None, history: Optional[History] = None, start: Start = "NOW", timeout: float = 5) -> List[EventData]:
        search = self.__any_of(events, self.get_event_pred)
        return self.find_history_count(count, self.event_history if history is None else history, search, start, timeout)

    def assert_event(self, event: Any, args: Optional[Sequence[Any]] = None, severity: Any = None, time_pred: Optional[Predicate] = None, history: Optional[History] = None, start: Start = None, timeout: float = 0) -> Optional[EventData]:
        pred = self.get_event_pred(event, args, severity, time_pred)
        result = self.await_event(event, args, severity, time_pred, history, start, timeout)
        searched = self.event_history if history is None else history
        self.__assert_pred("Event received", pred, result, "checks if item search found a correct event",
                           missing=lambda: self.__missing("event", event, pred, searched, start, timeout))
        return result

    def assert_event_sequence(self, events: Any, history: Optional[History] = None, start: Start = None, timeout: float = 0) -> List[EventData]:
        results = self.await_event_sequence(events, history, start, timeout)
        missing = lambda: self.__sequence_missing([self.get_event_pred(event) for event in events], results, self._dictionaries.event_id)  # noqa: E731
        self.__assert_pred("Event sequence", predicates.equal_to(len(events)), len(results), "checks if sequence search found every event", missing=missing)
        return results

    def assert_event_count(self, count: Union[int, Predicate], events: Any = None, history: Optional[History] = None, start: Start = None, timeout: float = 0) -> List[EventData]:
        results = self.await_event_count(count, events, history, start, timeout)
        self.__assert_pred("Event count", self.__count_pred(count), len(results), "checks if count search found a correct amount of events")
        return results

    # Deployment configuration: the JSON file of `--deployment-config`, as in the F Prime API.

    def get_deployment(self) -> Optional[str]:
        return self.client.dictionary().get("metadata", {}).get("deploymentName")

    def get_config_file_path(self) -> Optional[Path]:
        return self.deployment_config if self.deployment_config else None

    def load_config_file(self) -> Optional[Dict[Any, Any]]:
        path = self.get_config_file_path()
        if path is None:
            return None
        try:
            with open(path, "r", encoding="utf-8") as file:
                return json.load(file)
        except FileNotFoundError:
            self.__log(f"Error: File not found at path {path}")
        except json.JSONDecodeError as error:
            self.__log(f"Error: {path} is not JSON: {error}")
        return None

    def get_mnemonic(self, comp: Optional[str] = None, name: Optional[str] = None) -> str:
        mnemonic = (self.load_config_file() or {}).get(comp)
        if mnemonic is None:
            if self.get_config_file_path() is not None:
                self.__log(f"Error: {comp} not found")
            mnemonic = comp
        return f"{mnemonic}.{name}" if name else f"{mnemonic}"

    def get_prm_db_path(self) -> Optional[str]:
        path = (self.load_config_file() or {}).get("Svc.PrmDb.filename")
        if path is None:
            return None
        if not path.startswith("/"):
            self.__log(f"Error: {path} did not start with a forward slash")
            return None
        return path

    # Files: queued for uplink through the files plugin of `fprime-gk`.

    def uplink_file(self, file_path: Path, destination: Optional[str] = None, packets: Optional[Sequence[int]] = None) -> Dict[str, Any]:
        """Put the file on the uplink queue; `packets` (fault injection of the Python GDS) is not supported."""
        if packets is not None:
            raise NotImplementedError("fprime-gk sends every packet of a file; a packet selection is not supported")
        entry = self.client.upload(file_path, destination)
        self.__log(f"Queued {file_path} for uplink to {destination}")
        return entry

    def uplink_file_and_await_completion(self, file_path: Path, destination: Optional[str] = None, timeout: float = 10, packets: Optional[Sequence[int]] = None) -> bool:
        """Queue the file and wait for the end of its own uplink: `True` when it is `finished` (the flight software
        confirmed the file), `False` when it ended otherwise (`failed`, `sent` without a receipt, canceled) or did
        not end in time. The test log says which."""
        start = self.client.cursor()
        return self.__await_uplink(self.uplink_file(file_path, destination, packets), start, timeout)

    def uplink_sequence(self, sequence_path: Path, destination: Optional[str] = None) -> Dict[str, Any]:
        """Compile the sequence with `fprime-gk seqgen` (`$FPRIME_GK` or `fprime-gk` on the path) and queue the binary file."""
        directory = tempfile.mkdtemp(prefix="groundkit-sequence-")
        self._sequence_tempdirs.append(directory)
        binary = os.path.join(directory, os.path.splitext(os.path.basename(str(sequence_path)))[0] + ".bin")
        command = [os.environ.get("FPRIME_GK", "fprime-gk"), "seqgen", str(sequence_path), binary,
                   "--dictionary", str(self._dictionaries.dictionary_path)]
        result = subprocess.run(command, capture_output=True, text=True, check=False)
        if result.returncode != 0:
            message = f"Failed to generate sequence binary from {sequence_path}: {(result.stderr or result.stdout).strip()}"
            self.__log(message)
            raise RuntimeError(message)
        return self.uplink_file(binary, destination)

    def uplink_sequence_and_await_completion(self, sequence_path: Path, destination: Optional[str] = None, timeout: float = 10) -> bool:
        """`uplink_sequence`, then the wait of `uplink_file_and_await_completion`."""
        start = self.client.cursor()
        return self.__await_uplink(self.uplink_sequence(sequence_path, destination), start, timeout)

    def __await_uplink(self, entry, start, timeout):
        """Whether the uplink `entry`, queued after the record `start`, is `finished` within `timeout`."""
        def ended(record):
            return record.get("entity") == entry["id"] and record["body"]["state"] not in ("queued", "transferring")

        found = self.__await_record("fprime.file.uplink", ended, timeout, after=start)
        if found is None:
            self.__log(f"Uplink of {entry['name']} did not end in {timeout} s")
            return False
        state, reason = found["body"]["state"], found["body"].get("reason")
        self.__log(f"Uplink of {entry['name']} {state}" + (f": {reason}" if reason else ""))
        if state != "finished":
            return False
        # The reader may be behind the end of the uplink: the test finds the receipt in its history all the same.
        receipts = [int(record["seq"]) for record in self.client.records("fprime.event", after_seq=start)
                    if int(record["seq"]) < int(found["seq"]) and record["body"]["name"].endswith("." + _receipt(entry))]
        if receipts:
            self.find_history_item(lambda event: event.seq == receipts[-1], self.event_history, timeout=5)
        return True

    # Downlinked files and data products: what the files and data-products plugins of `fprime-gk` stored.

    def await_file_downlink(self, name: str, timeout: float = 10) -> Optional[bytes]:
        """Wait for the downlink of the file `name` (its name on the ground) to end.

        Returns the content of the file, or `None` when the downlink failed or did not
        end in time. Downlinks that ended before this test case started do not count, nor does
        one an earlier call of this test case returned for: a second downlink of the same name
        is waited for, and its content returned (the GDS stores it as `<name>.1`).
        """
        transfers = set()

        def ended(record):
            # A transfer starts under `name`; the GDS replaces no file, and ends a second one as `<name>.1`.
            body, transfer = record["body"], record.get("entity")
            if body["name"] == name and transfer is not None:
                transfers.add(transfer)
            return (body["name"] == name or transfer in transfers) and body["state"] not in ("queued", "transferring")

        found = self.__await_record("fprime.file.downlink", ended, timeout, after=self._downlinks.get(name))
        if found is not None:
            self._downlinks[name] = int(found["seq"])
        if found is None or found["body"]["state"] != "finished":
            self.__log(f"Downlink of {name} " + ("did not end" if found is None else f"{found['body']['state']}: {found['body']['reason']}"))
            return None
        self.__log(f"Downlink of {name} finished: {found['body']['size']} bytes")
        return self.client.download(found["body"]["name"])

    def await_data_product(self, name: Optional[str] = None, timeout: float = 10) -> Optional[Dict[str, Any]]:
        """Wait for the GDS to index a data product file (any, or the one called `name`).

        Returns `{"product", "decoded", "error"}` as `Client.data_product`, with the numbers of the
        records as `int` and `float`, or `None` when none appeared in time. The GDS indexes the
        directory given by its data-products plugin option; products indexed before this test case
        started do not count.
        """
        indexed = self.__await_record("fprime.data_product", lambda record: name is None or record["body"]["name"] == name, timeout)
        indexed = None if indexed is None else indexed["body"]
        if indexed is None:
            self.__log(f"No data product {name or ''} was indexed within {timeout} s.")
            return None
        self.__log(f"Data product indexed: {indexed['name']} ({indexed['hash']})")
        return self._dictionaries.exact_product(self.client.data_product(indexed["hash"]))

    def __await_record(self, kind, matches, timeout, after=None):
        """The first record of `kind` stored since the test case started, and after the record `after`, that `matches`, or `None`."""
        after, deadline = max(self._case_seq, after or 0), time.monotonic() + timeout
        while True:
            for record in self.client.records(kind, after_seq=after):
                after = int(record["seq"])
                if matches(record):
                    return record
            if time.monotonic() >= deadline:
                return None
            time.sleep(0.1)

    # Searches.

    @staticmethod
    def __count_pred(count):
        return count if predicates.is_predicate(count) else predicates.equal_to(count)

    @staticmethod
    def __any_of(items, to_pred):
        if items is None:
            return None
        if isinstance(items, list):
            return predicates.satisfies_any([to_pred(item) for item in items])
        return to_pred(items)

    def __search(self, name, history, start, timeout, accept, result):
        """Feed `accept` the history from `start`, then new arrivals, until it returns True or time runs out."""
        with self._changed:
            self._alive()
            current = [] if start == self.NOW else history._from(start)
            seen = len(history.arrivals)
        if accept(current, True):
            return result()
        if timeout:
            self.__log(f"{name} now awaiting for at most {timeout} s.")
            deadline = time.monotonic() + timeout
            while True:
                with self._changed:
                    self._alive()
                    remaining = deadline - time.monotonic()
                    if len(history.arrivals) <= seen and remaining > 0:
                        self._changed.wait(remaining)
                    new = history.arrivals[seen:]
                    seen += len(new)
                if new and accept(new, False):
                    return result()
                if not new and time.monotonic() >= deadline:
                    break
            self.__log(f"{name} timed out and ended unsuccessfully.")
        else:
            self.__log(f"{name} ended unsuccessfully.")
        return result()

    def find_history_item(self, search_pred: Optional[Predicate], history: Optional[History], start: Start = None, timeout: float = 0) -> Any:
        """The first item satisfying the predicate, or `None`."""
        predicates.refuse_python_gds_enums(search_pred, start)
        found = []
        self.__log(f"Beginning an item search for an item that satisfies:\n    {search_pred}")

        def accept(items, _first):
            for item in items:
                if search_pred(item):
                    self.__log(f"History search found the specified item: {item}")
                    found.append(item)
                    return True
            return False

        return self.__search("Item search", history, start, timeout, accept, lambda: found[0] if found else None)

    def find_history_sequence(self, seq_preds: Sequence[Predicate], history: Optional[History], start: Start = None, timeout: float = 0) -> List[Any]:
        """The items satisfying the predicates in the order of the history, other items allowed in between."""
        predicates.refuse_python_gds_enums(list(seq_preds), start)
        found, waiting, searched = [], list(seq_preds), []
        self.__log(f"Beginning a sequence search of {len(waiting)} items.")

        def accept(items, _first):
            if history.by_time:
                items = sorted(history._arrived_from(start, items), key=History.time_key)
                if items and searched and History.time_key(items[0]) < History.time_key(searched[-1]):
                    # An item of an earlier flight time arrived late: search again, in the order of the history.
                    items = sorted(searched + items, key=History.time_key)
                    searched.clear()
                    found.clear()
                    waiting[:] = seq_preds
            for item in items:
                if not waiting:
                    break
                searched.append(item)
                if waiting[0](item):
                    self.__log(f"Sequence search found the next item: {item}")
                    found.append(item)
                    waiting.pop(0)
            return not waiting

        return self.__search("Sequence search", history, start, timeout, accept, lambda: found)

    def find_history_count(self, count: Union[int, Predicate], history: Optional[History], search_pred: Optional[Predicate] = None, start: Start = None, timeout: float = 0) -> List[Any]:
        """The items satisfying the predicate, once their number satisfies `count`."""
        predicates.refuse_python_gds_enums(search_pred, start)
        count_pred = self.__count_pred(count)
        search_pred = search_pred or predicates.always_true()
        found = []
        self.__log(f"Beginning a count search for an amount of items ({count_pred}).")

        def accept(items, first):
            for item in history._arrived_from(start, items):
                if search_pred(item):
                    self.__log(f"Count search counted another item: {item}")
                    found.append(item)
                    if not first and count_pred(len(found)):
                        return True
            return count_pred(len(found))

        return self.__search("Count search", history, start, timeout, accept, lambda: found)
