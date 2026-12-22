"""`TestApi` and the pytest plugin against the fake GDS of `fake_gds.py`."""
import json
import math
import os
import subprocess
import sys
import tempfile
import threading
import time
from enum import Enum
from pathlib import Path

import pytest

import fake_gds
from fprime_groundkit import ChData, EventSeverity, TestApi, predicates

PYTHON_DIR = Path(__file__).resolve().parents[2]


def completes(gds, events=()):
    """Make the fake answer each command as the command dispatcher does, with `events` in between."""

    def on_command(name, _args):
        opcode = gds.event("a.cmdDisp.OpCodeDispatched", {"opcode": 0x10 if name.endswith("NO_OP") else 0x11, "port": 1})
        for event, args in events:
            gds.event(event, args)
        gds.event("a.cmdDisp.OpCodeCompleted", {"opcode": opcode["body"]["args"]["opcode"]})

    gds.on_command = on_command


def log_text(api):
    return next(Path(api.logpath).glob("test-*.log")).read_text()


def later(api, action, *args):
    """Run `action` once the next search of `api` waits for new items, which its log says."""
    def waits():
        return log_text(api).count("now awaiting")

    def run(before):
        while waits() == before:
            time.sleep(0.01)
        action(*args)

    threading.Thread(target=run, args=(waits(),), daemon=True).start()


def test_64_bit_integers_are_numbers(gds, api):
    """The API writes 64-bit integers as text; a test compares them as the numbers they are, as with the Python GDS."""
    gds.event("a.b.Stored", {"size": "18446744073709551615", "name": "12"})
    gds.channel("a.b.Usage", {"name": "34", "sizes": ["1", "2"], "pair": ["3", "4"]})
    event = api.assert_event("a.b.Stored", [predicates.greater_than(2**63), "12"], timeout=5)
    assert event.get_args() == [2**64 - 1, "12"]
    assert api.assert_telemetry("a.b.Usage", timeout=5).get_val() == {"name": "34", "sizes": [1, 2], "pair": [3, 4]}


def test_non_finite_floats_are_numbers(gds, api):
    """The API writes them as text; a comparison with that text holds for no number, so a negated one would pass."""
    gds.channel("a.b.Ratio", "Infinity")
    gds.event("a.b.Ratios", {"ratios": ["-Infinity", "NaN", 1.5], "name": "Infinity"})
    assert api.assert_telemetry("a.b.Ratio", predicates.greater_than(100.0), timeout=5).get_val() == math.inf
    with pytest.raises(AssertionError):
        api.assert_telemetry("a.b.Ratio", predicates.not_equal_to(math.inf))
    ratios, name = api.assert_event("a.b.Ratios", timeout=5).get_args()
    assert (ratios[0], math.isnan(ratios[1]), ratios[2], name) == (-math.inf, True, 1.5, "Infinity")


def test_arguments_by_name_are_sent_by_name(gds, api):
    """As `Client.send_command` sends them: the list of a dict is its keys, the names of the parameters."""
    received = []
    gds.on_command = lambda name, args: received.append(args)
    api.send_command("a.b.RUN", {"arg1": "hello"})
    assert received == [{"arg1": "hello"}]


def test_a_boolean_argument_of_an_event_is_sent_back_as_the_boolean(gds, api):
    """As a number or a text is: the argument of an event is a value a command takes."""
    received = []
    gds.on_command = lambda name, args: received.append(args)
    gds.event("a.b.Done", {"on": True, "off": False})
    on, off = api.await_event("a.b.Done", start=0, timeout=5).get_args()
    api.send_command("a.b.RUN", [on, {"member": off}])
    assert received == [[True, {"member": False}]] and received[0][0] is True


def test_the_arguments_of_a_sent_command_are_numbers(gds, api):
    usage = {"name": "34", "sizes": ["1", "2"], "pair": ["3", "18446744073709551615"]}
    gds.publish("fprime.command", "a.b.STORE", {"args": {"usage": usage, "ratio": "-Infinity"}})
    history = api.get_command_test_history()
    assert api.find_history_item(predicates.always_true(), history, timeout=5) is not None
    assert history[0].get_args() == [{"name": "34", "sizes": [1, 2], "pair": [3, 2**64 - 1]}, -math.inf]


def test_a_float_argument_that_is_not_finite_is_sent_as_the_text_of_the_api(gds, api):
    received = []
    gds.on_command = lambda name, args: received.append(args)
    api.send_command("a.b.RUN", [math.nan, math.inf, [-math.inf, 1.5], {"ratio": math.nan}])
    api.client.send_command("a.b.RUN", {"ratio": -math.inf})
    assert received == [["NaN", "Infinity", ["-Infinity", 1.5], {"ratio": "NaN"}], {"ratio": "-Infinity"}]


def test_send_and_assert_command_checks_dispatch_events_and_completion(gds, api):
    completes(gds, [("a.b.Done", {"code": 3})])
    results = api.send_and_assert_command("a.b.RUN", [1], max_delay=5, events=[api.get_event_pred("Done", [3])])
    assert [item.get_name().rsplit(".", 1)[-1] for item in results] == ["OpCodeDispatched", "Done", "OpCodeCompleted"]
    sent = api.get_command_test_history().retrieve()
    assert [(item.get_name(), item.get_args()) for item in sent] == [("a.b.RUN", [1])]
    with pytest.raises(AssertionError, match="should be < 1"):
        api.send_and_assert_command("a.b.RUN", max_delay=1)
    with pytest.raises(KeyError, match="NOPE, wasn't in the dictionary"):
        api.send_command("a.b.NOPE")


def test_send_and_assert_command_fails_without_completion(gds, api):
    gds.on_command = lambda name, args: gds.event("a.cmdDisp.OpCodeDispatched", {"opcode": 0x11, "port": 1})
    with pytest.raises(AssertionError):
        api.send_and_assert_command("a.b.RUN", timeout=0.3)
    assert "Sequence search timed out" in log_text(api)


