use groundkit_core::testing::conformance::{persistence_conformance, storage_conformance_with};
use groundkit_core::{
    Error, Filter, KindSpec, NewRecord, Query, Record, Records, RunInfo, Status, Storage, StorageConfig, Timestamp,
};
use groundkit_storage_sqlite::SqliteStorage;
use std::path::PathBuf;
use std::sync::Arc;

fn make() -> Arc<dyn Storage> {
    Arc::new(SqliteStorage::default())
}

fn config(dir: &tempfile::TempDir) -> StorageConfig {
    let kinds = vec![KindSpec::new("t.sample", "")];
    StorageConfig { database: Some(dir.path().join("gds.db")), kinds, ..Default::default() }
}

fn record(seq: u64, run: u32) -> Record {
    Record {
        seq,
        run,
        ground_time: Timestamp(seq as i64),
        kind: "t.sample".into(),
        flight_time: Some(groundkit_core::FlightTime { base: 2, context: 1, seconds: u32::MAX, microseconds: 999_999 }),
        id: Some(u32::MAX),
        entity: Some("e".into()),
        stored: true,
        raw: groundkit_core::bytes::Bytes::from_static(&[0, 255]),
        meta: groundkit_core::PacketMeta::default()
            .with("vc", groundkit_core::MetaValue::U64(u64::MAX))
            .with("station", groundkit_core::MetaValue::Text("x".into())),
        body: serde_json::json!({"big": "18446744073709551615", "nested": {"list": [1, 2.5, null, "é", 12.040816307067871, 1e-320, 0.1]}}),
    }
}

#[tokio::test]
async fn sqlite_storage_conforms() {
    let dir = tempfile::tempdir().unwrap();
    storage_conformance_with(make, config(&dir)).await;
}

#[tokio::test]
async fn sqlite_storage_keeps_runs_dictionaries_and_reservations() {
    let dir = tempfile::tempdir().unwrap();
    persistence_conformance(make, config(&dir)).await;
}

#[tokio::test]
async fn the_database_is_in_the_log_directory_unless_a_file_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    storage.open(&StorageConfig { run_dir: Some(dir.path().into()), ..Default::default() }).await.unwrap();
    assert!(dir.path().join("gds.db").is_file());
    let nowhere = make().open(&StorageConfig::default()).await.unwrap_err();
    assert!(matches!(nowhere, Error::Config(_)), "{nowhere}");
}

#[tokio::test]
async fn every_field_of_a_record_is_read_back_as_written() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let written = record(run.first_seq, run.run);
    storage.append(std::slice::from_ref(&written)).await.unwrap();
    assert_eq!(storage.query(&Query { limit: 10, ..Default::default() }).await.unwrap().records, [written]);
}

/// A `body` or a `meta` no GDS wrote is served as an error that names it, not as an empty value.
#[tokio::test]
async fn a_stored_body_that_is_not_json_or_meta_that_is_no_object_is_served_as_a_storage_error() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let written: Vec<Record> = (0..7).map(|n| record(run.first_seq + n, run.run)).collect();
    storage.append(&written).await.unwrap();
    storage.close().await.unwrap();
    drop(storage);
    let altered =
        [("body", "not json"), ("body", ""), ("body", "{\"a\":"), ("meta", "[]"), ("meta", "x"), ("meta", "5")];
    let conn = rusqlite::Connection::open(dir.path().join("gds.db")).unwrap();
    for (n, (column, value)) in altered.iter().enumerate() {
        let seq = (run.first_seq + n as u64) as i64;
        conn.execute(&format!("UPDATE records SET {column} = ?1 WHERE seq = ?2"), rusqlite::params![value, seq])
            .unwrap();
    }
    drop(conn);
    for read_only in [true, false] {
        let storage = make();
        storage.open(&StorageConfig { read_only, ..config(&dir) }).await.unwrap();
        let read = storage.query(&Query { run: Some(run.run), limit: 10, ..Default::default() }).await.unwrap().records;
        for (n, (column, _)) in altered.iter().enumerate() {
            let mut expected = written[n].clone();
            match *column {
                "body" => expected.body = serde_json::json!({"storage_error": "the stored body is not JSON"}),
                _ => {
                    let text = groundkit_core::MetaValue::Text("the stored meta is not a JSON object".into());
                    expected.meta = groundkit_core::PacketMeta::default().with("storage_error", text);
                }
            }
            assert_eq!(read[n], expected, "{altered:?}[{n}]");
        }
        assert_eq!(read[6], written[6]);
        storage.close().await.unwrap();
    }
}

/// STO-10: the lock is on the file, so another name of a database in use is refused as well.
#[tokio::test]
async fn a_database_in_use_is_refused_under_every_name_of_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    storage.append(&[record(run.first_seq, run.run)]).await.unwrap();
    let database = dir.path().join("gds.db");
    let (symbolic, hard) = (dir.path().join("symbolic.db"), dir.path().join("hard.db"));
    std::os::unix::fs::symlink(&database, &symbolic).unwrap();
    std::fs::hard_link(&database, &hard).unwrap();
    for name in [&symbolic, &hard] {
        let other = StorageConfig { database: Some(name.clone()), ..config(&dir) };
        let refused = make().open(&other).await.expect_err("a second writer on the same file").to_string();
        let expected = format!("{}: the database is in use by another GDS", name.display());
        assert!(refused.ends_with(&expected), "{refused}");
    }
    // Read-only (`--replay`, `--read-only`) is not a writer and is not refused.
    let reader = make();
    reader.open(&StorageConfig { read_only: true, ..config(&dir) }).await.unwrap();
    assert_eq!(reader.query(&Query { limit: 10, ..Default::default() }).await.unwrap().records.len(), 1);
    reader.close().await.unwrap();
    // The first GDS is unharmed, and once it closed the file opens under any of its names.
    storage.append(&[record(run.first_seq + 1, run.run)]).await.unwrap();
    assert_eq!(storage.query(&Query { limit: 10, ..Default::default() }).await.unwrap().records.len(), 2);
    storage.close().await.unwrap();
    drop(storage);
    let again = make();
    let next = again.open(&StorageConfig { database: Some(symbolic), ..config(&dir) }).await.unwrap();
    assert_eq!(next.run, run.run + 1);
}

/// STO-14: a sequence number stored with another record is an error, not a record dropped in silence.
#[tokio::test]
async fn a_sequence_number_stored_with_another_record_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let first = record(run.first_seq, run.run);
    storage.append(std::slice::from_ref(&first)).await.unwrap();
    storage.append(std::slice::from_ref(&first)).await.expect("the same record again is no conflict");

    let other = Record { ground_time: Timestamp(first.ground_time.0 + 1), ..first.clone() };
    let batch = [record(run.first_seq + 1, run.run), other, record(run.first_seq + 2, run.run)];
    let conflict = storage.append(&batch).await.expect_err("another record under a stored number").to_string();
    assert!(conflict.contains(&format!("sequence number {} is already stored", run.first_seq)), "{conflict}");
    // Nothing of the refused batch is stored, and the record stored first is as it was.
    let stored = storage.query(&Query { limit: 10, ..Default::default() }).await.unwrap().records;
    assert_eq!(stored, [first]);
    // Storage takes the next batch.
    storage.append(&[record(run.first_seq + 3, run.run)]).await.unwrap();
}

/// Records of 115 days at 10,000 a second: more than are numbered during one storage failure.
const LONG_FAILURE: u64 = 100_000_000_000;

