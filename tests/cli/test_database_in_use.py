"""STO-10 between two processes; `plugins/storage-sqlite/tests/conformance.rs` has it within one."""
from lib.gds import Gds
from lib.process import stop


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
