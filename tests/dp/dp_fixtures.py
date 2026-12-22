"""The ground truth of fixtures/dp and how a document of `fprime-gk dp` is compared with it (README.md)."""
import json
import os
import shutil
from pathlib import Path

FIXTURES = Path(__file__).resolve().parents[2] / "fixtures" / "dp"
DATA = FIXTURES / "test_dp_data"
EXPECTED = FIXTURES / "expected"


def scratch(out, name):
    """A directory holding a copy of test_dp_data, as the fixtures were generated in."""
    path = os.path.join(out, name)
    shutil.rmtree(path, ignore_errors=True)
    os.makedirs(path)
    shutil.copytree(DATA, os.path.join(path, "test_dp_data"))
    return path


def values(python):
    """The values of a document of fprime-dp, without what it says of their types: an array is
    {"values": [...], "value_type": ...} there, a scalar {"value": ..., "type": ...}, and each member of a
    struct carries its format and description."""
    if "values" in python and "value_type" in python:
        return python["values"]
    if "value" in python and "type" in python:
        return python["value"]
    if python.get("type") == "Time":
        return {key: value for key, value in python.items() if key != "type"}
    return {name: values({k: v for k, v in member.items() if k not in ("format", "description")}) for name, member in python.items()}


def document(python):
    """A document of fprime-dp in the shape of `fprime-gk dp decode`, without the names of the record types."""
    records = [{"Record": {k: v for k, v in record["Record"].items() if not k.startswith("record_type")}, "Data": values(record["Data"])}
               for record in python["Records"]]
    return {"Header": values(python["Header"]), "Records": records}


def same_json(ours, theirs):
    """The same decoded values: `ours` of fprime-gk, `theirs` of fprime-dp; a float that is no number is text in ours."""
    load = lambda text: json.loads(text, parse_constant=lambda name: name)  # noqa: E731
    ours = load(ours)
    for record in ours["Records"]:
        del record["Record"]["record_type_name"]
    return ours == document(load(theirs))
