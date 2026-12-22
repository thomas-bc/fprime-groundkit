"""pytest plugin: the `groundkit_api` fixture over a running `fprime-gk`, also named `fprime_test_api`.

Options: `--groundkit-url` (default `http://127.0.0.1:5000`, or `$GROUNDKIT_URL`),
`--groundkit-logs` (directory of the test log) and `--dictionary` (path reported
by `fprime_test_api.dictionaries.dictionary_path`; fetched from the server
when not given) and `--deployment-config` (the JSON file `get_mnemonic` reads).

Test files written for the Python GDS import `fprime_gds.common.testing_fw.predicates` and
`fprime_gds.common.utils.event_severity`; with this plugin those names give the modules of
`fprime_groundkit`, so the files run unchanged.

`--dictionary`, `--deployment-config`, `fprime_test_api`, `fprime_test_api_session` and the `fprime_gds`
modules are names of the Python GDS. Where its pytest plugin is loaded too, they are its own and this plugin
leaves them alone; `-p no:fprime_test_api` gives them to this one.
"""

import argparse
import itertools
import importlib
import os
import sys
import types

import pytest

from . import data, predicates
from .client import DEFAULT_URL
from .test_api import TestApi

SEQUENCE_COUNTER = itertools.count()
PYTHON_GDS = "fprime_test_api"  # the entry point of its pytest plugin


def _alias(name, module):
    """Make `import name` give `module`, creating empty parent packages where the Python GDS is not installed."""
    parts = name.split(".")
    for depth in range(1, len(parts)):
        parent = ".".join(parts[:depth])
        if parent not in sys.modules:
            try:
                importlib.import_module(parent)
            except ImportError:
                package = types.ModuleType(parent)
                package.__path__ = []
                sys.modules[parent] = package
                if depth > 1:
                    setattr(sys.modules[".".join(parts[:depth - 1])], parts[depth - 1], package)
    sys.modules[name] = module
    setattr(sys.modules[".".join(parts[:-1])], parts[-1], module)


def _load_python_gds(pluginmanager):
    """Load the plugin of the Python GDS now if this run loads it at all.

    pytest loads plugins in the order of a directory listing, and that one fails when an option it declares exists.
    """
    arguments = getattr(pluginmanager.get_plugin("pytestconfig"), "known_args_namespace", None)
    autoload = not os.environ.get("PYTEST_DISABLE_PLUGIN_AUTOLOAD") and not getattr(arguments, "disable_plugin_autoload", False)
    if autoload or PYTHON_GDS in getattr(arguments, "plugins", ()):
        pluginmanager.load_setuptools_entrypoints("pytest11", name=PYTHON_GDS)


def pytest_configure(config):
    if not config.pluginmanager.has_plugin(PYTHON_GDS):
        config.pluginmanager.register(PythonGdsFixtures())
        _alias("fprime_gds.common.testing_fw.predicates", predicates)
        _alias("fprime_gds.common.utils.event_severity", data)


def pytest_addoption(parser, pluginmanager):
    _load_python_gds(pluginmanager)
    group = parser.getgroup("fprime-gk")
    group.addoption("--groundkit-url", default=os.environ.get("GROUNDKIT_URL", DEFAULT_URL), help="address of the running fprime-gk [default: %(default)s]")
    group.addoption("--groundkit-logs", default=None, help="directory for the test log (commands, assertions, matched records)")
    if pluginmanager.has_plugin(PYTHON_GDS):
        return
    try:
        group.addoption("--dictionary", default=None, help="path of the dictionary the server loaded")
    except (ValueError, argparse.ArgumentError):
        pass  # another plugin already declares --dictionary
    try:
        group.addoption("--deployment-config", default=None, help="JSON file naming the components of the deployment")
    except (ValueError, argparse.ArgumentError):
        pass


@pytest.fixture(scope="session")
def groundkit_api_session(request):
    option = request.config.getoption
    api = TestApi(option("--groundkit-url"), logpath=option("--groundkit-logs"), dictionary_path=option("--dictionary", None),
                  deployment_config=option("--deployment-config", None))
    api.setup()
    try:
        yield api
    finally:
        api.teardown()


@pytest.fixture(scope="function")
def groundkit_api(groundkit_api_session, request):
    """The `TestApi` of the session, its histories cleared for this test."""
    groundkit_api_session.start_test_case(request.node.name, next(SEQUENCE_COUNTER))
    return groundkit_api_session


class PythonGdsFixtures:
    """`groundkit_api` under the names of the fixtures of the Python GDS."""

    @pytest.fixture(scope="session")
    def fprime_test_api_session(self, groundkit_api_session):
        return groundkit_api_session

    @pytest.fixture(scope="function")
    def fprime_test_api(self, groundkit_api):
        """`groundkit_api` under the name of the fixture of the Python GDS."""
        return groundkit_api
