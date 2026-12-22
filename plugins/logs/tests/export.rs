//! `event.log`, `channel.log` and `command.log`: written when a run stops, by `export` from a database, and
//! what a failure leaves.

use groundkit_core::serde_json::json;
use groundkit_core::testing::{empty_dictionary, FakeGds};
use groundkit_core::{AfterStop, Config, Core, KindSpec, Manifest, NewRecord, Plugin, Registry, Result, StorageConfig};
use groundkit_logs::{export, LogsPlugin, EXPORTED};
use groundkit_storage_sqlite::SqliteStoragePlugin;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The kinds of the three files, which plugins of their own declare in the stock GDS.
struct Kinds;

impl Plugin for Kinds {
    fn manifest(&self) -> Manifest {
        Manifest { name: "kinds", version: "1", ..Default::default() }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        EXPORTED.iter().try_for_each(|(kind, _)| reg.add_kind(KindSpec::new(kind, "As the stock plugin has it")))
    }
}

fn config(logs: &Path) -> Config {
    Config { storage: "sqlite".into(), logs: Some(logs.to_path_buf()), ..FakeGds::config() }
}

/// A GDS on SQLite with a log directory that has stored `events` events, one channel and two commands, one
/// of them not sent; its run directory.
async fn run(logs: &Path, plugins: &[&dyn Plugin], events: usize) -> (Arc<Core>, PathBuf) {
    let plugins = [&[&SqliteStoragePlugin as &dyn Plugin, &Kinds], plugins].concat();
    let gds = FakeGds::start_with(&plugins, empty_dictionary(), config(logs)).await.unwrap();
    let publish = |kind, id, body| gds.core.records.publish(NewRecord { id: Some(id), ..NewRecord::new(kind, body) });
    for n in 0..events {
        let body = json!({"name": "a.b.E", "severity": "ACTIVITY_HI", "display_text": format!("event {n}")});
        publish("fprime.event", 16, body).await.unwrap();
    }
    publish("fprime.channel", 17, json!({"name": "a.b.C", "value": 2, "display_text": "2 V"})).await.unwrap();
    publish("fprime.command", 18, json!({"name": "a.b.DO", "args": {"n": 1}, "outcome": "sent"})).await.unwrap();
    publish("fprime.command", 18, json!({"name": "a.b.DO", "args": {"n": 2}, "outcome": "link_down"})).await.unwrap();
    gds.core.records.flush().await;
    let run_dir = gds.core.run_dir.clone().unwrap();
    (gds.core, run_dir)
}

/// The names in a directory, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// The lines of a file without their first column, the time the record was received.
fn lines(path: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap();
    text.lines().map(|line| line.split_once(',').unwrap().1.to_string()).collect()
}

/// The storage of a database opened to read, and the number of its last run.
async fn stored(database: &Path) -> (Arc<dyn groundkit_core::Storage>, u32) {
    let mut registry = Registry::new();
    registry.register(&SqliteStoragePlugin).unwrap();
    let storage = registry.storages["sqlite"].1.clone();
    let config = StorageConfig { database: Some(database.to_path_buf()), read_only: true, ..Default::default() };
    let run = storage.open(&config).await.unwrap().run;
    (storage, run)
}