def test_a_failed_sequence_names_what_was_searched_and_what_was_found(gds, api):
    """Before the text of the predicate, kept as it was: the names in the order searched, the ones found, the first missing."""
    def lines(failed):  # as pytest gives the message of an assertion of a plugin: its lines indented, `assert False` last
        return [line.strip() for line in str(failed.value).splitlines()]

    gds.on_command = lambda name, args: (gds.event("a.cmdDisp.OpCodeDispatched", {"opcode": 0x11, "port": 1}),
                                         gds.channel("a.b.Count", 5))
    with pytest.raises(AssertionError, match=r"\n\s*F\(1\), where F\(x\) evaluates\n\s*x == 3\n") as failed:
        api.send_and_assert_command("a.b.RUN", timeout=0.3, events=[api.get_event_pred("Done", [3])])
    assert lines(failed)[:3] == [
        "searched, in order: a.cmdDisp.OpCodeDispatched, a.b.Done, a.cmdDisp.OpCodeCompleted",
        "found: a.cmdDisp.OpCodeDispatched",
        f"not found: a.b.Done ({api.get_event_pred('Done', [3])})",
    ], str(failed.value)
    assert "found: a.cmdDisp.OpCodeDispatched\nnot found: a.b.Done" in log_text(api), "the test log says it too"
    # Nothing found; a search for one of several, and one that names no identifier, are given by their text.
    several = api.get_event_pred(predicates.is_a_member_of([0x101, 0x21]))
    by_severity = api.get_event_pred(severity=EventSeverity.WARNING_HI)
    with pytest.raises(AssertionError) as failed:
        api.assert_event_sequence([several, by_severity], start="NOW")
    assert lines(failed)[:3] == [
        f"searched, in order: a.b.Done or a.cmdDisp.OpCodeCompleted, {by_severity}",
        "found: nothing",
        f"not found: a.b.Done or a.cmdDisp.OpCodeCompleted ({several})",
    ], str(failed.value)
    # Channels as events.
    api.assert_telemetry("a.b.Count", timeout=5)
    with pytest.raises(AssertionError) as failed:
        api.assert_telemetry_sequence(["Count", "Mode"])
    assert lines(failed)[:2] == ["searched, in order: a.b.Count, a.b.Mode", "found: a.b.Count"], str(failed.value)
    assert lines(failed)[2].startswith("not found: a.b.Mode (True IFF: x is a ChData object")


def test_send_and_assert_command_leaves_a_late_completion_to_the_earlier_send(gds, api):
    """The events name the opcode only: those of a send that was not answered yet are not those of the next."""
    ended = lambda name, opcode=0x11: gds.event(f"a.cmdDisp.{name}", {"opcode": opcode, **({"port": 1} if name == "OpCodeDispatched" else {})})
    api.send_command("a.b.RUN", [1])  # held on the way: nothing of it yet

    def both(name, _args):
        # What was held comes now: the first send completed, this one failed.
        for event in ("OpCodeDispatched", "OpCodeCompleted", "OpCodeDispatched", "OpCodeError"):
            ended(event)

    gds.on_command = both
    with pytest.raises(AssertionError):
        api.send_and_assert_command("a.b.RUN", [2], timeout=0.3)
    # Both are answered now: the next one is alone, and so is a send of another command.
    completes(gds)
    assert len(api.send_and_assert_command("a.b.RUN", [3])) == 2
    # Two that wait, the first one dispatched already: this send has the second dispatch and the third outcome.
    gds.on_command = lambda name, args: None
    api.send_command("a.b.RUN", [4])
    ended("OpCodeDispatched")
    api.send_command("a.b.RUN", [5])
    last = []

    def all_three(name, _args):
        ended("OpCodeCompleted")
        ended("OpCodeDispatched")
        ended("OpCodeDispatched")
        ended("OpCodeCompleted", 0x10)
        ended("OpCodeError")
        last.append(ended("OpCodeCompleted"))

    gds.on_command = all_three
    results = api.send_and_assert_command("a.b.RUN", [6])
    assert [item.seq for item in results] == [int(last[0]["seq"]) - 3, int(last[0]["seq"])]
    completes(gds)
    assert len(api.send_and_assert_command("a.cmdDisp.CMD_NO_OP")) == 2
    assert len(api.send_and_assert_command("a.b.RUN")) == 2


def test_an_answer_numbered_before_its_send_is_the_one_of_that_send(gds, api):
    """The GDS numbers a send once it is written to the link: a flight side that answers at once is numbered first."""
    ended = lambda name: gds.event(f"a.cmdDisp.{name}", {"opcode": 0x11, **({"port": 1} if name == "OpCodeDispatched" else {})})

    def at_once(_name, _args):
        ended("OpCodeDispatched")
        gds.event("a.b.Done", {"code": 3})
        ended("OpCodeCompleted")

    gds.before_command = at_once
    assert len(api.send_and_assert_command("a.b.RUN", [1])) == 2
    assert api.send_and_await_event("a.b.RUN", [2], "a.b.Done", timeout=1) is not None
    assert len(api.send_and_assert_event("a.b.RUN", [3], ["a.cmdDisp.OpCodeDispatched", "a.b.Done"], timeout=1)) == 2
    # With an earlier send that waits, the first answers after the send was asked are still the earlier one's.
    gds.before_command = lambda name, args: None
    api.send_command("a.b.RUN", [4])

    def both(_name, _args):
        for name in ("OpCodeDispatched", "OpCodeCompleted", "OpCodeDispatched", "OpCodeError"):
            ended(name)

    gds.before_command = both
    with pytest.raises(AssertionError):
        api.send_and_assert_command("a.b.RUN", [5], timeout=0.3)


def test_what_was_recorded_before_the_send_was_asked_is_not_its_answer(gds, api):
    """The reader of the records can be behind: an event that the GDS numbered before the send was asked and
    that reaches the test after it is not of this send."""
    ended = lambda name: gds.event(f"a.cmdDisp.{name}", {"opcode": 0x11, **({"port": 1} if name == "OpCodeDispatched" else {})})
    gds.held = []
    gds.publish("fprime.command", "a.b.RUN", {"args": {}, "client": "another"})
    ended("OpCodeDispatched")
    gds.event("a.b.Done", {"code": 3})
    ended("OpCodeCompleted")

    def fails(_name, _args):
        ended("OpCodeDispatched")
        ended("OpCodeError")

    gds.on_command, gds.after_records = fails, gds.release
    with pytest.raises(AssertionError):
        api.send_and_assert_command("a.b.RUN", [1], timeout=1)
    gds.on_command = lambda name, args: None
    for search in (api.send_and_await_event, api.send_and_assert_event):
        gds.held = []
        gds.event("a.b.Done", {"code": 3})
        gds.after_records = gds.release
        try:
            assert search("a.b.RUN", [1], "a.b.Done", timeout=0.3) is None
        except AssertionError:
            assert search == api.send_and_assert_event
        assert gds.held is None