/// STO-14: storage fails from the first record of the run until the stop.
#[tokio::test]
async fn a_run_after_a_long_storage_failure_reuses_no_sequence_number() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(&dir);
    let storage = make();
    let run = storage.open(&cfg).await.unwrap();
    // The pipeline numbers the last records of the failure; those before are not published one by one.
    let late = RunInfo { first_seq: run.first_seq + LONG_FAILURE, ..run };
    let records = Records::start(storage.clone(), &late, &cfg.kinds, Status::default());
    let mut live = records.subscribe(Filter::default(), None);
    // A closed database refuses every write.
    storage.close().await.unwrap();
    let mut delivered = 0;
    for _ in 0..10 {
        records.publish(NewRecord::new("t.sample", serde_json::json!({}))).await.unwrap();
        let record = live.next().await.unwrap();
        assert!(!record.stored);
        delivered = record.seq;
    }
    records.stop().await;

    let next = make().open(&cfg).await.unwrap();
    assert!(next.first_seq > delivered, "run 2 begins at {}, {delivered} was delivered", next.first_seq);
}

/// STO-14: a run that used what was reserved at its start reserves as much again.
#[tokio::test]
async fn a_run_reserves_sequence_numbers_for_a_long_storage_failure_as_it_goes() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(&dir);
    let storage = make();
    let run = storage.open(&cfg).await.unwrap();
    let late = RunInfo { first_seq: run.reserved_seq, ..run };
    let records = Records::start(storage.clone(), &late, &cfg.kinds, Status::default());
    let stored = records.publish(NewRecord::new("t.sample", serde_json::json!({}))).await.unwrap();
    records.flush().await;
    // Killed: the reservation is not given back.
    storage.close().await.unwrap();

    let next = make().open(&cfg).await.unwrap();
    let kept = next.first_seq - stored;
    assert!(kept > LONG_FAILURE, "{kept} numbers are kept for a storage failure after record {stored}");
}

#[tokio::test]
async fn a_database_in_use_is_refused_and_read_only_changes_no_byte() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    storage.append(&[record(run.first_seq, run.run)]).await.unwrap();
    // A second GDS on the same file (STO-10).
    let second = make().open(&config(&dir)).await.unwrap_err().to_string();
    assert!(second.ends_with("the database is in use by another GDS"), "{second}");
    storage.close().await.unwrap();
    drop(storage);

    let path = dir.path().join("gds.db");
    let files = || {
        let mut names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        names
    };
    assert_eq!(files(), ["gds.db"], "a closed database is one file");
    let before = std::fs::read(&path).unwrap();
    // First in a directory that cannot be written, where no file can be made, then in one that can:
    // there SQLite makes the two files with which a reader follows a GDS that starts on the database.
    use std::os::unix::fs::PermissionsExt;
    let followed: &[&str] =
        if cfg!(target_os = "macos") { &["gds.db"] } else { &["gds.db", "gds.db-shm", "gds.db-wal"] };
    for (mode, beside) in [(0o555, &["gds.db"][..]), (0o755, followed)] {
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
        // Root writes to a directory of any mode: the first case is then the second.
        let made =
            std::fs::write(dir.path().join("made"), "").and_then(|_| std::fs::remove_file(dir.path().join("made")));
        let beside = if made.is_ok() { followed } else { beside };
        let read_only = make();
        read_only.open(&StorageConfig { read_only: true, ..config(&dir) }).await.unwrap();
        assert_eq!(read_only.query(&Query { limit: 10, ..Default::default() }).await.unwrap().records.len(), 1);
        assert!(read_only.reserve(5_000_000).await.is_ok(), "ignored, not written");
        read_only.close().await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(files(), beside, "read-only creates no other file");
    }
    assert!(
        !std::fs::metadata(dir.path().join("gds.db-wal")).is_ok_and(|m| m.len() > 0),
        "nothing is written to the log"
    );

    // Read-only needs a database that exists and holds a run.
    let missing = StorageConfig { read_only: true, database: Some(dir.path().join("none.db")), ..Default::default() };
    assert!(make().open(&missing).await.unwrap_err().to_string().ends_with("no such database"));
    assert!(!dir.path().join("none.db").exists());
}

/// A GDS that is killed leaves its records in the write-ahead log: the database copied without it
/// holds no table, and the refusal says which file is missing.
#[tokio::test]
async fn a_database_copied_without_its_log_is_refused_with_the_name_of_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    storage.append(&[record(run.first_seq, run.run)]).await.unwrap();
    let copy = dir.path().join("copy.db");
    std::fs::copy(dir.path().join("gds.db"), &copy).unwrap();
    let before = std::fs::read(&copy).unwrap();
    let alone = StorageConfig { read_only: true, database: Some(copy.clone()), ..Default::default() };
    let refused = make().open(&alone).await.unwrap_err().to_string();
    assert!(refused.contains("copy.db: not a GDS database"), "{refused}");
    assert!(refused.contains("copy.db-wal"), "{refused}");
    assert_eq!(std::fs::read(&copy).unwrap(), before);

    // With the log beside it the copy is read.
    std::fs::copy(dir.path().join("gds.db-wal"), dir.path().join("copy.db-wal")).unwrap();
    let read = make();
    read.open(&alone).await.unwrap();
    assert_eq!(read.query(&Query { limit: 10, ..Default::default() }).await.unwrap().records.len(), 1);
    read.close().await.unwrap();
    storage.close().await.unwrap();

    // A database that never was in write-ahead mode has no log to name.
    let other = dir.path().join("other.db");
    rusqlite::Connection::open(&other).unwrap().execute_batch("CREATE TABLE t (a)").unwrap();
    let refused = make()
        .open(&StorageConfig { read_only: true, database: Some(other), ..Default::default() })
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.ends_with("other.db: not a GDS database"), "{refused}");
}

