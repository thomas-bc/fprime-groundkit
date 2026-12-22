"""A started `fprime-gk` on free ports with its own output directory, and a `Ref` connected to it."""
import contextlib
import os
import subprocess
import urllib.error
import urllib.request

from fprime_groundkit import Client

from .process import free_port, start, stop, wait_for
from .wire import Proxy

CHANNEL, EVENT, COMMAND = "fprime.channel", "fprime.event", "fprime.command"


class Gds:
    """`fprime-gk run` with the output of this check in `out`; `client` is the Python client of its API."""

    def __init__(self, fprime_gk, out, *options, dictionary=None, link_host="127.0.0.1", link_port=None, cwd=None, wait=True, **popen):
        os.makedirs(out, exist_ok=True)
        self.binary, self.out, self.log = str(fprime_gk), str(out), f"{out}/fprime-gk.log"
        self.http, self.link_port = free_port(), link_port or free_port()
        self.url = f"http://127.0.0.1:{self.http}"
        self.command = [self.binary, "run", "--bind", f"127.0.0.1:{self.http}"]
        if dictionary:
            self.command += ["--dictionary", str(dictionary)]
        # A replay has no link and writes nothing.
        if "--logs" not in options and "--replay" not in options:
            self.command += ["--logs", f"{out}/logs"]
        if "--replay" not in options:
            self.command += ["--comm-tcp-address", f"{link_host}:{self.link_port}"]
        self.command += [str(option) for option in options]
        self.cwd, self.popen = cwd or self.out, popen
        self.client = Client(self.url, name="check", check_version=False)
        self.start(wait)

    def start(self, wait=True):
        """Start the process (again, after `kill` or `stop`), with the same command."""
        self.process = start(self.command, self.log, cwd=self.cwd, **self.popen)
        if wait:
            wait_for("fprime-gk to answer", self.answers)

    def answers(self):
        assert self.process.poll() is None, f"fprime-gk ended with {self.process.returncode}:\n{self.log_text()[-2000:]}"
        return self.client.version()

    def log_text(self):
        with open(self.log, errors="replace") as file:
            return file.read()

    def run_dir(self):
        """The log directory of the run (the only one, or the newest)."""
        logs = self.command[self.command.index("--logs") + 1]
        return os.path.join(self.cwd, logs, sorted(os.listdir(os.path.join(self.cwd, logs)))[-1])

    def records(self, kind=None, **query):
        return list(self.client.records(kind, **query))

    def send(self, name, *args):
        return self.client.send_command(name, list(args))

    def fetch(self, path, body=None, method=None):
        """A request by its path on the server, refused or not: (status, body, headers).

        For what `client` does not give: the headers, a route outside the API, the status of a refusal.
        """
        request = urllib.request.Request(self.url + path, body, method=method)
        try:
            with urllib.request.urlopen(request, timeout=20) as response:
                return response.status, response.read(), response.headers
        except urllib.error.HTTPError as error:
            return error.code, error.read(), error.headers

    def cli(self, *arguments, check=True, timeout=120, **options):
        """`fprime-gk <subcommand> --url <this GDS> ...`, run in the output directory."""
        command = [self.binary, arguments[0], "--url", self.url, *map(str, arguments[1:])]
        done = subprocess.run(command, capture_output=True, text=True, cwd=self.out, timeout=timeout, **options)
        assert not check or done.returncode == 0, f"{' '.join(command)}: {done.stdout}{done.stderr}"
        return done

    def wait_for_event(self, name, after, timeout=60.0):
        """The first event after the record `after` whose name ends with `name`."""
        return wait_for(f"the event {name}", lambda: [
            r for r in self.records(EVENT, after_seq=after) if r["body"]["name"].endswith(name)], timeout)[0]

    def downlink_data_product(self):
        """Have Ref write a data product and send its catalog down; the file name of the product in `DpCat`."""
        after = self.client.cursor()
        self.send("DataProducts.dpCat.BUILD_CATALOG")
        self.wait_for_event("dpCat.CatalogBuildComplete", after)
        self.send("Ref.dpDemo.Dp", "IMMEDIATE", 10, "PROC_TYPE_NONE")
        added = self.wait_for_event("dpCat.DpFileAdded", after)
        self.send("DataProducts.dpCat.START_XMIT_CATALOG", "NO_WAIT", False)
        return os.path.basename(added["body"]["args"]["file"])

    def wait_for_telemetry(self):
        wait_for("telemetry from the flight software", lambda: self.records(CHANNEL, limit=1))

    def healthy(self):
        """No plugin faulted and nothing panicked."""
        faults = {name: p["fault"] for name, p in self.client.status()["plugins"].items() if p.get("fault")}
        assert not faults, f"faulted plugins: {faults}"
        assert "panicked" not in self.log_text(), f"a panic is in {self.log}"

    def kill(self):
        """SIGKILL: nothing is flushed or closed."""
        self.process.kill()
        self.process.wait()

    def stop(self):
        stop(self.process)


def start_ref(ref_bin, gds, out=None, proxied=False):
    """`Ref` connected to `gds`, run in `out`. With `proxied`, through a `Proxy` that keeps the bytes: (process, proxy)."""
    out = out or gds.out
    os.makedirs(out, exist_ok=True)
    proxy = Proxy(gds.link_port) if proxied else None
    port = proxy.port if proxied else gds.link_port
    process = start([os.path.abspath(ref_bin), "-a", "127.0.0.1", "-p", str(port)], f"{out}/ref.log", cwd=out)
    return (process, proxy) if proxied else process


@contextlib.contextmanager
def flight(fprime_gk, ref_bin, dictionary, out, *options, proxied=False, ref_dir=None):
    """A `Gds` with `Ref` connected and sending telemetry; `gds.ref` is the process, `gds.proxy` the proxy.

    Ref runs in `ref_dir` (default: `out`): the files it reads and writes are there.
    """
    gds = Gds(fprime_gk, out, *options, dictionary=dictionary)
    gds.ref_dir = ref_dir or gds.out
    try:
        started = start_ref(ref_bin, gds, gds.ref_dir, proxied=proxied)
        gds.ref, gds.proxy = started if proxied else (started, None)
        try:
            gds.wait_for_telemetry()
            yield gds
        finally:
            stop(gds.ref)
    finally:
        gds.stop()