def test_outcomes_answer_the_sends_in_order():
    from fprime_groundkit.test_api import _unanswered

    second, hour = 1_000_000, 3_600_000_000
    assert _unanswered([], [(1, 0)]) == 0
    assert _unanswered([(1, 0), (2, second), (3, 2 * second)], []) == 3
    assert _unanswered([(1, 0), (2, second), (3, 2 * second)], [(4, hour), (5, hour)]) == 1
    # An answer with no send to answer is not kept for a later one, unless that one is recorded just after it.
    assert _unanswered([(1, 0), (5, hour)], [(2, second), (3, 2 * second), (4, 3 * second)]) == 1
    assert _unanswered([(3, second)], [(1, 0), (2, 0)]) == 0
    assert _unanswered([(2, 1), (4, 3)], [(1, 0), (3, 2)]) == 0
    assert _unanswered([(2, None)], [(1, None)]) == 1


def test_send_and_await_event_and_telemetry(gds, api):
    gds.on_command = lambda name, args: (gds.channel("a.b.Count", 5), gds.event("a.b.Done", {"code": 1}))
    assert api.send_and_await_event("a.b.RUN", events="a.b.Done").get_args() == [1]
    assert api.send_and_assert_telemetry("a.b.RUN", channels="a.b.Count").get_val() == 5
    assert [item.get_val() for item in api.send_and_await_telemetry("a.b.RUN", channels=["Count"])] == [5]
    assert api.send_and_assert_event("a.b.RUN", events=["Done"])[0].get_severity() == EventSeverity.ACTIVITY_HI


def test_a_failed_assertion_names_what_was_asked_and_shows_what_arrived(gds, api):
    """Before the predicate, which has the identifier as a number and `F(None)`: the name, and the items of
    that name that did arrive, where the wrong argument or value is read."""
    def said(failed, lines):
        # pytest indents the lines after the first.
        return [line.strip() for line in str(failed.value).split("\n", lines)]

    gds.event("a.b.Done", {"code": 1})
    gds.event("a.b.Done", {"code": 2})
    gds.channel("a.b.Count", 5)
    api.assert_event("a.b.Done", args=[2], timeout=5)
    api.assert_telemetry("a.b.Count", 5, timeout=5)
    for asked in ("a.b.Done", 0x101):
        with pytest.raises(AssertionError) as failed:
            api.assert_event(asked, args=[7])
        first, one, two, predicate = said(failed, 3)
        assert first == "no event a.b.Done satisfied the assertion in 0 s of waiting; 2 arrived, the last:"
        assert "Done 1" in one and "Done 2" in two and predicate.startswith("F(None), where F(x) evaluates"), str(failed.value)
    with pytest.raises(AssertionError) as failed:
        api.assert_telemetry("a.b.Count", predicates.greater_than(5))
    first, sample, predicate = said(failed, 2)
    assert first == "no channel a.b.Count satisfied the assertion in 0 s of waiting; 1 arrived, the last:"
    assert sample.rstrip().endswith("5") and predicate.startswith("F(None)"), str(failed.value)
    with pytest.raises(AssertionError) as failed:
        api.assert_event("a.b.Stored")
    first, predicate = said(failed, 1)
    assert first == "no event a.b.Stored arrived in 0 s of waiting; the search starts when TestApi is made"
    assert predicate.startswith("F(None)") and first in log_text(api), str(failed.value)


def test_await_event_waits_for_new_events_and_assert_event_searches_the_history(gds, api):
    gds.event("a.b.Done", {"code": 1})
    api.assert_event("a.b.Done", timeout=2)
    assert api.await_event("a.b.Done", timeout=0.3) is None, "await starts from now"
    later(api, gds.event, "a.b.Done", {"code": 2}, "WARNING_HI")
    found = api.await_event("Done", args=[predicates.greater_than(1)], severity=EventSeverity.WARNING_HI, timeout=5)
    assert found.get_args() == [2]
    assert api.assert_event(0x101, args=[1]).get_args() == [1]
    with pytest.raises(AssertionError):
        api.assert_event("a.b.Done", args=[7])
    with pytest.raises(TypeError, match="not a valid Severity"):
        api.await_event("a.b.Done", severity="WARNING_HI")


def test_event_sequence_and_count(gds, api):
    for code in (1, 2, 3):
        gds.event("a.b.Done", {"code": code})
    api.assert_event_count(3, "a.b.Done", timeout=2)
    first, last = api.get_event_pred("Done", [1]), api.get_event_pred("Done", [3])
    assert [item.get_args() for item in api.assert_event_sequence([first, last])] == [[1], [3]]
    with pytest.raises(AssertionError):
        api.assert_event_sequence([last, first])
    with pytest.raises(AssertionError):
        api.assert_event_count(predicates.greater_than(3), "a.b.Done")
    later(api, gds.event, "a.b.Done", {"code": 4})
    assert len(api.await_event_count(1, timeout=5)) == 1


def test_telemetry_awaits_and_asserts(gds, api):
    gds.channel("a.b.Count", 1)
    gds.channel("a.b.Mode", "IDLE")
    api.assert_telemetry("a.b.Mode", value="IDLE", timeout=2)
    api.assert_telemetry_count(2)
    api.assert_telemetry_sequence(["Count", "Mode"])
    with pytest.raises(AssertionError):
        api.assert_telemetry("a.b.Count", value=predicates.greater_than(1))
    later(api, gds.channel, "a.b.Count", 2)
    late = api.await_telemetry("a.b.Count", time_pred=predicates.greater_than(api.get_latest_time()), timeout=5)
    assert late.get_val() == 2
    assert len(api.await_telemetry_count(2, "a.b.Count", start=0, timeout=1)) == 2
    assert api.await_telemetry_sequence(["Mode", "Mode"], start=0, timeout=0.2) == api.telemetry_history.retrieve()[1:2]
    with pytest.raises(KeyError, match="Nothing, wasn't in the dictionary"):
        api.await_telemetry("Nothing")