#[tokio::test]
async fn a_file_that_is_not_a_database_is_refused_by_name_and_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gds.db");
    std::fs::write(&path, b"not a database, but long enough to be read as a header ".repeat(40)).unwrap();
    let before = std::fs::read(&path).unwrap();
    for read_only in [false, true] {
        let refused = make().open(&StorageConfig { read_only, ..config(&dir) }).await.unwrap_err().to_string();
        assert!(refused.contains("gds.db"), "{refused}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

/// A view reads as a table and computes what it likes when it is read: one over `dictionaries` gave a
/// 900 MB dictionary, one joining `records` with itself a query that did not end.
#[tokio::test]
async fn a_database_that_holds_a_view_or_a_trigger_is_refused_by_name_and_left_as_it_is() {
    let hostile = [
        ("view", "ALTER TABLE records RENAME TO r; CREATE VIEW records AS SELECT a.* FROM r a, r b, r c, r d"),
        (
            "view",
            "ALTER TABLE dictionaries RENAME TO d; CREATE VIEW dictionaries AS SELECT hash, zeroblob(9) AS json FROM d",
        ),
        ("view", "CREATE VIEW other AS SELECT 1"),
        ("trigger", "CREATE TRIGGER t AFTER INSERT ON records BEGIN DELETE FROM runs; END"),
    ];
    for (object, statements) in hostile {
        let dir = tempfile::tempdir().unwrap();
        let storage = make();
        storage.open(&config(&dir)).await.unwrap();
        storage.close().await.unwrap();
        drop(storage);
        let path = dir.path().join("gds.db");
        rusqlite::Connection::open(&path).unwrap().execute_batch(statements).unwrap();
        let before = std::fs::read(&path).unwrap();
        for read_only in [true, false] {
            let opened = make().open(&StorageConfig { read_only, ..config(&dir) }).await;
            let refused = opened.map(|_| ()).expect_err(statements).to_string();
            assert!(refused.contains("gds.db") && refused.contains(&format!("holds the {object} ")), "{refused}");
            assert_eq!(std::fs::read(&path).unwrap(), before, "{statements}");
        }
    }
}

/// A table that is not as a GDS writes it made the routes that read it answer 500 for the whole run, and
/// a missing one was made again, empty, by a GDS that writes.
#[tokio::test]
async fn a_database_whose_tables_are_not_those_of_a_gds_is_refused_by_name_and_left_as_it_is() {
    let retyped = "CREATE TABLE r AS SELECT * FROM records; DROP TABLE records; ALTER TABLE r RENAME TO records";
    let hostile = [
        ("DROP TABLE records", "has no table `records`"),
        ("DROP TABLE runs", "has no table `runs`"),
        ("DROP TABLE dictionaries", "has no table `dictionaries`"),
        ("ALTER TABLE records DROP COLUMN body", "the table `records` has no column `body`"),
        ("ALTER TABLE records ADD COLUMN evil TEXT", "the table `records` has the column `evil`"),
        ("ALTER TABLE records RENAME COLUMN entity TO thing", "the table `records` has no column `entity`"),
        (retyped, "the column `seq` of the table `records` is `INT`, not `INTEGER PRIMARY KEY`"),
        (
            "DROP TABLE dictionaries; CREATE TABLE dictionaries (hash TEXT PRIMARY KEY, json BLOB) WITHOUT ROWID",
            "the column `json` of the table `dictionaries` is `BLOB`, not `BLOB NOT NULL`",
        ),
        (
            "DROP TABLE runs; CREATE TABLE runs (run INTEGER PRIMARY KEY, gds_version TEXT NOT NULL, \
             started INTEGER NOT NULL, dictionary_version TEXT NOT NULL, dictionary_hash TEXT NOT NULL, \
             plugins TEXT NOT NULL, first_seq INTEGER NOT NULL)",
            "the columns of the table `runs` are not in the order",
        ),
    ];
    for (statements, reason) in hostile {
        let dir = tempfile::tempdir().unwrap();
        let storage = make();
        storage.open(&config(&dir)).await.unwrap();
        storage.close().await.unwrap();
        drop(storage);
        let path = dir.path().join("gds.db");
        rusqlite::Connection::open(&path).unwrap().execute_batch(statements).unwrap();
        let before = std::fs::read(&path).unwrap();
        for read_only in [true, false] {
            let opened = make().open(&StorageConfig { read_only, ..config(&dir) }).await;
            let refused = opened.map(|_| ()).expect_err(statements).to_string();
            assert!(refused.contains("gds.db: not a database this GDS reads: "), "{refused}");
            assert!(refused.contains(reason) && refused.contains("it is left as it is"), "{refused}");
            assert_eq!(std::fs::read(&path).unwrap(), before, "{statements}");
        }
    }
    // The table of the schema version is the one that says a file is of a GDS: without it the file is
    // not made one by a GDS that writes, when it holds another of the tables.
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    storage.open(&config(&dir)).await.unwrap();
    storage.close().await.unwrap();
    drop(storage);
    let path = dir.path().join("gds.db");
    rusqlite::Connection::open(&path).unwrap().execute_batch("DROP TABLE meta").unwrap();
    let before = std::fs::read(&path).unwrap();
    for read_only in [true, false] {
        let opened = make().open(&StorageConfig { read_only, ..config(&dir) }).await;
        let refused = opened.map(|_| ()).expect_err("no table meta").to_string();
        assert!(refused.contains("gds.db") && refused.contains("not a"), "{refused}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    // A database that holds other tables and indexes beside those of the GDS is opened as before.
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    storage.open(&config(&dir)).await.unwrap();
    storage.close().await.unwrap();
    drop(storage);
    let own = "CREATE TABLE notes (text TEXT); CREATE INDEX records_entity ON records (entity)";
    rusqlite::Connection::open(dir.path().join("gds.db")).unwrap().execute_batch(own).unwrap();
    for read_only in [true, false] {
        let storage = make();
        storage.open(&StorageConfig { read_only, ..config(&dir) }).await.unwrap();
        storage.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_database_of_a_newer_gds_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    storage.open(&config(&dir)).await.unwrap();
    storage.close().await.unwrap();
    drop(storage);
    let conn = rusqlite::Connection::open(dir.path().join("gds.db")).unwrap();
    conn.execute("UPDATE meta SET value = 99 WHERE key = 'schema_version'", []).unwrap();
    drop(conn);
    for read_only in [false, true] {
        let refused = make().open(&StorageConfig { read_only, ..config(&dir) }).await.unwrap_err().to_string();
        assert!(refused.contains("written by a newer GDS (schema 99"), "{refused}");
    }
}

#[tokio::test]
async fn a_large_history_is_paged_without_reading_it_all() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let batch: Vec<Record> = (0..20_000).map(|n| record(run.first_seq + n, run.run)).collect();
    storage.append(&batch).await.unwrap();
    let started = std::time::Instant::now();
    let mut after = None;
    let mut pages = 0;
    for _ in 0..5 {
        let page = storage.query(&Query { limit: 100, after_seq: after, ..Default::default() }).await.unwrap();
        assert_eq!(page.records.len(), 100);
        after = page.next;
        pages += 1;
    }
    assert_eq!((pages, after), (5, Some(run.first_seq + 499)));
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
    assert_eq!(storage.latest(&Query { limit: 10, ..Default::default() }).await.unwrap().records.len(), 1);
}

#[tokio::test]
async fn a_filter_that_matches_little_reads_a_bounded_number_of_rows_a_page() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let kinds = vec![KindSpec { text_fields: &["/text"], ..KindSpec::new("t.sample", "") }];
    let run = storage.open(&StorageConfig { kinds, ..config(&dir) }).await.unwrap();
    // More rows than one page reads; only the last matches.
    let total = 100_050;
    let small = |n: u64| Record {
        seq: run.first_seq + n,
        run: run.run,
        ground_time: Timestamp(n as i64),
        kind: "t.sample".into(),
        flight_time: None,
        id: None,
        entity: None,
        stored: true,
        raw: Default::default(),
        meta: Default::default(),
        body: serde_json::json!({"text": if n + 1 == total { "needle" } else { "hay" }}),
    };
    for start in (0..total).step_by(10_000) {
        let batch: Vec<Record> = (start..total.min(start + 10_000)).map(small).collect();
        storage.append(&batch).await.unwrap();
    }
    let needle = |after_seq| Query { text: Some("needle".into()), limit: 10, after_seq, ..Default::default() };
    // The first page stops after 100,000 rows: nothing found yet, and a cursor to go on from.
    let first = storage.query(&needle(None)).await.unwrap();
    assert_eq!((first.records.len(), first.next), (0, Some(run.first_seq + 99_999)));
    let second = storage.query(&needle(first.next)).await.unwrap();
    assert_eq!((second.records.len(), second.next), (1, None));
    assert_eq!(second.records[0].seq, run.first_seq + total - 1);
}

#[tokio::test]
async fn a_damaged_database_is_refused_by_name_and_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gds.db");
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let batch: Vec<Record> = (0..2_000).map(|n| record(run.first_seq + n, run.run)).collect();
    storage.append(&batch).await.unwrap();
    storage.close().await.unwrap();
    drop(storage);
    // Pages of the middle of the file, overwritten: the header and the schema are intact.
    let mut bytes = std::fs::read(&path).unwrap();
    let middle = bytes.len() / 2 / 4096 * 4096;
    bytes[middle..middle + 8 * 4096].fill(0xA5);
    std::fs::write(&path, &bytes).unwrap();
    for read_only in [false, true] {
        let refused = make().open(&StorageConfig { read_only, ..config(&dir) }).await.unwrap_err();
        assert!(matches!(refused, Error::Config(_)), "{refused}");
        let refused = refused.to_string();
        assert!(refused.contains("gds.db: the database is damaged") && refused.contains("left as it is"), "{refused}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "neither repaired nor replaced");
    }
}

/// SQLite goes on writing to a file that is no longer at its path, and what it commits there is lost
/// with the file: such a commit is refused, so that the records are reported as not stored (STO-9).
#[tokio::test]
async fn a_database_no_longer_at_its_path_takes_no_record() {
    let top = tempfile::tempdir().unwrap();
    let (dir, moved) = (top.path().join("run"), top.path().join("moved"));
    let path = dir.join("gds.db");
    let opened = || async {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let storage = make();
        let cfg = StorageConfig { database: Some(path.clone()), ..config(&top) };
        let run = storage.open(&cfg).await.unwrap();
        storage.append(&[record(run.first_seq, run.run)]).await.unwrap();
        (storage, record(run.first_seq + 1, run.run))
    };
    let refused = |result: groundkit_core::Result<()>, why: &str| {
        let said = result.expect_err(why).to_string();
        assert!(said.contains(path.to_str().unwrap()) && said.contains(why), "{said}");
    };

    // The directory of the run removed, as by `rm -rf`.
    let (storage, next) = opened().await;
    std::fs::remove_dir_all(&dir).unwrap();
    refused(storage.append(std::slice::from_ref(&next)).await, "removed or renamed");
    drop(storage);

    // The database alone removed, the files beside it left.
    let (storage, next) = opened().await;
    std::fs::remove_file(&path).unwrap();
    refused(storage.append(std::slice::from_ref(&next)).await, "removed or renamed");
    drop(storage);

    // Another file put under its name.
    let (storage, next) = opened().await;
    std::fs::rename(&path, dir.join("kept")).unwrap();
    std::fs::write(&path, "").unwrap();
    refused(storage.append(std::slice::from_ref(&next)).await, "replaced by another");
    drop(storage);

    // The directory renamed: nothing is stored until it has its name again, and then it holds both records.
    let (storage, next) = opened().await;
    std::fs::rename(&dir, &moved).unwrap();
    refused(storage.append(std::slice::from_ref(&next)).await, "removed or renamed");
    std::fs::rename(&moved, &dir).unwrap();
    storage.append(std::slice::from_ref(&next)).await.unwrap();
    assert_eq!(storage.query(&Query { limit: 10, ..Default::default() }).await.unwrap().records.len(), 2);
    storage.close().await.unwrap();
}

/// SQLite writes on without an error to a database or a write-ahead log that someone emptied, and what is
/// stored then cannot be read (STO-9): the next commit is refused, and so is every read and commit after it.
#[tokio::test]
async fn a_database_or_a_log_made_shorter_takes_no_record_and_is_not_read_again() {
    for emptied in ["gds.db", "gds.db-wal"] {
        let dir = tempfile::tempdir().unwrap();
        // A run of an earlier GDS, as with `--database`: the file holds it once that GDS has stopped.
        let storage = make();
        let run = storage.open(&config(&dir)).await.unwrap();
        storage.append(&[record(run.first_seq, run.run)]).await.unwrap();
        storage.close().await.unwrap();

        let storage = make();
        let run = storage.open(&config(&dir)).await.unwrap();
        storage.append(&[record(run.first_seq, run.run)]).await.unwrap();
        let all = Query { limit: 10, all_runs: true, ..Default::default() };
        assert_eq!(storage.query(&all).await.unwrap().records.len(), 2);

        let file = dir.path().join(emptied);
        std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(0).unwrap();
        let refused = |said: Error| {
            assert!(matches!(said, Error::Storage(_)), "{said:?}");
            let said = said.to_string();
            assert!(said.contains(file.to_str().unwrap()) && said.contains("made shorter"), "{said}");
        };
        refused(storage.append(&[record(run.first_seq + 1, run.run)]).await.expect_err("a commit"));
        refused(storage.append(&[record(run.first_seq + 2, run.run)]).await.expect_err("a later commit"));
        refused(storage.query(&all).await.expect_err("a query"));
        refused(storage.latest(&all).await.expect_err("the latest"));
        refused(storage.runs().await.expect_err("the runs"));
        let _ = storage.close().await;
    }
}

/// SQLite moves the write-ahead log into the database many times in a long run, and starts the log again
/// from its beginning: neither file is made shorter by it, and no commit is refused.
#[tokio::test]
async fn a_run_long_enough_for_the_log_to_be_moved_into_the_database_is_stored_whole() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let size = |name: &str| std::fs::metadata(dir.path().join(name)).unwrap().len();
    let (mut seq, mut moved) = (run.first_seq, 0);
    // A commit a record, as a slow link gives: the log grows by pages, not by records.
    while moved < 3 {
        let before = size("gds.db");
        storage.append(&[record(seq, run.run)]).await.unwrap();
        seq += 1;
        moved += usize::from(size("gds.db") > before);
        assert!(seq < run.first_seq + 20_000, "the log was never moved into the database");
    }
    let all = Query { limit: 1, ..Default::default() };
    assert_eq!(storage.query(&all).await.unwrap().records.len(), 1);
    storage.append(&[record(seq, run.run)]).await.unwrap();
    storage.close().await.unwrap();
}

/// A read that SQLite refuses because the file is not a database any more is the failure of storage, not
/// of that request alone: the commits after it are refused, and the records are delivered unstored.
#[tokio::test]
async fn a_read_that_finds_the_database_damaged_fails_the_commits_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let records: Vec<Record> = (0..2000).map(|n| record(run.first_seq + n, run.run)).collect();
    storage.append(&records).await.unwrap();
    storage.close().await.unwrap();

    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    // Written over, at the same length: no file is shorter.
    let file = dir.path().join("gds.db");
    let length = std::fs::metadata(&file).unwrap().len() as usize;
    let mut database = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
    std::io::Write::write_all(&mut database, &vec![0x5a; length]).unwrap();
    drop(database);

    let all = Query { limit: 10, all_runs: true, ..Default::default() };
    let said = storage.query(&all).await.expect_err("a query of a file written over").to_string();
    assert!(said.contains("sqlite: ") && said.contains("is damaged"), "{said}");
    let next = storage.append(&[record(run.first_seq, run.run)]).await.expect_err("a commit after it");
    assert_eq!(next.to_string(), said);
    assert_eq!(storage.query(&all).await.expect_err("a later query").to_string(), said);
    let _ = storage.close().await;
}

/// The write-ahead log of a database that is no longer at its path would be applied, by the next program to
/// open it, to whatever database was put there: it is renamed, and the database put there keeps its records.
#[tokio::test]
async fn the_log_of_a_database_replaced_is_put_aside_and_the_other_database_keeps_its_records() {
    let top = tempfile::tempdir().unwrap();
    let records = |run: &groundkit_core::RunInfo, count: u64| -> Vec<Record> {
        (0..count).map(|n| record(run.first_seq + n, run.run)).collect()
    };
    // Another database, closed, of 300 records.
    let other = top.path().join("other.db");
    let cfg = StorageConfig { database: Some(other.clone()), ..config(&top) };
    let storage = make();
    let run = storage.open(&cfg).await.unwrap();
    storage.append(&records(&run, 300)).await.unwrap();
    storage.close().await.unwrap();

    let path = top.path().join("gds.db");
    let cfg = config(&top);
    let storage = make();
    let run = storage.open(&cfg).await.unwrap();
    storage.append(&records(&run, 50)).await.unwrap();
    std::fs::rename(&other, &path).unwrap();

    let next = record(run.first_seq + 50, run.run);
    let said = storage.append(std::slice::from_ref(&next)).await.unwrap_err().to_string();
    let aside = |suffix: &str| PathBuf::from(format!("{}.lost-run-1-{suffix}", path.display()));
    assert!(said.contains("replaced by another") && said.contains(aside("wal").to_str().unwrap()), "{said}");
    for suffix in ["wal", "shm"] {
        assert!(aside(suffix).exists(), "{suffix}");
        assert!(!PathBuf::from(format!("{}-{suffix}", path.display())).exists(), "{suffix}");
    }
    // The same answer from then on, and nothing more to rename.
    assert_eq!(storage.append(std::slice::from_ref(&next)).await.unwrap_err().to_string(), said);

    // What another program finds there, while this one still runs and after its end.
    let count = || {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.query_row("SELECT count(*) FROM records", [], |row| row.get::<_, i64>(0)).unwrap()
    };
    assert_eq!(count(), 300);
    drop(storage);
    assert_eq!(count(), 300);
}

/// No record may arrive between the replacement and the stop: the log is put aside at the stop as well,
/// or it would stay beside the other database for the next program to apply.
#[tokio::test]
async fn the_log_of_a_database_replaced_is_put_aside_at_the_stop_when_no_record_came_after() {
    let top = tempfile::tempdir().unwrap();
    let records = |run: &groundkit_core::RunInfo, count: u64| -> Vec<Record> {
        (0..count).map(|n| record(run.first_seq + n, run.run)).collect()
    };
    let other = top.path().join("other.db");
    let cfg = StorageConfig { database: Some(other.clone()), ..config(&top) };
    let storage = make();
    let run = storage.open(&cfg).await.unwrap();
    storage.append(&records(&run, 300)).await.unwrap();
    storage.close().await.unwrap();

    let path = top.path().join("gds.db");
    let beside = |suffix: &str| PathBuf::from(format!("{}-{suffix}", path.display()));
    let aside = |suffix: &str| PathBuf::from(format!("{}.lost-run-1-{suffix}", path.display()));
    let storage = make();
    let run = storage.open(&config(&top)).await.unwrap();
    storage.append(&records(&run, 50)).await.unwrap();
    let log = std::fs::read(beside("wal")).unwrap();
    std::fs::rename(&other, &path).unwrap();
    storage.close().await.unwrap();
    drop(storage);

    for suffix in ["wal", "shm"] {
        assert!(aside(suffix).exists(), "{suffix}");
        assert!(!beside(suffix).exists(), "{suffix}");
    }
    assert_eq!(std::fs::read(aside("wal")).unwrap(), log);
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(conn.query_row("SELECT count(*) FROM records", [], |row| row.get::<_, i64>(0)).unwrap(), 300);
}

/// A database given its name back after its log was put aside is not written to again: a commit would go to
/// a log that is no longer beside it.
#[tokio::test]
async fn a_database_whose_log_was_put_aside_takes_no_record_when_it_has_its_name_again() {
    let top = tempfile::tempdir().unwrap();
    let path = top.path().join("gds.db");
    let storage = make();
    let run = storage.open(&config(&top)).await.unwrap();
    storage.append(&[record(run.first_seq, run.run)]).await.unwrap();
    std::fs::rename(&path, top.path().join("kept")).unwrap();
    let next = record(run.first_seq + 1, run.run);
    let said = storage.append(std::slice::from_ref(&next)).await.unwrap_err().to_string();
    assert!(said.contains("removed or renamed") && said.contains("lost-run-1-wal"), "{said}");
    std::fs::rename(top.path().join("kept"), &path).unwrap();
    assert_eq!(storage.append(std::slice::from_ref(&next)).await.unwrap_err().to_string(), said);
}

/// A query with a text reads at most 100,000 rows for a page. The page that is full when it stops there
/// names the next one as any other does: rows remain unread.
#[tokio::test]
async fn a_page_filled_as_the_row_limit_is_reached_names_the_next_page() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let kinds = vec![KindSpec { text_fields: &["/text"], ..KindSpec::new("t.sample", "") }];
    let run = storage.open(&StorageConfig { kinds, ..config(&dir) }).await.unwrap();
    // Two matches: the 5th row, and the last one, beyond the rows the first page reads.
    let total: u64 = 100_050;
    let text = |n: u64| if n == 4 || n + 1 == total { "needle" } else { "hay" };
    let records: Vec<Record> = (0..total)
        .map(|n| Record { body: serde_json::json!({"text": text(n)}), ..record(run.first_seq + n, run.run) })
        .collect();
    for batch in records.chunks(10_000) {
        storage.append(batch).await.unwrap();
    }
    let (mut found, mut after_seq) = (Vec::new(), None);
    loop {
        let q = Query { text: Some("needle".into()), limit: 1, after_seq, ..Default::default() };
        let page = storage.query(&q).await.unwrap();
        found.extend(page.records.iter().map(|r| r.seq - run.first_seq));
        match page.next {
            Some(next) => after_seq = Some(next),
            None => break,
        }
    }
    assert_eq!(found, [4, total - 1]);
}