#[tokio::test]
async fn a_run_that_stops_has_the_three_files_and_a_read_only_gds_writes_none() {
    let logs = tempfile::tempdir().unwrap();
    let (core, run_dir) = run(logs.path(), &[&LogsPlugin], 2).await;
    core.stop().await.unwrap();
    assert_eq!(names(&run_dir), ["channel.log", "command.log", "event.log", "gds.db", "raw.log"]);
    assert_eq!(lines(&run_dir.join("event.log")), [",a.b.E,16,ACTIVITY_HI,event 0", ",a.b.E,16,ACTIVITY_HI,event 1"]);
    assert_eq!(lines(&run_dir.join("channel.log")), [",a.b.C,17,2 V"]);
    assert_eq!(lines(&run_dir.join("command.log")), [r#",a.b.DO,18,{"n":1}"#]);

    // The same database served read-only, as `--replay` does: nothing is written beside it.
    for name in ["event.log", "channel.log", "command.log", "raw.log"] {
        std::fs::remove_file(run_dir.join(name)).unwrap();
    }
    let read_only = Config { database: Some(run_dir.join("gds.db")), read_only: true, ..config(logs.path()) };
    let plugins: [&dyn Plugin; 3] = [&SqliteStoragePlugin, &Kinds, &LogsPlugin];
    let gds = FakeGds::start_with(&plugins, empty_dictionary(), read_only).await.unwrap();
    gds.core.stop().await.unwrap();
    // SQLite's own files of a database that is read may be there.
    assert!(!names(&run_dir).iter().any(|name| name.contains(".log")), "{:?}", names(&run_dir));
}

#[tokio::test]
async fn a_stop_that_cannot_write_the_files_succeeds_and_leaves_none() {
    let logs = tempfile::tempdir().unwrap();
    let (core, run_dir) = run(logs.path(), &[&LogsPlugin], 2).await;
    // The name `channel.log` is written under is taken by a directory: the second file cannot be made.
    std::fs::create_dir(run_dir.join("channel.log.tmp")).unwrap();
    core.stop().await.unwrap();
    // The first file is removed on another thread.
    let wanted = ["channel.log.tmp", "gds.db", "raw.log"];
    let waited = Instant::now();
    while names(&run_dir) != wanted {
        assert!(waited.elapsed() < Duration::from_secs(30), "left in the run directory: {:?}", names(&run_dir));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// What a plugin does at the stop that never ends, and one that panics.
struct Stuck;

impl Plugin for Stuck {
    fn manifest(&self) -> Manifest {
        Manifest { name: "stuck", version: "1", ..Default::default() }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_after_stop(AfterStop { failed: "stuck", run: Arc::new(|_| Box::pin(std::future::pending())) });
        reg.add_after_stop(AfterStop {
            failed: "panics",
            run: Arc::new(|_| Box::pin(async { panic!("at the stop") })),
        });
        Ok(())
    }
}

#[tokio::test]
async fn a_stop_does_not_wait_for_what_a_plugin_does_after_it_beyond_its_time_and_does_not_fail() {
    let logs = tempfile::tempdir().unwrap();
    // The plugin that never ends is first: the export has no time left, and leaves no file.
    let (core, run_dir) = run(logs.path(), &[&Stuck, &LogsPlugin], 2).await;
    let began = Instant::now();
    core.stop().await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(4), "the stop took {:?}", began.elapsed());
    let waited = Instant::now();
    while names(&run_dir) != ["gds.db", "raw.log"] {
        assert!(waited.elapsed() < Duration::from_secs(30), "left in the run directory: {:?}", names(&run_dir));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn an_export_replaces_the_files_takes_the_run_asked_for_and_fails_whole() {
    let logs = tempfile::tempdir().unwrap();
    let database = logs.path().join("gds.db");
    // Two runs on one database: one event, then three.
    for events in [1, 3] {
        let config = Config { database: Some(database.clone()), ..config(logs.path()) };
        let plugins: [&dyn Plugin; 2] = [&SqliteStoragePlugin, &Kinds];
        let gds = FakeGds::start_with(&plugins, empty_dictionary(), config).await.unwrap();
        for n in 0..events {
            let body = json!({"name": "a.b.E", "severity": "ACTIVITY_HI", "display_text": format!("event {n}")});
            gds.core.records.publish(NewRecord { id: Some(16), ..NewRecord::new("fprime.event", body) }).await.unwrap();
        }
        gds.core.stop().await.unwrap();
    }
    let (storage, last) = stored(&database).await;
    let out = tempfile::tempdir().unwrap();
    assert_eq!(export(&*storage, last, out.path()).await.unwrap(), [3, 0, 0]);
    assert_eq!(lines(&out.path().join("event.log")).len(), 3);
    assert_eq!(export(&*storage, last - 1, out.path()).await.unwrap(), [1, 0, 0]);
    assert_eq!(lines(&out.path().join("event.log")), [",a.b.E,16,ACTIVITY_HI,event 0"]);
    assert_eq!(names(out.path()), ["channel.log", "command.log", "event.log"]);

    // A directory that is not there: an error that names the file, and no file.
    let missing = out.path().join("missing");
    let error = export(&*storage, last, &missing).await.unwrap_err().to_string();
    assert!(error.contains("missing/event.log.tmp"), "{error}");
    // A file that cannot take its name: the two written before it are removed, the earlier export is kept.
    std::fs::create_dir(out.path().join("command.log.tmp")).unwrap();
    export(&*storage, last, out.path()).await.unwrap_err();
    storage.close().await.unwrap();
    let wanted = ["channel.log", "command.log", "command.log.tmp", "event.log"];
    let waited = Instant::now();
    while names(out.path()) != wanted {
        assert!(waited.elapsed() < Duration::from_secs(30), "left: {:?}", names(out.path()));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(lines(&out.path().join("event.log")).len(), 1);
}