def test_an_awaited_sequence_is_in_flight_time_order(gds, api):
    """`Svc::TlmChan` sends the channels of a cycle in no order of time: an await answers as the history does."""
    history = api.get_telemetry_subhistory()
    for order, start in ((["Count", "Mode"], 0), (["Mode", "Count"], api.NOW)):
        history.clear()

        def publish():
            gds.channel("a.b.Mode", "IDLE", seconds=80)
            gds.channel("a.b.Count", 1, seconds=70)

        later(api, publish)
        found = api.await_telemetry_sequence(order, history, start, timeout=0.5)
        assert len(found) == (2 if order[0] == "Count" else 1)
        api.await_telemetry_count(2, None, history, start=0, timeout=5)
        assert found == api.await_telemetry_sequence(order, history, start=0, timeout=0)


def test_an_awaited_sequence_has_nothing_before_its_start_time(gds, api):
    gds.channel("a.b.Count", 1, seconds=80)
    start = api.await_telemetry("a.b.Count", start=0, timeout=5).get_time()
    later(api, gds.channel, "a.b.Mode", "IDLE", 70)
    assert len(api.await_telemetry_sequence(["Mode", "Count"], start=start, timeout=0.5)) == 0
    assert api.telemetry_history.size() == 2


def test_an_awaited_count_has_nothing_before_its_start_time(gds, api):
    gds.channel("a.b.Count", 1, seconds=80)
    start = api.await_telemetry("a.b.Count", start=0, timeout=5).get_time()
    later(api, gds.channel, "a.b.Count", 2, 70)
    assert [item.get_val() for item in api.await_telemetry_count(2, "a.b.Count", start=start, timeout=0.5)] == [1]
    assert api.telemetry_history.size() == 2
    later(api, gds.channel, "a.b.Count", 3, 90)
    assert [item.get_val() for item in api.await_telemetry_count(2, "a.b.Count", start=start, timeout=5)] == [1, 3]


def test_dataflow_is_seen_after_the_flight_time_went_back(gds, api):
    gds.channel("a.b.Count", 1, seconds=80)
    api.assert_telemetry_count(1, timeout=5)
    later(api, gds.channel, "a.b.Count", 2, 5)
    api.wait_for_dataflow(timeout=5)


def test_a_subhistory_filter_that_raises_keeps_the_item_for_the_other_histories(gds, api):
    first = api.get_telemetry_subhistory(lambda item: item.get_val() > 5)  # raises for a value that is text
    second = api.get_telemetry_subhistory()
    gds.channel("a.b.Mode", "RUNNING")
    gds.channel("a.b.Count", 9)
    api.await_telemetry("a.b.Count", history=second, timeout=5)
    assert [item.get_val() for item in second.retrieve()] == ["RUNNING", 9]
    assert [item.get_val() for item in first.retrieve()] == [9]
    assert log_text(api).count("the filter of a subhistory raised TypeError") == 1


def test_a_gds_that_does_not_answer_is_tried_again_for_the_time_of_the_api(gds, api, monkeypatch):
    """A GDS that is started again takes longer than 20 attempts 0.1 s apart, which was all it was given."""
    stream, refused, down = api.client.stream, [], threading.Event()

    def stream_of_a_gds_that_may_be_down(*args, **kwargs):
        if down.is_set():
            refused.append(args)
            raise ConnectionRefusedError("Connection refused")
        return stream(*args, **kwargs)

    monkeypatch.setattr(api.client, "stream", stream_of_a_gds_that_may_be_down)
    while not gds.sockets:  # the stream of the API is open
        time.sleep(0.01)
    down.set()
    gds.cut()
    while len(refused) < 25 and api._reader.is_alive():
        time.sleep(0.01)
    down.clear()
    gds.event("a.b.Done", {"code": 1})
    assert api.await_event("a.b.Done", timeout=5) is not None
    # Past its time the searches say that the stream is lost.
    api.RECONNECT_SECONDS = 0
    down.set()
    gds.cut()
    with pytest.raises(ConnectionError, match="record stream of .* lost: "):
        api.await_event("a.b.Stored", timeout=5)


def test_an_api_set_up_again_after_teardown_reads_records(gds):
    api = TestApi(gds.url)
    api.setup()
    api.teardown()
    with pytest.raises(RuntimeError, match="teardown"):  # not `None` after the time of the search
        api.await_event("a.b.Done", timeout=0.1)
    with api:
        gds.event("a.b.Done", {"code": 1})
        assert api.await_event("a.b.Done", timeout=5) is not None


def test_a_gds_restarted_with_an_empty_database_is_reported(gds, api):
    for code in (1, 2, 3):
        gds.event("a.b.Done", {"code": code})
    api.assert_event_count(3, "a.b.Done", timeout=5)
    gds.restart()
    with pytest.raises(ConnectionError, match="restarted with another database"):
        api.await_event("a.b.Done", timeout=5)
    gds.event("a.b.Done", {"code": 4})
    with pytest.raises(ConnectionError):
        api.assert_event_count(0, "a.b.Done", start=3)


def test_teardown_ends_the_reader_and_its_stream(gds):
    """Also when the reader has not opened its stream yet: one left open counts against the streams of the GDS."""
    api = TestApi(gds.url)
    api.setup()
    api.teardown()
    assert [thread for thread in threading.enumerate() if thread.name == "groundkit-records"] == []


def test_the_dictionary_fetched_for_a_test_is_removed_at_teardown(gds, tmp_path, monkeypatch):
    monkeypatch.setattr(tempfile, "tempdir", str(tmp_path))
    with TestApi(gds.url) as api:
        assert os.path.exists(api.dictionaries.dictionary_path)
    assert list(tmp_path.iterdir()) == []
    given = tmp_path / "given.json"
    given.write_text("{}")
    with TestApi(gds.url, dictionary_path=given) as api:
        assert api.dictionaries.dictionary_path == given
    assert given.exists(), "a file the test gave is its own"


def test_histories_clear_and_report_new_items(gds, api):
    gds.event("a.b.Done", {"code": 1}, seconds=50)
    gds.event("a.b.Done", {"code": 2}, seconds=40)
    api.assert_event_count(2, timeout=2)
    history = api.get_event_test_history()
    assert len(history) == 2 and history[0].get_args() == [2], "ordered by flight time"
    assert [item.get_args() for item in history.retrieve_new()] == [[1], [2]], "in order of arrival"
    assert history.retrieve_new() == []
    gds.event("a.b.Done", {"code": 3}, seconds=60)
    api.assert_event_count(3, timeout=2)
    assert [item.get_args() for item in history.retrieve_new()] == [[3]]
    api.clear_histories(time_stamp=history[1].get_time())
    assert [item.get_args() for item in history.retrieve()] == [[1], [3]]
    api.clear_histories()
    assert history.size() == api.get_telemetry_test_history().size() == api.get_command_test_history().size() == 0
    assert len(gds.records) == 3, "nothing is deleted on the server"