/// SQLite takes 32,766 variables in a statement: a longer list of identifiers is answered all the same.
#[tokio::test]
async fn a_query_with_more_identifiers_than_a_statement_binds_is_answered() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let records: Vec<Record> = [7, 40_000, 7]
        .iter()
        .zip(run.first_seq..)
        .map(|(id, seq)| Record { id: Some(*id), ..record(seq, run.run) })
        .collect();
    storage.append(&records).await.unwrap();
    let q = Query { ids: (0..40_000).collect(), limit: 10, ..Default::default() };
    assert_eq!(storage.query(&q).await.unwrap().records, [records[0].clone(), records[2].clone()]);
    assert_eq!(storage.latest(&q).await.unwrap().records, [records[2].clone()]);
}

/// STO-15: an index that no longer agrees with its table is damage too. One byte of a stored kind is
/// changed, in the table or in an index: a query by kind would miss records the table holds.
#[tokio::test]
async fn a_database_whose_index_differs_from_its_table_is_refused_read_only_and_after_an_unclean_stop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gds.db");
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let batch: Vec<Record> = (0..40).map(|n| record(run.first_seq + n, run.run)).collect();
    storage.append(&batch).await.unwrap();
    storage.close().await.unwrap();
    drop(storage);
    let whole = std::fs::read(&path).unwrap();
    let kind = b"t.sample";
    let places: Vec<usize> =
        whole.windows(kind.len()).enumerate().filter(|(_, w)| w == kind).map(|(at, _)| at).collect();
    let damaged = |at: usize| {
        let mut bytes = whole.clone();
        bytes[at + kind.len() - 1] = b'f';
        bytes
    };
    let by_kind = Query { all_runs: true, limit: 100, kinds: vec!["t.sample".into()], ..Default::default() };
    let mut refused = Vec::new();
    for at in &places {
        std::fs::write(&path, damaged(*at)).unwrap();
        let replay = make();
        match replay.open(&StorageConfig { read_only: true, ..config(&dir) }).await {
            // A copy of the kind that a page no longer uses: the file reads as before.
            Ok(_) => assert_eq!(replay.query(&by_kind).await.unwrap().records.len(), 40, "byte {at}"),
            Err(e) => {
                let e = e.to_string();
                assert!(e.contains("gds.db: the database is damaged") && e.contains("left as it is"), "{e}");
                refused.push(*at);
            }
        }
    }
    // The kind of each record is once in the table and once in each of two indexes.
    assert_eq!(refused.len(), 120, "of {} places", places.len());

    // A GDS that was killed leaves its write-ahead log: the files copied while it runs are that state.
    std::fs::write(&path, damaged(refused[0])).unwrap();
    let running = make();
    let next = running.open(&config(&dir)).await.expect("the short check of a database that was closed properly");
    running.append(&[record(next.first_seq, next.run)]).await.unwrap();
    let killed = tempfile::tempdir().unwrap();
    for name in ["gds.db", "gds.db-wal"] {
        std::fs::copy(dir.path().join(name), killed.path().join(name)).unwrap();
    }
    let refused = make().open(&config(&killed)).await.expect_err("an unclean stop is checked in full").to_string();
    assert!(refused.contains("gds.db: the database is damaged"), "{refused}");
}

