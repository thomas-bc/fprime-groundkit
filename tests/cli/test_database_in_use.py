"""STO-10 between two processes; `plugins/storage-sqlite/tests/conformance.rs` has it within one."""
import signal
import sqlite3
import sys

import pytest

from lib.gds import Gds
from lib.process import stop, wait_for


def test_a_second_gds_on_the_database_of_a_running_one_is_refused(groundkit_bin, dictionary_kept, out):
    database = f"{out}/shared.db"
    first = Gds(groundkit_bin, f"{out}/first", "--database", database, dictionary=dictionary_kept)
    second = Gds(groundkit_bin, f"{out}/second", "--database", database, dictionary=dictionary_kept, wait=False)
    assert second.process.wait(timeout=60) != 0
    assert f"{database}: the database is in use by another GDS" in second.log_text()
    assert first.answers(), "the first GDS is unharmed"
    stop(first.process)
    # Once the first has ended, its database opens again.
    stop(Gds(groundkit_bin, f"{out}/again", "--database", database, dictionary=dictionary_kept).process)


@pytest.mark.skipif(sys.platform == "darwin", reason="macOS keeps other processes out of the database of a running GDS")
def test_a_gds_that_stops_while_a_reader_holds_its_database_ends_without_an_error_and_keeps_its_run(groundkit_bin, dictionary_kept, out):
    database = f"{out}/held.db"
    gds = Gds(groundkit_bin, f"{out}/gds", "--database", database, dictionary=dictionary_kept)
    # What a replay does while it answers a query: a read that has begun and not ended.
    reader = sqlite3.connect(f"file:{database}?mode=ro", uri=True, isolation_level=None)
    count = lambda conn: conn.execute("SELECT count(*) FROM runs").fetchone()[0]
    wait_for("the run of the GDS", lambda: count(reader))
    reader.execute("BEGIN")
    stored = count(reader)
    gds.process.send_signal(signal.SIGTERM)
    assert gds.process.wait(timeout=60) == 0, gds.log_text()
    assert "storage did not close in time" not in gds.log_text()
    reader.close()
    after = sqlite3.connect(f"file:{database}?mode=ro", uri=True)
    assert count(after) >= stored
    after.close()