def test_a_record_of_before_the_case_does_not_enter_its_histories(gds, api):
    """The cursor counts a record the stream has not delivered yet: it arrives after the histories were cleared."""
    while not gds.sockets:  # the stream of the API is open
        time.sleep(0.01)
    with gds.lock:
        held, gds.sockets = gds.sockets, []
    old = gds.event("a.b.Done")
    kept = api.get_event_subhistory()
    api.start_test_case("next", 1)
    for _, connection in held:
        connection.sendall(fake_gds.text_frame(json.dumps({"type": "record", "record": old}).encode()))
    with gds.lock:
        gds.sockets = held
    gds.event("a.b.Stored", {"size": "1", "name": "x"})
    assert api.await_event("a.b.Stored", start=0, timeout=5) is not None  # everything before it has arrived
    assert [event.get_name() for event in api.event_history.retrieve()] == ["a.b.Stored"]
    assert [event.get_name() for event in kept.retrieve()] == ["a.b.Done", "a.b.Stored"], "a subhistory is not of the case"


def test_subhistories_keep_what_their_filter_accepts_until_removed(gds, api):
    gds.event("a.b.Done", {"code": 0})
    done = api.get_event_subhistory(api.get_event_pred("a.b.Done", [predicates.greater_than(1)]))
    counts = api.get_telemetry_subhistory(api.get_telemetry_pred("a.b.Count"), fsw_order=False)
    gds.channel("a.b.Count", 2, seconds=90)
    gds.channel("a.b.Mode", "IDLE")
    gds.channel("a.b.Count", 3, seconds=80)
    for code in (1, 2, 3):
        gds.event("a.b.Done", {"code": code})
    api.assert_event_count(2, history=done, timeout=2)
    api.assert_telemetry_count(2, history=counts, timeout=2)
    assert [item.get_args() for item in done.retrieve()] == [[2], [3]]
    assert [item.get_val() for item in counts.retrieve()] == [2, 3], "order of arrival"
    assert api.remove_event_subhistory(done) and api.remove_telemetry_subhistory(counts)
    assert not api.remove_event_subhistory(done) and not api.remove_event_subhistory(api.event_history)
    gds.event("a.b.Done", {"code": 9})
    api.assert_event("a.b.Done", [9], timeout=2)
    assert done.size() == 2


def test_wait_for_dataflow(gds, api):
    gds.channel("a.b.Count", 1)
    api.assert_telemetry_count(1, timeout=2)
    later(api, gds.channel, "a.b.Count", 2)
    api.wait_for_dataflow(timeout=5)
    with pytest.raises(AssertionError, match="Failed to detect any data flow for 0.3 s"):
        api.wait_for_dataflow(timeout=0.3)
    assert api._histories[ChData] == [api.telemetry_history], "the subhistories of the waits are removed"


def test_log_holds_test_cases_commands_assertions_and_filtered_events(gds, api):
    completes(gds)
    api.start_test_case("test_one", 0)
    api.set_event_log_filter("a.b.Done")
    api.send_and_assert_command("a.cmdDisp.CMD_NO_OP")
    gds.event("a.b.Done", {"code": 4})
    api.assert_event("a.b.Done", timeout=2)
    api.log("a note")
    assert api.test_assert(False, "soft", expect=True) is False
    with pytest.raises(AssertionError, match="hard"):
        api.test_assert(False, "hard")
    assert api.predicate_assert(predicates.less_than(3), 2, "small")
    log = log_text(api)
    for expected in ("[STARTING CASE] test_one (0)", "Sending Command: a.cmdDisp.CMD_NO_OP []", "[GDS] Received EVR:",
                     "a.b.Done", "[API user] a note", "User expectation failed: soft", "User assertion failed: hard",
                     "User assertion succeeded: small"):
        assert expected in log
    assert "Received EVR" in log and "OpCodeCompleted (33)" not in log, "only the filtered events are interlaced"
    api.set_event_log_filter()
    # An event is in the log by the time a search can find it: the history is asked at each arrival.
    logged, add = [], api.event_history.add
    api.event_history.add = lambda item: (logged.append("OpCodeCompleted (33)" in log_text(api)), add(item))
    gds.event("a.cmdDisp.OpCodeCompleted", {"opcode": 0x10})
    api.assert_event_count(2, "OpCodeCompleted", timeout=2)  # the one of the command, and this one
    assert logged == [True] and "OpCodeCompleted (33)" in log_text(api)


def test_file_uplink(gds, api, tmp_path):
    source = tmp_path / "up.bin"
    source.write_bytes(b"content")
    assert api.uplink_file_and_await_completion(source, "/fsw/up.bin", timeout=2)
    assert gds.uploads == {"/fsw/up.bin": b"content"}
    # The seconds between two packets are those of the GDS unless the upload names its own.
    api.client.upload(source, "/fsw/up.bin", cooldown=0.2)
    assert gds.cooldowns == [None, "0.2"]
    with pytest.raises(NotImplementedError):
        api.uplink_file(source, packets=[0])


def test_an_uplink_by_cfdp_completes_with_the_event_of_cfdp_manager(gds, api, tmp_path):
    """The answer of the GDS names the protocol: `FileReceived` is of `Svc.FileUplink`, which a CFDP deployment has not."""
    gds.protocol = "cfdp"
    source = tmp_path / "up.bin"
    source.write_bytes(b"content")
    assert api.uplink_file_and_await_completion(source, "/fsw/up.bin", timeout=2)
    assert [event.get_name() for event in api.event_history.retrieve()] == ["a.cfdpManager.RxFileTransferCompleted"]