/// A replay does not keep a GDS from starting on its database, and goes on answering with what is in
/// the file while that GDS deletes runs and writes its own. Not on macOS (known-limitations.md).
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_replay_follows_a_gds_that_starts_on_its_database() {
    let dir = tempfile::tempdir().unwrap();
    let text = |seq: u64| serde_json::json!({"text": format!("{seq:0600}")});
    let fill = |storage: Arc<dyn Storage>, run: groundkit_core::RunInfo| async move {
        for start in (0..20_000).step_by(1_000) {
            let batch: Vec<Record> = (start..start + 1_000)
                .map(|n| Record { body: text(run.first_seq + n), ..record(run.first_seq + n, run.run) })
                .collect();
            storage.append(&batch).await.unwrap();
        }
    };
    let first = make();
    let run = first.open(&config(&dir)).await.unwrap();
    fill(first.clone(), run.clone()).await;
    first.close().await.unwrap();
    drop(first);

    let replay = make();
    replay.open(&StorageConfig { read_only: true, ..config(&dir) }).await.unwrap();
    let all = Query { all_runs: true, limit: 10, ..Default::default() };
    assert_eq!(replay.query(&all).await.unwrap().records.len(), 10);

    let second = make();
    let mut cfg = config(&dir);
    cfg.options.set("keep-runs", "1");
    let next = second.open(&cfg).await.expect("a replay does not keep a GDS from starting");
    fill(second.clone(), next.clone()).await;
    assert_eq!(replay.query(&all).await.unwrap().records[0].seq, next.first_seq, "read while the GDS writes");
    // A GDS that stops properly leaves its records in the file itself, an open replay or not.
    second.close().await.unwrap();
    assert_eq!(
        std::fs::metadata(dir.path().join("gds.db-wal")).unwrap().len(),
        0,
        "the log was not folded into the file"
    );
    let alone = tempfile::tempdir().unwrap();
    std::fs::copy(dir.path().join("gds.db"), alone.path().join("gds.db")).unwrap();
    let copy = make();
    let last = copy.open(&StorageConfig { read_only: true, ..config(&alone) }).await.unwrap();
    assert_eq!(last.run, next.run, "the file alone holds the run of the GDS that stopped");
    copy.close().await.unwrap();

    for after in (0..20_000).step_by(500) {
        for first_seq in [run.first_seq, next.first_seq] {
            let query = Query { after_seq: Some(first_seq + after), ..all.clone() };
            let page = replay.query(&query).await.unwrap_or_else(|e| panic!("after {}: {e}", first_seq + after));
            let other: Vec<u64> = page.records.iter().filter(|r| r.body != text(r.seq)).map(|r| r.seq).collect();
            assert!(other.is_empty(), "records with the body of another: {other:?}");
        }
    }
    let runs: Vec<u32> = replay.runs().await.unwrap().iter().map(|r| r.run).collect();
    assert_eq!(runs, [next.run], "the run deleted by the GDS that started is no longer listed");
    assert_eq!(replay.query(&all).await.unwrap().records[0].seq, next.first_seq);
}

