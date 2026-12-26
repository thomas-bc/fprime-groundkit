"""The Python of "Reading the database with SQL" of docs/user-guide.md, run as it is written on the database of
a run with Ref: what it plots is what the API gives for that channel. `matplotlib` is a stand-in that keeps
what is plotted, so the checks need no plotting library."""
import json
import os
import re
import subprocess
import sys
from pathlib import Path

from lib.gds import CHANNEL, flight
from lib.process import wait_for

GUIDE = Path(__file__).resolve().parents[2] / "docs" / "user-guide.md"
DISPATCHED = "CdhCore.cmdDisp.CommandsDispatched"
PYPLOT = """import json, os
def plot(times, values):
    with open(os.environ["PLOTTED"], "w") as file:
        json.dump([list(times), list(values)], file)
def show():
    pass
"""


def test_the_documented_query_plots_the_samples_of_a_channel(groundkit_bin, ref_bin, dictionary, out):
    section = GUIDE.read_text().split("### Reading the database with SQL")[1]
    Path(out, "matplotlib").mkdir()
    Path(out, "matplotlib", "__init__.py").write_text("")
    Path(out, "matplotlib", "pyplot.py").write_text(PYPLOT)
    Path(out, "plot.py").write_text(re.search(r"```python\n(.*?)```", section, re.S).group(1))

    def samples(gds):
        found = [r for r in gds.records(CHANNEL) if r["body"]["name"] == DISPATCHED]
        times = [r["flight_time"]["seconds"] + r["flight_time"]["microseconds"] / 1e6 for r in found]
        return [times, [r["body"]["value"] for r in found]]

    def plotted(database):
        environment = {**os.environ, "PYTHONPATH": str(out), "PLOTTED": f"{out}/plotted.json"}
        done = subprocess.run([sys.executable, f"{out}/plot.py", database, DISPATCHED], env=environment, capture_output=True, text=True, timeout=60)
        assert done.returncode == 0, done.stderr
        return json.loads(Path(out, "plotted.json").read_text())

    with flight(groundkit_bin, ref_bin, dictionary, out) as gds:
        # The channel is sent when its value changes.
        gds.send("CdhCore.cmdDisp.CMD_NO_OP")
        wait_for("two samples of the channel", lambda: len(samples(gds)[0]) >= 2)
        database = f"{gds.run_dir()}/gk-run.db"
        if sys.platform != "darwin":
            # The run goes on: the samples read after the plot are those plotted, and any that came since.
            during = plotted(database)
            assert len(during[0]) >= 2
            assert [column[: len(during[0])] for column in samples(gds)] == during
        stored = samples(gds)
    assert len(plotted(database)[0]) >= len(stored[0])
    assert [column[: len(stored[0])] for column in plotted(database)] == stored