@pytest.mark.parametrize("protocol", ["fprime", "cfdp"])
@pytest.mark.parametrize("state", ["failed", "sent", "canceled", "removed"])
def test_an_awaited_uplink_returns_the_end_of_its_own_entry(gds, api, tmp_path, monkeypatch, protocol, state):
    """Another file is received while each awaited one is on its way: that says nothing of the awaited one."""
    gds.protocol = protocol
    monkeypatch.setattr(api, "uplink_sequence", api.uplink_file)  # the compiled sequence is a file as any other
    other, own = tmp_path / "other.bin", tmp_path / "own.bin"
    other.write_bytes(b"other")
    own.write_bytes(b"own")
    for uplink in (api.uplink_file_and_await_completion, api.uplink_sequence_and_await_completion):
        queued = []
        gds.on_uplink = queued.append
        api.uplink_file(other, "/fsw/other.bin")

        def ends(entry):
            gds.receive(queued[0])
            gds.uplink(entry, "transferring")
            gds.uplink(entry, state, "the reason")

        gds.on_uplink = ends
        started = time.monotonic()
        assert uplink(own, "/fsw/own.bin", timeout=60) is False
        assert time.monotonic() - started < 30, "an uplink that has ended is not waited for"
        assert f"Uplink of own.bin {state}: the reason" in log_text(api)

        gds.on_uplink = lambda entry: gds.receive(queued[0])
        assert uplink(own, "/fsw/own.bin", timeout=0.3) is False
        gds.on_uplink = gds.receive
        assert uplink(own, "/fsw/own.bin", timeout=60) is True


@pytest.mark.parametrize("destination", [None, ""])
def test_an_uplink_without_a_destination_is_refused_before_any_request(gds, api, tmp_path, destination):
    source = tmp_path / "up.bin"
    source.write_bytes(b"content")
    for uplink in (api.client.upload, api.uplink_file, api.uplink_file_and_await_completion):
        with pytest.raises(ValueError, match="^no destination on the spacecraft is given for up.bin$"):
            uplink(source, destination)
    assert gds.uploads == {} and "Queued" not in log_text(api)


def test_a_sequence_is_compiled_by_groundkit_and_its_binary_is_queued(gds, tmp_path, monkeypatch):
    """`$FPRIME_GK` names the binary; without it, the one `cargo build` made in this tree."""
    fprime_gk = os.environ.get("FPRIME_GK", str(PYTHON_DIR.parent / "target/debug/fprime-gk"))
    monkeypatch.setenv("FPRIME_GK", fprime_gk)
    dictionary = PYTHON_DIR.parent / "tests/data/dictionary.json"
    (tmp_path / "noop.seq").write_text("R00:00:00 T.c.NO_OP\n")
    (tmp_path / "wrong.seq").write_text("R00:00:00 T.c.NOPE\n")
    subprocess.run([fprime_gk, "seqgen", tmp_path / "noop.seq", tmp_path / "expected.bin", "--dictionary", dictionary], check=True)
    with TestApi(gds.url, logpath=tmp_path, dictionary_path=dictionary) as api:
        assert api.uplink_sequence_and_await_completion(tmp_path / "noop.seq", "/seq/noop.bin", timeout=5)
        assert gds.uploads == {"/seq/noop.bin": (tmp_path / "expected.bin").read_bytes()}
        with pytest.raises(RuntimeError, match="Failed to generate sequence binary from .*wrong.seq: .*T.c.NOPE"):
            api.uplink_sequence(tmp_path / "wrong.seq")
        assert list(gds.uploads) == ["/seq/noop.bin"]


def test_set_tlm_packet_level_sends_each_set_level_command_of_the_dictionary(gds, api, tmp_path, monkeypatch):
    api.set_tlm_packet_level(2)
    assert "SET_LEVEL command not found in dictionary" in log_text(api) and not gds.records
    level = {"name": "a.tlmSend.SET_LEVEL", "opcode": 0x12}
    monkeypatch.setitem(fake_gds.DEFINITIONS, "commands", fake_gds.DEFINITIONS["commands"] + [level])
    monkeypatch.setitem(fake_gds.IDS, level["name"], level["opcode"])

    def on_command(_name, _args):
        gds.event("a.cmdDisp.OpCodeDispatched", {"opcode": 0x12, "port": 1})
        gds.event("a.cmdDisp.OpCodeCompleted", {"opcode": 0x12})

    gds.on_command = on_command
    with TestApi(gds.url, logpath=tmp_path / "with") as with_level:
        with_level.set_tlm_packet_level(2, timeout=5)
    assert [(r["body"]["name"], r["body"]["args"]) for r in gds.records if r["kind"] == "fprime.command"] == [(level["name"], {"arg1": 2})]


def downlink(gds, name, state, reason=None, transfer=None):
    gds.publish("fprime.file.downlink", name, {"state": state, "size": 4, "reason": reason}, entity=transfer)


def test_a_second_downlink_of_the_same_name_is_waited_for(gds, api):
    """The records are those of `fprime-gk`: the GDS replaces no file, the second transfer ends as `<name>.1`."""
    gds.downlinked.update({"down.bin": b"old!", "down.bin.1": b"new!", "other.bin": b"else"})
    downlink(gds, "down.bin", "transferring", transfer="downlink-1")
    downlink(gds, "down.bin", "finished", transfer="downlink-1")
    assert api.await_file_downlink("down.bin", timeout=5) == b"old!"
    downlink(gds, "down.bin", "transferring", transfer="downlink-2")
    downlink(gds, "other.bin", "finished", transfer="downlink-3")
    gds.after_records = lambda: downlink(gds, "down.bin.1", "finished", transfer="downlink-2")
    assert api.await_file_downlink("down.bin", timeout=5) == b"new!"
    assert api.await_file_downlink("down.bin", timeout=0.1) is None, "no third downlink"


def test_await_file_downlink_gives_the_content_of_a_finished_downlink(gds, api):
    gds.downlinked["old.bin"] = b"old!"
    downlink(gds, "old.bin", "finished")
    api.start_test_case("test_downlink", 0)
    assert api.await_file_downlink("old.bin", timeout=0.3) is None, "ended before the test case"
    gds.downlinked["down.bin"] = b"data"
    downlink(gds, "down.bin", "transferring")
    gds.after_records = lambda: downlink(gds, "down.bin", "finished")
    assert api.await_file_downlink("down.bin", timeout=5) == b"data"
    downlink(gds, "bad.bin", "failed", "checksum mismatch")
    assert api.await_file_downlink("bad.bin") is None
    assert "Downlink of bad.bin failed: checksum mismatch" in log_text(api)
    assert api.client.download("old.bin") == b"old!"
    assert api.pipeline.down_store == "/fake/downlink"
    assert api.pipeline.dictionaries is api.dictionaries


def test_await_data_product_gives_the_decoded_product(gds, api):
    detail = {"product": {"hash": "abc", "name": "one.fdp"}, "decoded": {"header": {"Id": 1}, "records": []}, "error": None}
    gds.products["abc"] = detail
    assert api.await_data_product(timeout=0.2) is None
    gds.after_records = lambda: gds.publish("fprime.data_product", "one.fdp", {"hash": "abc"})
    assert api.await_data_product("one.fdp", timeout=5) == detail
    assert api.await_data_product("other.fdp", timeout=0.2) is None
    assert api.client.data_products() == [detail["product"]]