/// One value that is not of the type a GDS writes fails every page that reaches its row, for as long as
/// the GDS runs, and the integrity check of SQLite does not see it.
#[tokio::test]
async fn a_database_with_a_value_a_gds_does_not_write_is_refused_by_name_and_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gds.db");
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let plain = Record { flight_time: None, id: None, entity: None, ..record(run.first_seq + 5, run.run) };
    let mut batch: Vec<Record> = (0..5).map(|n| record(run.first_seq + n, run.run)).collect();
    batch.push(plain);
    storage.append(&batch).await.unwrap();
    storage.close().await.unwrap();
    drop(storage);
    let sound = std::fs::read(&path).unwrap();
    for (statement, reason) in [
        ("UPDATE records SET id = -1 WHERE seq = 3", "the record 3 has an `id`"),
        ("UPDATE records SET id = 4294967296 WHERE seq = 3", "the record 3 has an `id`"),
        ("UPDATE records SET id = 'one' WHERE seq = 3", "the record 3 has an `id`"),
        ("UPDATE records SET run = 4294967296 WHERE seq = 3", "the record 3 has a `run`"),
        ("UPDATE records SET seq = -3 WHERE seq = 3", "the record -3 has a `seq`"),
        ("UPDATE records SET raw = 'text' WHERE seq = 3", "the record 3 has a `raw`"),
        ("UPDATE records SET kind = CAST(x'ff' AS TEXT) WHERE seq = 3", "the record 3 has a `kind`"),
        ("UPDATE records SET kind = x'00' WHERE seq = 3", "the record 3 has a `kind`"),
        ("UPDATE records SET entity = x'07' WHERE seq = 3", "the record 3 has an `entity`"),
        ("UPDATE records SET ground_time = 'now' WHERE seq = 3", "the record 3 has a `ground_time`"),
        ("UPDATE records SET ground_time = 1.5 WHERE seq = 3", "the record 3 has a `ground_time`"),
        ("UPDATE records SET flight_base = 2 WHERE seq = 6", "the record 6 has a `flight_context`"),
        ("UPDATE records SET flight_seconds = -1 WHERE seq = 3", "the record 3 has a `flight_seconds`"),
        ("UPDATE records SET flight_microseconds = NULL WHERE seq = 3", "the record 3 has a `flight_microseconds`"),
        ("UPDATE records SET meta = x'7b7d' WHERE seq = 3", "the record 3 has a `meta`"),
        ("UPDATE records SET body = CAST(x'22c322' AS TEXT) WHERE seq = 3", "the record 3 has a `body`"),
        ("UPDATE runs SET started = 'now'", "the run 1 has a `started`"),
        ("UPDATE runs SET run = 4294967296", "the run 4294967296 has a `run`"),
        ("UPDATE runs SET plugins = x'05'", "the run 1 has a `plugins`"),
        ("UPDATE runs SET first_seq = -1", "the run 1 has a `first_seq`"),
        ("UPDATE dictionaries SET json = 'text'", "a dictionary has a `json`"),
        ("UPDATE meta SET value = 'abc' WHERE key = 'reserved_seq'", "the table `meta` has a `reserved_seq`"),
        ("UPDATE meta SET value = -1 WHERE key = 'reserved_seq'", "the table `meta` has a `reserved_seq`"),
        ("UPDATE meta SET value = -9223372036854775808 WHERE key = 'reserved_seq'", "`meta` has a `reserved_seq`"),
        ("UPDATE meta SET value = 1.5 WHERE key = 'schema_version'", "the table `meta` has a `schema_version`"),
        ("UPDATE meta SET value = x'02' WHERE key = 'schema_version'", "the table `meta` has a `schema_version`"),
        ("UPDATE meta SET value = -2 WHERE key = 'schema_version'", "the table `meta` has a `schema_version`"),
    ] {
        std::fs::write(&path, &sound).unwrap();
        rusqlite::Connection::open(&path).unwrap().execute_batch(statement).unwrap();
        let before = std::fs::read(&path).unwrap();
        for read_only in [true, false] {
            let opened = make().open(&StorageConfig { read_only, ..config(&dir) }).await;
            let refused = opened.map(|_| ()).expect_err(statement);
            assert!(matches!(refused, Error::Config(_)), "{statement}: {refused}");
            let refused = refused.to_string();
            assert!(refused.contains("gds.db: not a database this GDS reads: "), "{refused}");
            assert!(refused.contains(reason) && refused.contains("it is left as it is"), "{statement}: {refused}");
            assert_eq!(std::fs::read(&path).unwrap(), before, "{statement}");
        }
    }
    // Every value a GDS writes is accepted: the ends of each type, and the columns that may be empty.
    std::fs::write(&path, &sound).unwrap();
    for read_only in [true, false] {
        let storage = make();
        storage.open(&StorageConfig { read_only, ..config(&dir) }).await.unwrap();
        let page = storage.query(&Query { limit: 10, all_runs: true, ..Default::default() }).await.unwrap();
        assert_eq!(page.records, batch);
        storage.close().await.unwrap();
    }
}

