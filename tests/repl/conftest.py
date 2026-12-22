"""The environment of the programs these checks start is that of the checks themselves, set here. No check
holds a copy of it: a value a failure prints is shown with the rest, and the environment has secrets."""
import pytest


@pytest.fixture(autouse=True)
def environment(monkeypatch, out):
    # HOME: the history file of the prompt goes with the other output.
    monkeypatch.setenv("HOME", out)
    monkeypatch.setenv("TERM", "xterm")
    monkeypatch.setenv("NO_COLOR", "1")