def test_a_decoded_product_has_numbers_where_the_api_writes_text(gds, api):
    records = [{"Record": {"record_id": 5, "is_array": False}, "Data": str(2**64 - 1)},
               {"Record": {"record_id": 6, "is_array": True}, "Data": [1.5, "Infinity", "-Infinity"]}]
    gds.products["abc"] = {"product": {"hash": "abc", "name": "one.fdp"}, "decoded": {"Header": {}, "Records": records}, "error": None}
    gds.publish("fprime.data_product", "one.fdp", {"hash": "abc"})
    decoded = api.await_data_product(timeout=5)["decoded"]
    assert [record["Data"] for record in decoded["Records"]] == [2**64 - 1, [1.5, math.inf, -math.inf]]


def test_get_mnemonic_reads_the_deployment_configuration(gds, tmp_path):
    config = tmp_path / "config.json"
    config.write_text('{"Svc.CommandDispatcher": "a.cmdDisp", "Svc.PrmDb.filename": "/tmp/prm.dat"}')
    with TestApi(gds.url, deployment_config=str(config)) as api:
        assert api.get_mnemonic("Svc.CommandDispatcher", "CMD_NO_OP") == "a.cmdDisp.CMD_NO_OP"
        assert api.get_mnemonic("Svc.Other") == "Svc.Other"
        assert api.get_prm_db_path() == "/tmp/prm.dat"
        assert api.get_deployment() == "Fake"
        assert api.translate_command_name("a.b.RUN") == 0x11


PLUGIN_TEST = """
from fprime_gds.common.testing_fw import predicates
from fprime_gds.common.utils.event_severity import EventSeverity

def test_alias(fprime_test_api, groundkit_api):
    assert fprime_test_api is groundkit_api
    assert groundkit_api.translate_event_name("a.b.Done") == 0x101
    assert predicates.equal_to(EventSeverity.FATAL)(EventSeverity.FATAL)
"""


@pytest.mark.parametrize("by_option", [True, False])
def test_pytest_plugin_gives_the_fixture_for_the_url_of_the_option_or_the_environment(gds, tmp_path, by_option, monkeypatch):
    (tmp_path / "test_project.py").write_text(PLUGIN_TEST)
    # Set here rather than handed over: a failure to start the program prints the environment it was handed, secrets too.
    monkeypatch.setenv("PYTHONPATH", str(PYTHON_DIR))
    monkeypatch.setenv("PYTEST_DISABLE_PLUGIN_AUTOLOAD", "1")
    command = [sys.executable, "-m", "pytest", "-q", "-p", "fprime_groundkit.pytest_plugin", "-p", "no:cacheprovider", "--groundkit-logs", "logs"]
    if by_option:
        command += ["--groundkit-url", gds.url]
    else:
        monkeypatch.setenv("GROUNDKIT_URL", gds.url)
    result = subprocess.run(command, cwd=tmp_path, capture_output=True, text=True, check=False)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "[STARTING CASE] test_alias (0)" in next((tmp_path / "logs").glob("test-*.log")).read_text()


# Enumerations as fprime-gds has them, known by the module of the class. tests/cli/test_pytest_plugins.py uses the real ones.
THEIR_SEVERITY = Enum("EventSeverity", {"WARNING_HI": 5, "FATAL": 7}, module="fprime_gds.common.utils.event_severity")
THEIR_ENUM_TYPE = type("EnumType", (), {"__module__": "fprime_gds.common.models.serialize.enum_type"})
THEIR_CHOICE = type("Ref.Choice", (THEIR_ENUM_TYPE,), {"__module__": "abc", "val": "RED"})()


class TheirEqualTo:
    """`equal_to` of the Python GDS: a callable that is not a `predicates.predicate`."""

    def __init__(self, expected):
        self.expected = expected

    def __call__(self, actual):
        return actual == self.expected


TheirEqualTo.__module__ = "fprime_gds.common.testing_fw.predicates"


@pytest.mark.parametrize("severity", [
    THEIR_SEVERITY.FATAL,
    TheirEqualTo(THEIR_SEVERITY.FATAL),
    predicates.equal_to(THEIR_SEVERITY.FATAL),
    predicates.not_equal_to(THEIR_SEVERITY.FATAL),
    predicates.invert(TheirEqualTo(THEIR_SEVERITY.FATAL)),
    predicates.is_a_member_of([EventSeverity.FATAL, THEIR_SEVERITY.WARNING_HI]),
    predicates.is_not_a_member_of(THEIR_SEVERITY),
    predicates.satisfies_any([predicates.equal_to(EventSeverity.FATAL), predicates.equal_to(THEIR_SEVERITY.FATAL)]),
])
def test_a_severity_of_the_python_gds_is_refused_wherever_it_is_in_a_predicate(api, severity):
    refused = pytest.raises(TypeError, match="fprime_gds.common.utils.event_severity.*fprime_groundkit.EventSeverity")
    whole = predicates.event_predicate(severity_pred=severity if predicates.is_predicate(severity) else predicates.equal_to(severity))
    for call in (
        lambda: api.get_event_pred(severity=severity),
        lambda: api.set_event_log_filter(severity=severity),
        # Neither has an event to compare: without the refusal both pass.
        lambda: api.assert_event_count(0, whole),
        lambda: api.await_event("Done", severity=severity, timeout=0),
        lambda: api.await_event_sequence([whole], timeout=0),
        lambda: api.find_history_item(whole, api.event_history),
        lambda: api.find_history_sequence([whole], api.event_history),
        lambda: api.find_history_count(0, api.event_history, whole),
        lambda: api.assert_event_count(0, start=whole),
        lambda: api.get_event_subhistory(whole),
    ):
        with refused:
            call()