/// SQLite holds a sequence number in 63 bits. A run that starts needs numbers after the last one reserved
/// or stored: a file that has none left is refused, and no record is stored under a negative number.
#[tokio::test]
async fn a_database_with_no_sequence_number_left_is_refused_by_name() {
    for (statement, left) in [
        ("UPDATE records SET seq = 9223372036854775807", false),
        ("UPDATE meta SET value = 9223372036854775807 WHERE key = 'reserved_seq'", false),
        ("UPDATE meta SET value = 9223371036854775808 WHERE key = 'reserved_seq'", false),
        ("UPDATE meta SET value = 9223371036854775807 WHERE key = 'reserved_seq'", true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gds.db");
        let storage = make();
        let run = storage.open(&config(&dir)).await.unwrap();
        storage.append(&[record(run.first_seq, run.run)]).await.unwrap();
        storage.close().await.unwrap();
        drop(storage);
        rusqlite::Connection::open(&path).unwrap().execute_batch(statement).unwrap();
        let before = std::fs::read(&path).unwrap();
        let storage = make();
        match storage.open(&config(&dir)).await {
            Ok(run) => {
                assert!(left, "{statement}: opened with first_seq {}", run.first_seq);
                assert!(run.first_seq <= run.reserved_seq && run.reserved_seq <= i64::MAX as u64, "{statement}");
                // What a client does that follows the run: the records after the last one it has.
                let next = record(run.first_seq, run.run);
                storage.append(std::slice::from_ref(&next)).await.unwrap();
                let after = Query { limit: 10, after_seq: Some(run.first_seq - 1), ..Default::default() };
                assert_eq!(storage.query(&after).await.unwrap().records, [next], "{statement}");
                // The numbers end at the last one SQLite holds: nothing is reserved or stored beyond it.
                let beyond = i64::MAX as u64 + 1;
                let refused = storage.reserve(beyond).await.expect_err(statement).to_string();
                assert!(refused.contains("gds.db") && refused.contains("sequence number"), "{refused}");
                let refused = storage.append(&[record(beyond, run.run)]).await.expect_err(statement).to_string();
                assert!(refused.contains("gds.db") && refused.contains("sequence number"), "{refused}");
                assert_eq!(storage.query(&after).await.unwrap().records.len(), 1, "{statement}");
                storage.close().await.unwrap();
            }
            Err(refused) => {
                assert!(!left, "{statement}: {refused}");
                assert!(matches!(refused, Error::Config(_)), "{statement}: {refused}");
                let refused = refused.to_string();
                assert!(refused.contains("gds.db: no sequence number is left for a run"), "{refused}");
                assert_eq!(std::fs::read(&path).unwrap(), before, "{statement}");
                // The runs it holds are still read.
                let storage = make();
                storage.open(&StorageConfig { read_only: true, ..config(&dir) }).await.unwrap();
                let page = storage.query(&Query { limit: 10, all_runs: true, ..Default::default() }).await.unwrap();
                assert_eq!(page.records.len(), 1, "{statement}");
                storage.close().await.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn the_status_of_the_store_is_its_size_and_the_room_left() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let mut cfg = config(&dir);
    let run = storage.open(&cfg).await.unwrap();
    let empty = storage.info().await.unwrap().unwrap();
    let batch: Vec<Record> = (0..2_000).map(|n| record(run.first_seq + n, run.run)).collect();
    storage.append(&batch).await.unwrap();
    let filled = storage.info().await.unwrap().unwrap();
    assert!(filled.size_bytes > empty.size_bytes + 100_000, "{empty:?} {filled:?}");
    assert!(filled.free_bytes > 0 && !filled.low_space, "{filled:?}");
    storage.close().await.unwrap();

    // More room asked for than any disk has: the status says that little is left.
    cfg.options.set("min-free-mb", "17592186044416");
    let storage = make();
    storage.open(&cfg).await.unwrap();
    assert!(storage.info().await.unwrap().unwrap().low_space);
}

#[tokio::test]
async fn keep_runs_deletes_the_older_runs_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(&dir);
    let mut firsts = Vec::new();
    for _ in 0..3 {
        let storage = make();
        let run = storage.open(&cfg).await.unwrap();
        storage.append(&[record(run.first_seq, run.run)]).await.unwrap();
        storage.close().await.unwrap();
        firsts.push(run.first_seq);
    }
    let all = Query { all_runs: true, limit: 10, ..Default::default() };
    cfg.options.set("keep-runs", "2");
    let storage = make();
    let run = storage.open(&cfg).await.unwrap();
    // Run 4 starts: it and run 3 are kept, with their records and dictionaries.
    assert_eq!(storage.runs().await.unwrap().iter().map(|r| r.run).collect::<Vec<_>>(), [3, 4]);
    let seqs: Vec<u64> = storage.query(&all).await.unwrap().records.iter().map(|r| r.seq).collect();
    assert_eq!(seqs, [firsts[2]]);
    assert!(storage.dictionary(3).await.unwrap().is_some());
    assert!(run.first_seq > firsts[2], "sequence numbers are not used again");
    storage.close().await.unwrap();

    for refused in ["0", "x"] {
        cfg.options.set("keep-runs", refused);
        let error = make().open(&cfg).await.unwrap_err().to_string();
        assert!(error.contains("keep-runs: "), "{error}");
    }
}

#[tokio::test]
async fn a_time_base_and_context_of_32_bits_are_read_back_as_written() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let mut written = record(run.first_seq, run.run);
    written.flight_time =
        Some(groundkit_core::FlightTime { base: u32::MAX, context: 65_535, seconds: 1000, microseconds: 500 });
    storage.append(std::slice::from_ref(&written)).await.unwrap();
    assert_eq!(storage.query(&Query { limit: 10, ..Default::default() }).await.unwrap().records, [written]);
}

fn plain(seq: u64, run: u32, kind: &str, id: Option<u32>, entity: Option<&str>) -> Record {
    Record {
        seq,
        run,
        ground_time: Timestamp(seq as i64),
        kind: kind.into(),
        flight_time: None,
        id,
        entity: entity.map(Into::into),
        stored: true,
        raw: Default::default(),
        meta: Default::default(),
        body: serde_json::json!({}),
    }
}

/// What `latest` must answer, from the records themselves.
fn latest_of(records: &[Record], q: &Query, current: u32) -> Vec<u64> {
    let mut latest = std::collections::BTreeMap::new();
    for r in records {
        let wanted = (q.kinds.is_empty() || q.kinds.contains(&r.kind))
            && (q.all_runs || r.run == q.run.unwrap_or(current))
            && q.after_seq.is_none_or(|after| r.seq > after)
            && q.before_seq.is_none_or(|before| r.seq < before)
            && (q.ids.is_empty() || r.id.is_some_and(|id| q.ids.contains(&id)))
            && q.time
                .is_none_or(|t| t.from.is_none_or(|f| r.ground_time >= f) && t.to.is_none_or(|to| r.ground_time < to));
        if wanted {
            let key = if r.kind == "t.state" {
                (r.kind.clone(), r.entity.clone(), None)
            } else {
                (r.kind.clone(), None, r.id)
            };
            latest.insert(key, r.seq);
        }
    }
    let mut seqs: Vec<u64> = latest.into_values().collect();
    seqs.sort();
    seqs
}

#[tokio::test]
async fn the_latest_records_are_those_of_the_run_the_kinds_the_identifiers_and_the_bounds_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let kinds = vec![
        KindSpec::new("t.sample", ""),
        KindSpec::new("t.other", ""),
        KindSpec { has_entities: true, ..KindSpec::new("t.state", "") },
    ];
    let cfg = StorageConfig { kinds, ..config(&dir) };
    let mut records = Vec::new();
    let mut current = 0;
    let mut storage = make();
    for _ in 0..3 {
        storage = make();
        let run = storage.open(&cfg).await.unwrap();
        current = run.run;
        // Identifiers that stop early, one without identifier, entities that share an identifier.
        let batch: Vec<Record> = (0..60u64)
            .map(|n| {
                let seq = run.first_seq + n;
                match n % 6 {
                    0 => plain(seq, run.run, "t.sample", Some(1), None),
                    1 if n < 20 => plain(seq, run.run, "t.sample", Some(2), None),
                    1 => plain(seq, run.run, "t.other", Some(1), None),
                    2 => plain(seq, run.run, "t.sample", None, None),
                    3 => plain(seq, run.run, "t.state", Some(7), Some("a")),
                    4 if n < 30 => plain(seq, run.run, "t.state", Some(7), Some("b")),
                    4 => plain(seq, run.run, "t.state", Some(8), None),
                    _ => plain(seq, run.run, "t.sample", Some(u32::MAX), None),
                }
            })
            .collect();
        storage.append(&batch).await.unwrap();
        records.extend(batch);
        if current < 3 {
            storage.close().await.unwrap();
        }
    }
    let middle = records[90].seq;
    let time = |from: Option<u64>, to: Option<u64>| {
        Some(groundkit_core::TimeRange { from: from.map(|t| Timestamp(t as i64)), to: to.map(|t| Timestamp(t as i64)) })
    };
    let all = Query { limit: 100, ..Default::default() };
    let queries = [
        all.clone(),
        Query { all_runs: true, ..all.clone() },
        Query { run: Some(1), ..all.clone() },
        Query { run: Some(2), kinds: vec!["t.sample".into()], ..all.clone() },
        Query { run: Some(9), ..all.clone() },
        Query { kinds: vec!["t.state".into(), "t.other".into()], all_runs: true, ..all.clone() },
        Query { kinds: vec!["t.none".into()], ..all.clone() },
        Query { kinds: vec!["t.sample".into(), "t.state".into(), "t.sample".into(), "t.state".into()], ..all.clone() },
        Query { ids: vec![1, 7], run: Some(2), ..all.clone() },
        Query { ids: vec![2, u32::MAX], ..all.clone() },
        Query { before_seq: Some(middle), all_runs: true, ..all.clone() },
        Query { after_seq: Some(middle), before_seq: Some(middle + 9), all_runs: true, ..all.clone() },
        Query { run: Some(2), before_seq: Some(middle), ..all.clone() },
        Query { time: time(Some(middle), None), run: Some(2), ..all.clone() },
        Query { time: time(None, Some(middle)), all_runs: true, ..all.clone() },
    ];
    for q in &queries {
        let page = storage.latest(q).await.unwrap();
        let seqs: Vec<u64> = page.records.iter().map(|r| r.seq).collect();
        assert_eq!(seqs, latest_of(&records, q, current), "{q:?}");
        assert_eq!(page.next, None, "{q:?}");
    }
    // A page of the answer: its start, and where it goes on.
    let two = storage.latest(&Query { limit: 2, ..all.clone() }).await.unwrap();
    let expected = latest_of(&records, &all, current);
    assert_eq!(two.records.iter().map(|r| r.seq).collect::<Vec<_>>(), expected[..2]);
    assert_eq!(two.next, Some(expected[1]));
    storage.close().await.unwrap();

    // The same database without its indexes, as another tool may have made it, replayed.
    let database = rusqlite::Connection::open(dir.path().join("gds.db")).unwrap();
    database.execute_batch("DROP INDEX records_kind_id; DROP INDEX records_kind; DROP INDEX records_time").unwrap();
    drop(database);
    let replayed = make();
    let last = replayed.open(&StorageConfig { read_only: true, ..cfg }).await.unwrap();
    assert_eq!(last.run, current);
    for q in &queries {
        let page = replayed.latest(q).await.unwrap();
        let seqs: Vec<u64> = page.records.iter().map(|r| r.seq).collect();
        assert_eq!(seqs, latest_of(&records, q, current), "without index: {q:?}");
    }
}

#[tokio::test]
async fn the_latest_of_a_long_run_is_read_without_reading_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let storage = make();
    let run = storage.open(&config(&dir)).await.unwrap();
    let total = 400_000;
    for start in (0..total).step_by(20_000) {
        let batch: Vec<Record> = (start..start + 20_000)
            .map(|n| plain(run.first_seq + n, run.run, "t.sample", Some((n % 4) as u32), None))
            .collect();
        storage.append(&batch).await.unwrap();
    }
    let all = Query { limit: 10, ..Default::default() };
    // What reading every row of the run costs on this machine, to compare with.
    let started = std::time::Instant::now();
    let none = Query { text: Some("x".into()), after_seq: Some(run.first_seq + total - 100_000), ..all.clone() };
    assert!(storage.query(&none).await.unwrap().records.is_empty());
    let quarter_of_the_run = started.elapsed();
    // The best of three, so that a busy machine does not decide.
    let mut elapsed = std::time::Duration::MAX;
    let mut latest = storage.latest(&all).await.unwrap();
    for _ in 0..3 {
        let started = std::time::Instant::now();
        latest = storage.latest(&all).await.unwrap();
        elapsed = elapsed.min(started.elapsed());
    }
    let seqs: Vec<u64> = latest.records.iter().map(|r| r.seq).collect();
    assert_eq!(seqs, (total - 4..total).map(|n| run.first_seq + n).collect::<Vec<_>>());
    assert!(
        elapsed < quarter_of_the_run / 10,
        "latest took {elapsed:?}, a quarter of the run is read in {quarter_of_the_run:?}"
    );
}