def test_an_enumeration_value_of_the_python_gds_is_refused_and_its_name_is_not(gds, api):
    refused = pytest.raises(TypeError, match="'RED'")
    for call in (
        lambda: api.get_event_pred("Done", [THEIR_CHOICE]),
        lambda: api.get_event_pred("Done", [predicates.equal_to({"colors": [THEIR_CHOICE]})]),
        lambda: api.assert_telemetry_count(0, api.get_telemetry_pred("a.b.Count", THEIR_CHOICE)),
        lambda: api.assert_telemetry("a.b.Count", predicates.not_equal_to(THEIR_CHOICE)),
        lambda: api.get_telemetry_subhistory(predicates.telemetry_predicate(value_pred=predicates.equal_to(THEIR_CHOICE))),
        lambda: api.predicate_assert(predicates.not_equal_to(THEIR_CHOICE), "RED"),
    ):
        with refused:
            call()
    gds.event("a.b.Done", {"code": "RED"})
    assert api.await_event("Done", [THEIR_CHOICE.val], start=None)


def test_a_predicate_of_the_test_itself_may_hold_an_enumeration_of_the_python_gds(gds, api):
    class SeverityNamed:
        def __init__(self, severity):
            self.severity = severity

        def __call__(self, actual):
            return actual.name == self.severity.name

    gds.event("a.b.Done", {"code": 1}, severity="FATAL")
    assert api.await_event("Done", severity=SeverityNamed(THEIR_SEVERITY.FATAL), start=None)
    assert api.await_event("Done", [TheirEqualTo(1)], severity=TheirEqualTo(EventSeverity.FATAL), start=None)


def test_a_value_that_holds_itself_is_compared_as_any_other(gds, api):
    colors, names = ["RED"], {}
    colors.append(colors)
    names["all"] = [names]
    gds.event("a.b.Done", {"code": 1})
    for value in (colors, names):
        assert api.await_event("Done", [predicates.not_equal_to(value)], start=None)
        assert api.assert_event_count(0, api.get_event_pred("Done", [value])) == []
    colors.append(THEIR_CHOICE)
    with pytest.raises(TypeError, match="'RED'"):
        api.get_event_pred("Done", [colors])


# The pytest plugin of the Python GDS as fprime-gds 4.4 has it: its entry point, the options both plugins declare,
# its fixtures. tests/cli/test_pytest_plugins.py runs the real one.
PYTHON_GDS_PLUGIN = """
from pathlib import Path
import pytest

def pytest_addoption(parser):
    parser.addoption("--dictionary", type=str, default=None)
    parser.addoption("--deployment-config", action="store", type=Path)

@pytest.fixture(scope="session")
def fprime_test_api_session():
    return "the Python GDS"

@pytest.fixture(scope="function")
def fprime_test_api(fprime_test_api_session):
    return fprime_test_api_session
"""
BOTH_TEST = """
from fprime_gds.common.testing_fw import predicates
from fprime_gds.common.utils import event_severity

def test_python_gds(fprime_test_api, groundkit_api, request):
    assert fprime_test_api == "the Python GDS"
    assert predicates.OWNER == event_severity.OWNER == "the Python GDS"
    assert groundkit_api.translate_event_name("a.b.Done") == 0x101
    assert groundkit_api.dictionaries.dictionary_path == request.config.getoption("--dictionary") == "d.json"
    assert groundkit_api.get_mnemonic("Svc.Other") == "other"
"""


def installed(directory, name, entry_point):
    """Make `directory`, once on the path, an installed distribution with this pytest plugin."""
    info = directory / f"{name}-1.0.dist-info"
    info.mkdir(parents=True)
    (info / "METADATA").write_text(f"Metadata-Version: 2.1\nName: {name}\nVersion: 1.0\n")
    (info / "entry_points.txt").write_text(f"[pytest11]\n{entry_point}\n")
    return directory


@pytest.fixture
def both_installed(tmp_path, monkeypatch):
    """`run(first, *options)`: pytest where both plugins are installed, and the one of `first` is found first."""
    groundkit = installed(tmp_path / "groundkit", "fprime_groundkit", "fprime_groundkit.pytest_plugin = fprime_groundkit.pytest_plugin")
    (groundkit / "fprime_groundkit").symlink_to(PYTHON_DIR / "fprime_groundkit")
    python_gds = installed(tmp_path / "python_gds", "fprime_gds", "fprime_test_api = fprime_gds.common.testing_fw.pytest_integration")
    for package in ("testing_fw", "utils"):
        (python_gds / "fprime_gds/common" / package).mkdir(parents=True)
    (python_gds / "fprime_gds/common/testing_fw/pytest_integration.py").write_text(PYTHON_GDS_PLUGIN)
    for module in ("testing_fw/predicates.py", "utils/event_severity.py"):
        (python_gds / "fprime_gds/common" / module).write_text('OWNER = "the Python GDS"\n')
    project = tmp_path / "project"
    project.mkdir()
    monkeypatch.delenv("PYTEST_DISABLE_PLUGIN_AUTOLOAD", raising=False)

    def run(first, test, *options):
        (project / "test_project.py").write_text(test)
        path = [groundkit, python_gds] if first == "groundkit" else [python_gds, groundkit]
        monkeypatch.setenv("PYTHONPATH", os.pathsep.join(map(str, path)))
        command = [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", *options]
        result = subprocess.run(command, cwd=project, capture_output=True, text=True, check=False)
        assert result.returncode == 0, result.stdout + result.stderr

    run.project = project
    return run


@pytest.mark.parametrize("first", ["groundkit", "python_gds"])
def test_a_project_that_uses_neither_plugin_runs_where_both_are_installed(both_installed, first):
    both_installed(first, "def test_one():\n    pass\n")
    both_installed(first, "def test_one():\n    pass\n", "-p", "fprime_groundkit.pytest_plugin")


@pytest.mark.parametrize("first", ["groundkit", "python_gds"])
def test_the_names_of_the_python_gds_are_its_own_unless_its_plugin_is_off(gds, both_installed, first):
    (both_installed.project / "config.json").write_text('{"Svc.Other": "other"}')
    options = ["--groundkit-url", gds.url, "--groundkit-logs", "logs", "--dictionary", "d.json", "--deployment-config", "config.json"]
    both_installed(first, BOTH_TEST, *options)
    both_installed(first, PLUGIN_TEST, "-p", "no:fprime_test_api", *options)


def test_plugins_named_one_by_one_load_in_either_order(both_installed, monkeypatch):
    monkeypatch.setenv("PYTEST_DISABLE_PLUGIN_AUTOLOAD", "1")
    plugins = ["-p", "fprime_groundkit.pytest_plugin", "-p", "fprime_test_api"]
    both_installed("groundkit", "def test_one():\n    pass\n", *plugins)
    both_installed("groundkit", "def test_one():\n    pass\n", *plugins[2:], *plugins[:2])
