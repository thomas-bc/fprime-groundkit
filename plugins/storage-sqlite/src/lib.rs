//! Storage `sqlite`: every run of a database file, with the dictionary of each run
//! (docs/architecture.md, "The pipeline"; requirements STO).
//!
//! One connection writes and a few read, all on blocking threads, so a slow disk never
//! holds a runtime thread and a query waits neither for a commit nor for another query.
//! The journal is the write-ahead log, synchronised at every commit: a batch survives a
//! killed process and a power loss once `append` returns.

use groundkit_core::bytes::Bytes;
use groundkit_core::serde_json::{self, Value};
use groundkit_core::{
    async_trait, Error, FlightTime, KindSpec, Manifest, MetaValue, OptionSpec, PacketMeta, Page, Plugin, PluginConfig,
    Query, Record, Registry, Result, RunInfo, Storage, StorageConfig, StorageInfo, Timestamp, RESERVE_BLOCK,
};
use rusqlite::types::Value as Sql;
use rusqlite::{params, params_from_iter, Connection, ErrorCode, OpenFlags, OptionalExtension};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// The changes of the tables since schema 1, in order: `MIGRATIONS[n - 1]` is the SQL that takes a
/// database of schema `n` to schema `n + 1`. To change the tables, change `SCHEMA` (what a new
/// database gets) and add the SQL here; `migrate` does the rest (STO-6).
const MIGRATIONS: &[&str] = &[];
/// Version of the tables below. A database with a higher one is refused.
const SCHEMA_VERSION: i64 = 1 + MIGRATIONS.len() as i64;
/// Connections that read: queries that run at the same time.
const READERS: usize = 4;
/// Rows one query with a field or text filter reads before it returns its page with a cursor:
/// such a filter is decided row by row, so this bounds the time and memory of one request.
const SCAN_LIMIT: usize = 100_000;

/// A longer list of identifiers is bound as one JSON value: SQLite takes 32,766 variables in a statement.
const MAX_LISTED_IDS: usize = 1000;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS dictionaries (hash TEXT PRIMARY KEY, json BLOB NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS runs (
    run INTEGER PRIMARY KEY,
    started INTEGER NOT NULL,
    gds_version TEXT NOT NULL,
    dictionary_version TEXT NOT NULL,
    dictionary_hash TEXT NOT NULL,
    plugins TEXT NOT NULL,
    first_seq INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS records (
    seq INTEGER PRIMARY KEY,
    run INTEGER NOT NULL,
    ground_time INTEGER NOT NULL,
    kind TEXT NOT NULL,
    id INTEGER,
    entity TEXT,
    flight_base INTEGER,
    flight_context INTEGER,
    flight_seconds INTEGER,
    flight_microseconds INTEGER,
    raw BLOB NOT NULL,
    meta TEXT NOT NULL,
    body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS records_kind ON records (kind, seq);
CREATE INDEX IF NOT EXISTS records_kind_id ON records (kind, id, seq);
CREATE INDEX IF NOT EXISTS records_time ON records (ground_time);
";

const COLUMNS: &str = "seq, run, ground_time, kind, id, entity, flight_base, flight_context, flight_seconds, \
                       flight_microseconds, raw, meta, body";

pub struct SqliteStoragePlugin;

impl Plugin for SqliteStoragePlugin {
    fn manifest(&self) -> Manifest {
        let option = |name, help, default| OptionSpec { name, help, default, secret: false };
        Manifest {
            name: "storage-sqlite",
            version: env!("CARGO_PKG_VERSION"),
            options: vec![
                option(
                    "keep-runs",
                    "Runs kept in a database given by --database, this one included; older runs are deleted at start (default: every run)",
                    None,
                ),
                option("min-free-mb", "Free disk space, in MiB, below which the status warns", Some("500")),
            ],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_option_check(Arc::new(|cfg, _| options(cfg).map(|_| ())));
        reg.add_storage("sqlite", Arc::new(SqliteStorage::default()))
    }
}

/// An open database.
struct Open {
    /// `None` when opened read-only.
    writer: Option<Mutex<Connection>>,
    readers: Vec<Mutex<Connection>>,
    path: PathBuf,
    /// The file written to, to notice that it is no longer at `path`; `None` when opened read-only.
    opened: Option<groundkit_core::OpenedFile>,
    /// The write-ahead log and its index beside it, by the suffix of their names.
    beside: Vec<(&'static str, groundkit_core::OpenedFile)>,
    /// Set once the files of `beside` were put aside: what a commit refuses with from then on.
    aside: Mutex<Option<String>>,
    /// Set once the database is damaged (an error of SQLite that says so, or a file shorter than what was
    /// written to it): what every read and every commit is refused with for the rest of the run.
    damaged: Mutex<Option<String>>,
    /// The sizes of the database and of its write-ahead log after the last commit. SQLite makes neither
    /// shorter during a run.
    sizes: Mutex<[u64; 2]>,
    /// Free space below which the status warns (STO-16).
    min_free_bytes: u64,
    kinds: HashMap<String, KindSpec>,
    /// The run records are written to, or the last run when read-only.
    run: u32,
    /// Held while the database is open for writing, so a second GDS is refused (STO-10).
    /// The last field: it is dropped after the connections.
    _lock: Option<FileLock>,
}

/// How SQLite locks the database. On macOS a lock of `FileLock` and those of SQLite are of one kind and
/// exclude each other, so SQLite itself keeps other processes out there (`unix-excl`).
const VFS: &str = if cfg!(target_os = "macos") { "unix-excl" } else { "unix" };

/// The device and inode of every database this process has open for writing.
static IN_USE: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// An advisory lock on the database file itself, so every name of the file (a symbolic link, a
/// hard link, another spelling of the path) meets the same lock (STO-10).
struct FileLock {
    _file: std::fs::File,
    key: (u64, u64),
}

impl FileLock {
    /// `None` when the file is open for writing, in this process or another.
    fn take(path: &Path) -> std::io::Result<Option<FileLock>> {
        use std::os::unix::fs::MetadataExt;
        let key = |m: std::fs::Metadata| (m.dev(), m.ino());
        // This process is asked before the file is opened: closing any descriptor of a file
        // releases the locks SQLite holds on it for the whole process.
        let mut in_use = locked(&IN_USE);
        if path.metadata().is_ok_and(|m| in_use.contains(&key(m))) {
            return Ok(None);
        }
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        if VFS == "unix" && file.try_lock().is_err() {
            return Ok(None);
        }
        let key = key(file.metadata()?);
        in_use.push(key);
        Ok(Some(FileLock { _file: file, key }))
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        locked(&IN_USE).retain(|key| *key != self.key);
    }
}

/// The open database, and what ends a query that is running on each of its readers.
#[derive(Default)]
pub struct SqliteStorage(Mutex<Option<Arc<Open>>>, Mutex<Vec<rusqlite::InterruptHandle>>);

/// How long `close` waits for the queries it ended to give their connections back.
const END_QUERIES: std::time::Duration = std::time::Duration::from_secs(1);

thread_local! {
    /// What SQLite said, on this thread, of a database it can no longer read; taken by `SqliteStorage::with`.
    static DAMAGE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn sql(e: rusqlite::Error) -> Error {
    // The file is not what SQLite wrote, or cannot be read: no later read or commit is to be trusted.
    let damage = [ErrorCode::DatabaseCorrupt, ErrorCode::NotADatabase, ErrorCode::SystemIoFailure];
    if e.sqlite_error_code().is_some_and(|code| damage.contains(&code)) {
        DAMAGE.with(|said| *said.borrow_mut() = Some(e.to_string()));
    }
    Error::storage(format!("sqlite: {e}"))
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the file is a database in write-ahead mode (bytes 18 and 19 of its header) with no log beside it.
fn log_is_absent(path: &Path) -> bool {
    use std::io::Read;
    let mut header = [0u8; 20];
    let in_wal_mode =
        std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut header)).is_ok() && header[18..20] == [2, 2];
    in_wal_mode && !has_wal(path)
}

/// The file of the database: the one given, or `gds.db` in the run's log directory (STO-3).
fn database_path(cfg: &StorageConfig) -> Result<PathBuf> {
    match (&cfg.database, &cfg.run_dir) {
        (Some(path), _) => Ok(path.clone()),
        (None, Some(dir)) => Ok(dir.join("gds.db")),
        (None, None) => Err(Error::Config("storage sqlite needs a database file or a log directory".into())),
    }
}

/// SQLite's settings for a file that may not be trusted (STO-13).
fn defend(conn: &Connection) -> rusqlite::Result<()> {
    conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    Ok(())
}

fn meta(conn: &Connection, key: &str) -> Result<Option<i64>> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| row.get(0)).optional().map_err(sql)
}

fn set_meta(conn: &Connection, key: &str, value: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
        params![key, value],
    )
    .map(|_| ())
    .map_err(sql)
}

/// Refuse a value of `meta` this GDS reads that is not a number from zero up, before the first one is read.
fn check_meta(conn: &Connection, path: &Path) -> Result<()> {
    let select = "SELECT key FROM meta WHERE key IN ('schema_version', 'reserved_seq') \
                  AND NOT (typeof(value) = 'integer' AND value >= 0) LIMIT 1";
    let found: rusqlite::Result<Option<String>> = conn.query_row(select, [], |row| row.get(0)).optional();
    match found.map_err(|e| Error::Config(format!("{}: {e}", path.display())))? {
        None => Ok(()),
        Some(key) => Err(not_written(path, "the table `meta`", &key)),
    }
}

fn not_written(path: &Path, row: &str, column: &str) -> Error {
    let a = if column.starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" };
    Error::Config(format!(
        "{}: not a database this GDS reads: {row} has {a} `{column}` that a GDS does not write; \
         it is left as it is: restore a copy or name another file",
        path.display()
    ))
}

/// The schema version of a GDS database; one of a newer GDS is refused.
fn schema_version(conn: &Connection, path: &Path) -> Result<i64> {
    match meta(conn, "schema_version")?.unwrap_or(SCHEMA_VERSION) {
        version if version > SCHEMA_VERSION => Err(Error::Config(format!(
            "{}: written by a newer GDS (schema {version}, this GDS knows schemas 1 to {SCHEMA_VERSION})",
            path.display()
        ))),
        version => Ok(version),
    }
}

/// Bring a database of an earlier schema to the current one with `steps` (`MIGRATIONS`), after
/// copying it to `<file>.bak` (STO-6). All steps are one transaction: a failure leaves the file as it was.
fn migrate(conn: &mut Connection, path: &Path, steps: &[&str]) -> Result<()> {
    let current = 1 + steps.len() as i64;
    let version = meta(conn, "schema_version")?.unwrap_or(current).clamp(1, current);
    if version == current {
        return Ok(());
    }
    let backup = PathBuf::from(format!("{}.bak", path.display()));
    let at = |e: &dyn std::fmt::Display| Error::Config(format!("{}: {e}", backup.display()));
    // Everything in the one file, so the copy is the whole database.
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").map_err(|e| at(&e))?;
    std::fs::copy(path, &backup).map_err(|e| at(&e))?;
    let tx = conn.transaction().map_err(sql)?;
    for step in &steps[version as usize - 1..] {
        tx.execute_batch(step).map_err(|e| Error::Config(format!("{}: migration failed: {e}", path.display())))?;
    }
    set_meta(&tx, "schema_version", current)?;
    tx.commit().map_err(sql)?;
    tracing::warn!(database = %path.display(), from = version, to = current, backup = %backup.display(), "database migrated");
    Ok(())
}

/// Whether a write-ahead log with content is beside the database: a GDS that stops properly leaves none.
fn has_wal(path: &Path) -> bool {
    PathBuf::from(format!("{}-wal", path.display())).metadata().is_ok_and(|m| m.len() > 0)
}

/// Refuse a damaged file by name (STO-15). The GDS never repairs or replaces a database.
/// `full` also compares every index with its table, which the short check does not.
fn check_integrity(conn: &Connection, path: &Path, full: bool) -> Result<()> {
    let check = if full { "PRAGMA integrity_check(1)" } else { "PRAGMA quick_check(1)" };
    if full {
        tracing::info!(database = %path.display(), "checking the database and its indexes; a large file takes time");
    }
    let found: rusqlite::Result<String> = conn.query_row(check, [], |row| row.get(0));
    match found {
        Ok(text) if text == "ok" => Ok(()),
        Ok(text) => Err(Error::Config(format!(
            "{}: the database is damaged ({text}); it is left as it is: restore a copy or name another file",
            path.display()
        ))),
        Err(e) => Err(Error::Config(format!("{}: {e}", path.display()))),
    }
}

/// Refuse a file that holds a view or a trigger: a GDS writes tables and indexes only, and a view named as
/// one of its tables computes what it likes, of any size and for any time, each time it is read.
fn tables_only(conn: &Connection, path: &Path) -> Result<()> {
    let other = "SELECT type, name FROM sqlite_schema WHERE type NOT IN ('table', 'index') LIMIT 1";
    let found: rusqlite::Result<Option<(String, String)>> =
        conn.query_row(other, [], |row| Ok((row.get(0)?, row.get(1)?))).optional();
    match found {
        Ok(None) => Ok(()),
        Ok(Some((object, name))) => Err(Error::Config(format!(
            "{}: not a database written by a GDS: it holds the {object} `{name}`",
            path.display()
        ))),
        Err(e) => Err(Error::Config(format!("{}: {e}", path.display()))),
    }
}

/// The tables of `SCHEMA`.
const TABLES: [&str; 4] = ["meta", "dictionaries", "runs", "records"];

/// The columns of a table, in order, each with its declaration (`TEXT NOT NULL`); none when there is no such table.
fn columns(conn: &Connection, table: &str) -> rusqlite::Result<Vec<(String, String)>> {
    let column = |row: &rusqlite::Row| {
        let (name, mut declared): (String, String) = (row.get("name")?, row.get("type")?);
        declared.make_ascii_uppercase();
        if row.get("notnull")? {
            declared.push_str(" NOT NULL");
        }
        if row.get::<_, i64>("pk")? != 0 {
            declared.push_str(" PRIMARY KEY");
        }
        Ok((name, declared))
    };
    conn.prepare("SELECT * FROM pragma_table_info(?1)")?.query_map([table], column)?.collect()
}

/// Refuse a file whose tables are not those of `SCHEMA`, with what differs: a query that names a column
/// which is not there, or reads one as a type it is not declared, fails each time for as long as the GDS runs.
/// A file that holds none of the tables is a new database when `new` is accepted.
fn check_tables(conn: &Connection, path: &Path, new: bool) -> Result<()> {
    let sqlite = |e: rusqlite::Error| Error::Config(format!("{}: {e}", path.display()));
    let written = Connection::open_in_memory().and_then(|written| written.execute_batch(SCHEMA).map(|()| written));
    let written = written.map_err(sqlite)?;
    let mut found = Vec::new();
    for table in TABLES {
        found.push((table, columns(conn, table).map_err(sqlite)?, columns(&written, table).map_err(sqlite)?));
    }
    if new && found.iter().all(|(_, columns, _)| columns.is_empty()) {
        return Ok(());
    }
    let differs = found.iter().find_map(|(table, found, written)| {
        let named = |columns: &[(String, String)], name: &str| columns.iter().find(|c| c.0 == name).cloned();
        if found.is_empty() {
            return Some(format!("it has no table `{table}`"));
        }
        for (name, declared) in written {
            match named(found, name) {
                None => return Some(format!("the table `{table}` has no column `{name}`")),
                Some((_, other)) if other != *declared => {
                    return Some(format!("the column `{name}` of the table `{table}` is `{other}`, not `{declared}`"))
                }
                Some(_) => {}
            }
        }
        if let Some((name, _)) = found.iter().find(|(name, _)| named(written, name).is_none()) {
            return Some(format!("the table `{table}` has the column `{name}`, which a GDS does not write"));
        }
        (found != written).then(|| format!("the columns of the table `{table}` are not in the order a GDS writes them"))
    });
    match differs {
        None => Ok(()),
        Some(differs) => Err(Error::Config(format!(
            "{}: not a database this GDS reads: {differs}; it is left as it is: restore a copy or name another file",
            path.display()
        ))),
    }
}

/// Refuse a file that holds a value a GDS does not write, with the row and the column: a number outside
/// its type, a text that is not UTF-8, a value of another type. SQLite keeps what it is given whatever the
/// column is declared, the integrity check does not look at it, and each page that reaches the row would
/// fail for as long as the GDS runs. One pass over the tables, which stops at the first such value.
fn check_values(conn: &Connection, path: &Path) -> Result<()> {
    use rusqlite::functions::FunctionFlags;
    let sqlite = |e: rusqlite::Error| Error::Config(format!("{}: {e}", path.display()));
    let text = |ctx: &mut rusqlite::functions::Context<'_>| {
        Ok(matches!(ctx.get_raw(0), rusqlite::types::ValueRef::Text(bytes) if std::str::from_utf8(bytes).is_ok()))
    };
    conn.create_scalar_function("gds_text", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, text)
        .map_err(sqlite)?;
    // Each is true for a value read without an error.
    let u32_ = |column: &str| format!("(typeof({column}) = 'integer' AND {column} BETWEEN 0 AND 4294967295)");
    let i64_ = |column: &str| format!("typeof({column}) = 'integer'");
    let seq = |column: &str| format!("(typeof({column}) = 'integer' AND {column} >= 0)");
    let text = |column: &str| format!("gds_text({column})");
    let blob = |column: &str| format!("typeof({column}) = 'blob'");
    let or_null = |read: String, column: &str| format!("({column} IS NULL OR {read})");
    // The time of the flight software is read only when it has a base.
    let time = |column: &str| or_null(u32_(column), "flight_base");
    let tables = [
        (
            "records",
            "'record ' || seq",
            vec![
                ("seq", seq("seq")),
                ("run", u32_("run")),
                ("ground_time", i64_("ground_time")),
                ("kind", text("kind")),
                ("id", or_null(u32_("id"), "id")),
                ("entity", or_null(text("entity"), "entity")),
                ("flight_base", time("flight_base")),
                ("flight_context", time("flight_context")),
                ("flight_seconds", time("flight_seconds")),
                ("flight_microseconds", time("flight_microseconds")),
                ("raw", blob("raw")),
                ("meta", text("meta")),
                ("body", text("body")),
            ],
        ),
        (
            "runs",
            "'run ' || run",
            vec![
                ("run", u32_("run")),
                ("started", i64_("started")),
                ("gds_version", text("gds_version")),
                ("dictionary_version", text("dictionary_version")),
                ("dictionary_hash", text("dictionary_hash")),
                ("plugins", text("plugins")),
                ("first_seq", seq("first_seq")),
            ],
        ),
        ("dictionaries", "'dictionary'", vec![("json", blob("json"))]),
    ];
    let selects = tables.iter().map(|(table, row, columns)| {
        let cases: String = columns.iter().map(|(name, read)| format!(" WHEN NOT {read} THEN '{name}'")).collect();
        format!("SELECT * FROM (SELECT {row}, CASE{cases} END AS other FROM {table} WHERE other IS NOT NULL LIMIT 1)")
    });
    let select = format!("{} LIMIT 1", selects.collect::<Vec<_>>().join(" UNION ALL "));
    let found: rusqlite::Result<Option<(String, String)>> =
        conn.query_row(&select, [], |row| Ok((row.get(0)?, row.get(1)?))).optional();
    conn.remove_function("gds_text", 1).map_err(sqlite)?;
    match found.map_err(sqlite)? {
        None => Ok(()),
        Some((row, column)) => {
            let article = if row.starts_with("dictionary") { "a" } else { "the" };
            Err(not_written(path, &format!("{article} {row}"), &column))
        }
    }
}

/// Delete the runs before the `keep` latest, with their records and dictionaries. The pages they
/// held are reused by new records; the file does not shrink.
fn delete_old_runs(conn: &Connection, last: u32, keep: u32) -> Result<()> {
    let oldest = last.saturating_sub(keep.saturating_sub(1));
    conn.execute("DELETE FROM records WHERE run < ?1", [oldest]).map_err(sql)?;
    let runs = conn.execute("DELETE FROM runs WHERE run < ?1", [oldest]).map_err(sql)?;
    conn.execute("DELETE FROM dictionaries WHERE hash NOT IN (SELECT dictionary_hash FROM runs)", []).map_err(sql)?;
    if runs > 0 {
        tracing::info!(runs, "old runs deleted from the database (keep-runs)");
    }
    Ok(())
}

/// `keep-runs` and `min-free-mb`, checked before anything is opened.
fn options(options: &PluginConfig) -> Result<(Option<u64>, u64)> {
    let keep_runs = options.parse_optional("keep-runs")?;
    if keep_runs == Some(0) {
        return Err(Error::Config("keep-runs: at least 1, the run that starts".into()));
    }
    Ok((keep_runs, options.parse_optional("min-free-mb")?.unwrap_or(0)))
}

fn readers(path: &Path, open: impl Fn() -> rusqlite::Result<Connection>) -> Result<Vec<Mutex<Connection>>> {
    let at = |e: rusqlite::Error| Error::Config(format!("{}: {e}", path.display()));
    (0..READERS).map(|_| open().and_then(|reader| defend(&reader).map(|_| Mutex::new(reader))).map_err(at)).collect()
}

fn run_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunInfo> {
    let plugins: String = row.get(5)?;
    Ok(RunInfo {
        run: row.get(0)?,
        started: Timestamp(row.get(1)?),
        gds_version: row.get(2)?,
        dictionary_version: row.get(3)?,
        dictionary_hash: row.get(4)?,
        plugins: serde_json::from_str(&plugins).unwrap_or_default(),
        first_seq: row.get::<_, i64>(6)? as u64,
        reserved_seq: 0,
    })
}

const RUN_COLUMNS: &str = "run, started, gds_version, dictionary_version, dictionary_hash, plugins, first_seq";

fn read_runs(conn: &Connection) -> Result<Vec<RunInfo>> {
    let reserved = meta(conn, "reserved_seq")?.unwrap_or(0) as u64;
    let mut statement = conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM runs ORDER BY run")).map_err(sql)?;
    let runs = statement.query_map([], run_from).map_err(sql)?;
    let mut runs = runs.collect::<rusqlite::Result<Vec<_>>>().map_err(sql)?;
    // Only the last run can still be given numbers.
    if let Some(last) = runs.last_mut() {
        last.reserved_seq = reserved;
    }
    Ok(runs)
}

/// The member that stands for a stored `body` or `meta` no GDS wrote: the record is served, and says so.
const STORAGE_ERROR: &str = "storage_error";
const BODY_NOT_JSON: &str = "the stored body is not JSON";
const META_NOT_OBJECT: &str = "the stored meta is not a JSON object";

/// How many records are served with [`STORAGE_ERROR`].
fn unreadable(conn: &Connection) -> Result<u64> {
    let object = "CASE WHEN json_valid(meta) THEN json_type(meta) = 'object' ELSE 0 END";
    let count = format!("SELECT count(*) FROM records WHERE NOT ifnull(json_valid(body), 0) OR NOT {object}");
    conn.query_row(&count, [], |row| row.get::<_, i64>(0)).map(|n| n as u64).map_err(sql)
}

fn warn_unreadable(conn: &Connection, path: &Path) -> Result<()> {
    // A replay opens its database twice, for the dictionary and for the records: one warning.
    static WARNED: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());
    let records = unreadable(conn)?;
    let warned = (path.to_path_buf(), records);
    if records > 0 && !locked(&WARNED).contains(&warned) {
        locked(&WARNED).push(warned);
        tracing::warn!(
            database = %path.display(),
            records,
            "records whose body is not JSON or whose meta is not a JSON object: each is served with `storage_error` in its place"
        );
    }
    Ok(())
}

fn record_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<Record> {
    let flight_time = match row.get::<_, Option<u32>>(6)? {
        Some(base) => Some(FlightTime { base, context: row.get(7)?, seconds: row.get(8)?, microseconds: row.get(9)? }),
        None => None,
    };
    let meta: String = row.get(11)?;
    let meta = serde_json::from_str::<BTreeMap<String, Value>>(&meta)
        .unwrap_or_else(|_| BTreeMap::from([(STORAGE_ERROR.to_string(), Value::from(META_NOT_OBJECT))]));
    let meta = meta.into_iter().filter_map(|(key, value)| match value {
        Value::String(text) => Some((key, MetaValue::Text(text))),
        other => other.as_u64().map(|n| (key, MetaValue::U64(n))),
    });
    let body: String = row.get(12)?;
    Ok(Record {
        seq: row.get::<_, i64>(0)? as u64,
        run: row.get(1)?,
        ground_time: Timestamp(row.get(2)?),
        kind: row.get(3)?,
        id: row.get(4)?,
        entity: row.get(5)?,
        flight_time,
        stored: true,
        raw: Bytes::from(row.get::<_, Vec<u8>>(10)?),
        meta: PacketMeta(meta.collect()),
        body: serde_json::from_str(&body).unwrap_or_else(|_| serde_json::json!({ STORAGE_ERROR: BODY_NOT_JSON })),
    })
}

fn meta_json(meta: &PacketMeta) -> String {
    let map: serde_json::Map<String, Value> = meta
        .0
        .iter()
        .map(|(key, value)| {
            let value = match value {
                MetaValue::U64(n) => Value::from(*n),
                MetaValue::Text(text) => Value::from(text.as_str()),
            };
            (key.clone(), value)
        })
        .collect();
    Value::Object(map).to_string()
}

impl Open {
    fn writable(cfg: &StorageConfig) -> Result<(Open, RunInfo)> {
        let path = database_path(cfg)?;
        let at = |e: &dyn std::fmt::Display| Error::Config(format!("{}: {e}", path.display()));
        let in_use = || at(&"the database is in use by another GDS");
        let Some(lock) = FileLock::take(&path).map_err(|e| at(&e))? else {
            return Err(in_use());
        };
        // Seen before SQLite opens the file: the last GDS on it did not stop properly.
        let unclean = has_wal(&path);
        let mut conn = Connection::open_with_flags_and_vfs(&path, OpenFlags::default(), VFS).map_err(|e| at(&e))?;
        defend(&conn).map_err(|e| at(&e))?;
        // The first access to the file: with `unix-excl`, where another process is met.
        conn.pragma_update(None, "journal_mode", "WAL").map_err(|e| match e.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy) if VFS == "unix-excl" => in_use(),
            _ => at(&e),
        })?;
        // Every commit is synchronised to the disk: what `append` returned for survives a killed
        // process and a power loss. The pipeline commits in batches, so this costs one
        // synchronisation a batch, not one a record.
        conn.pragma_update(None, "synchronous", "FULL").map_err(|e| at(&e))?;
        conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| at(&e))?;
        let (keep_runs, min_free_mb) = options(&cfg.options)?;
        tables_only(&conn, &path)?;
        let written = conn.prepare("SELECT 1 FROM meta").is_ok();
        if written {
            check_meta(&conn, &path)?;
            schema_version(&conn, &path)?;
            check_integrity(&conn, &path, unclean)?;
            migrate(&mut conn, &path, MIGRATIONS)?;
        }
        check_tables(&conn, &path, true)?;
        if written {
            check_values(&conn, &path)?;
            warn_unreadable(&conn, &path)?;
        }
        let tx = conn.transaction().map_err(sql)?;
        tx.execute_batch(SCHEMA).map_err(|e| at(&e))?;
        set_meta(&tx, "schema_version", SCHEMA_VERSION)?;
        // After everything reserved and everything stored: no number is used twice,
        // whatever happened to the run before (STO-14).
        let reserved = meta(&tx, "reserved_seq")?.unwrap_or(0);
        let stored: i64 = tx.query_row("SELECT ifnull(max(seq), 0) FROM records", [], |r| r.get(0)).map_err(sql)?;
        // SQLite holds a number in 63 bits: beyond them a record would be stored under a negative number.
        let last = reserved.max(stored);
        if last > i64::MAX - RESERVE_BLOCK as i64 {
            return Err(at(&format!(
                "no sequence number is left for a run (the last one is {last}); the runs it holds are read \
                 with --replay: name another file"
            )));
        }
        let first_seq = last as u64 + 1;
        let reserved_seq = first_seq - 1 + RESERVE_BLOCK;
        set_meta(&tx, "reserved_seq", reserved_seq as i64)?;
        let run: u32 = tx.query_row("SELECT ifnull(max(run), 0) + 1 FROM runs", [], |r| r.get(0)).map_err(sql)?;
        let info = RunInfo {
            run,
            started: Timestamp::now(),
            gds_version: cfg.gds_version.clone(),
            dictionary_version: cfg.dictionary_version.clone(),
            plugins: cfg.plugins.clone(),
            first_seq,
            reserved_seq,
            dictionary_hash: cfg.dictionary_hash.clone(),
        };
        tx.execute(
            "INSERT OR IGNORE INTO dictionaries (hash, json) VALUES (?1, ?2)",
            params![cfg.dictionary_hash, cfg.dictionary_json],
        )
        .map_err(sql)?;
        tx.execute(
            &format!("INSERT INTO runs ({RUN_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
            params![
                run,
                info.started.0,
                info.gds_version,
                info.dictionary_version,
                info.dictionary_hash,
                serde_json::to_string(&info.plugins).unwrap_or_default(),
                first_seq as i64,
            ],
        )
        .map_err(sql)?;
        if let Some(keep) = keep_runs {
            delete_old_runs(&tx, run, keep.min(u64::from(u32::MAX)) as u32)?;
        }
        tx.commit().map_err(sql)?;
        let readers =
            readers(&path, || Connection::open_with_flags_and_vfs(&path, OpenFlags::SQLITE_OPEN_READ_ONLY, VFS))?;
        tracing::info!(database = %path.display(), run, first_seq, "sqlite storage open");
        let opened = Some(groundkit_core::OpenedFile::at(&path).map_err(|e| at(&e))?);
        let beside = ["wal", "shm"]
            .into_iter()
            .filter_map(|suffix| {
                let file = PathBuf::from(format!("{}-{suffix}", path.display()));
                Some((suffix, groundkit_core::OpenedFile::at(&file).ok()?))
            })
            .collect();
        let open = Open {
            writer: Some(Mutex::new(conn)),
            readers,
            opened,
            beside,
            aside: Mutex::new(None),
            damaged: Mutex::new(None),
            sizes: Mutex::new([0; 2]),
            path,
            min_free_bytes: min_free_mb.saturating_mul(1024 * 1024),
            kinds: kinds(cfg),
            run,
            _lock: Some(lock),
        };
        open.written();
        Ok((open, info))
    }

    /// Opens the file as it is: no run begins and nothing is written (STO-12).
    fn read_only(cfg: &StorageConfig) -> Result<(Open, RunInfo)> {
        let path = database_path(cfg)?;
        let at = |e: &dyn std::fmt::Display| Error::Config(format!("{}: {e}", path.display()));
        if !path.is_file() {
            return Err(at(&"no such database"));
        }
        // The file is followed as it changes: a GDS may start on it. That needs SQLite's
        // shared-memory file beside the database, as does the write-ahead log of a killed GDS.
        let mut readers = readers(&path, || Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY))?;
        // Where that file cannot be made (a read-only directory), and with `unix-excl`, where a
        // reader would keep a GDS from starting, a database closed properly is opened as immutable.
        let follows = has_wal(&path)
            || VFS == "unix" && {
                let first = locked(&readers[0]).query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()));
                !matches!(
                    first.map_err(|e| e.sqlite_error_code()),
                    Err(Some(ErrorCode::ReadOnly | ErrorCode::CannotOpen))
                )
            };
        if !follows {
            let absolute = std::path::absolute(&path).map_err(|e| at(&e))?;
            let quoted = absolute.display().to_string().replace('%', "%25").replace('?', "%3f").replace('#', "%23");
            let name = format!("file:{quoted}?immutable=1");
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
            readers = self::readers(&path, || Connection::open_with_flags(&name, flags))?;
        }
        let last = {
            let reader = locked(&readers[0]);
            tables_only(&reader, &path)?;
            reader.prepare("SELECT 1 FROM meta").map_err(|_| match log_is_absent(&path) {
                true => at(&format!(
                    "not a GDS database: it holds no table, and what a GDS that was killed or still runs \
                     has stored is in {}-wal, which is not beside it: copy the two files together",
                    path.display()
                )),
                false => at(&"not a GDS database"),
            })?;
            check_meta(&reader, &path)?;
            let version = schema_version(&reader, &path)?;
            if version < SCHEMA_VERSION {
                let message = format!(
                    "schema {version} is older than this GDS reads (schema {SCHEMA_VERSION}); \
                     open the file once without --read-only to migrate it"
                );
                return Err(at(&message));
            }
            check_integrity(&reader, &path, true)?;
            check_tables(&reader, &path, false)?;
            check_values(&reader, &path)?;
            warn_unreadable(&reader, &path)?;
            read_runs(&reader)?.pop().ok_or_else(|| at(&"the database holds no run"))?
        };
        let open = Open {
            writer: None,
            readers,
            path,
            opened: None,
            beside: Vec::new(),
            aside: Mutex::new(None),
            damaged: Mutex::new(None),
            sizes: Mutex::new([0; 2]),
            min_free_bytes: 0,
            kinds: kinds(cfg),
            run: last.run,
            _lock: None,
        };
        Ok((open, last))
    }

    /// A connection that reads: a free one, or the first when every one is busy.
    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.readers.iter().find_map(|reader| reader.try_lock().ok()).unwrap_or_else(|| locked(&self.readers[0]))
    }

    /// The connection that writes. A write that is still running (a commit the pipeline gave up on)
    /// is an error, not a wait: writes never queue behind a disk that hangs.
    fn writer(&self) -> Result<MutexGuard<'_, Connection>> {
        let writer = self.writer.as_ref().ok_or_else(|| Error::storage("the database is open read-only"))?;
        match writer.try_lock() {
            Ok(conn) => Ok(conn),
            Err(std::sync::TryLockError::Poisoned(e)) => Ok(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => Err(Error::storage("the previous write has not finished")),
        }
    }

    fn info(&self) -> Result<StorageInfo> {
        let size = |file: PathBuf| file.metadata().map_or(0, |m| m.len());
        let size_bytes = size(self.path.clone()) + size(PathBuf::from(format!("{}-wal", self.path.display())));
        let directory = self.path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let room = rustix::fs::statvfs(directory).map_err(|e| Error::Io(e.into()))?;
        let free_bytes = room.f_bavail.saturating_mul(room.f_frsize);
        Ok(StorageInfo { size_bytes, free_bytes, low_space: free_bytes < self.min_free_bytes })
    }

    /// The database is no longer at its path, and its write-ahead log may still be: the next program to open
    /// what is at the path now would apply that log to it, and lose records of its own. The log and its index
    /// are renamed, when they are still the files of this storage, to names that no database reads; nothing
    /// is deleted. What was done, to say.
    fn put_aside(&self) -> Option<String> {
        let mut names = Vec::new();
        for (suffix, file) in &self.beside {
            if file.check().is_err() {
                continue;
            }
            let from = PathBuf::from(format!("{}-{suffix}", self.path.display()));
            let to = PathBuf::from(format!("{}.lost-run-{}-{suffix}", self.path.display(), self.run));
            match std::fs::rename(&from, &to) {
                Ok(()) => names.push(to.display().to_string()),
                Err(e) => tracing::warn!(file = %from.display(), error = %e, "not renamed"),
            }
        }
        (!names.is_empty())
            .then(|| format!("the write-ahead log of run {} is kept beside it as {}", self.run, names.join(" and ")))
    }

    fn files(&self) -> [PathBuf; 2] {
        [self.path.clone(), PathBuf::from(format!("{}-wal", self.path.display()))]
    }

    /// A commit ended: the files are not shorter than this from now on.
    fn written(&self) {
        let now = self.files().map(|file| file.metadata().map_or(0, |m| m.len()));
        let mut sizes = locked(&self.sizes);
        *sizes = [sizes[0].max(now[0]), sizes[1].max(now[1])];
    }

    /// SQLite writes on, without an error, to a database or a log that someone made shorter, and what it
    /// then holds cannot be read: a file shorter than after the last commit is damage, said before the next.
    fn shortened(&self) -> Result<()> {
        let sizes = *locked(&self.sizes);
        for (file, was) in self.files().into_iter().zip(sizes) {
            let Ok(now) = file.metadata().map(|m| m.len()) else { continue };
            if now < was {
                let said = format!("{}: the file was made shorter ({now} bytes for {was})", file.display());
                return Err(self.damage(said));
            }
        }
        Ok(())
    }

    /// The database is damaged: nothing reads or writes it again in this run. The error to answer with.
    fn damage(&self, said: String) -> Error {
        let mut damaged = locked(&self.damaged);
        let said = damaged.get_or_insert_with(|| {
            let said = format!("{said}; the database is damaged and is not read or written again in this run");
            tracing::error!(error = %said, "storage failed");
            said
        });
        Error::storage(&*said)
    }

    /// A sequence number as SQLite holds it, in 63 bits.
    fn seq(&self, seq: u64) -> Result<i64> {
        let beyond =
            |_| format!("{}: sequence number {seq} is beyond the last one a database holds", self.path.display());
        i64::try_from(seq).map_err(beyond).map_err(Error::storage)
    }

    fn append(&self, batch: &[Record]) -> Result<()> {
        // SQLite goes on writing to a file that was removed: a commit there is a record lost.
        if let Some(opened) = &self.opened {
            let mut aside = self.aside.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(said) = &*aside {
                return Err(Error::storage(said));
            }
            if let Err(e) = opened.check() {
                let Some(kept) = self.put_aside() else {
                    return Err(Error::storage(e));
                };
                // The log now has another name: this file is not written to again, even given its name back.
                return Err(Error::storage(aside.insert(format!("{e}; {kept}"))));
            }
        }
        if self.opened.is_some() {
            self.shortened()?;
        }
        let mut conn = self.writer()?;
        let tx = conn.transaction().map_err(sql)?;
        {
            // A record already stored is left as it is. A sequence number stored with another
            // record is an error: the batch is not stored and the caller reports it (STO-14).
            let insert =
                format!("INSERT OR IGNORE INTO records ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)");
            let mut insert = tx.prepare_cached(&insert).map_err(sql)?;
            let stored = format!("SELECT {COLUMNS} FROM records WHERE seq = ?");
            let mut stored = tx.prepare_cached(&stored).map_err(sql)?;
            for record in batch {
                let time = record.flight_time;
                let seq = self.seq(record.seq)?;
                let inserted = insert
                    .execute(params![
                        seq,
                        record.run,
                        record.ground_time.0,
                        record.kind,
                        record.id,
                        record.entity,
                        time.map(|t| t.base),
                        time.map(|t| t.context),
                        time.map(|t| t.seconds),
                        time.map(|t| t.microseconds),
                        record.raw.as_ref(),
                        meta_json(&record.meta),
                        record.body.to_string(),
                    ])
                    .map_err(sql)?;
                if inserted == 0 {
                    let existing = stored.query_row([seq], record_from).map_err(sql)?;
                    if existing != (Record { stored: true, ..record.clone() }) {
                        return Err(Error::storage(format!(
                            "sequence number {} is already stored with another record; is the database written \
                             by another GDS?",
                            record.seq
                        )));
                    }
                }
            }
        }
        tx.commit().map_err(sql)?;
        self.written();
        Ok(())
    }

    fn reserve(&self, through: u64) -> Result<()> {
        if self.writer.is_none() {
            return Ok(());
        }
        self.shortened()?;
        let through = self.seq(through)?;
        let conn = self.writer()?;
        // Never below what is stored: a number is not given twice.
        let stored: i64 = conn.query_row("SELECT ifnull(max(seq), 0) FROM records", [], |r| r.get(0)).map_err(sql)?;
        set_meta(&conn, "reserved_seq", stored.max(through))?;
        self.written();
        Ok(())
    }

    /// The conditions SQL can decide: kind, run, sequence number, identifier, ground time.
    fn conditions(&self, q: &Query) -> (String, Vec<Sql>) {
        let (mut clauses, mut values) = (vec!["1".to_string()], Vec::new());
        let mut list = |column: &str, items: Vec<Sql>| {
            if !items.is_empty() {
                clauses.push(format!("{column} IN ({})", vec!["?"; items.len()].join(", ")));
                values.extend(items);
            }
        };
        list("kind", q.kinds.iter().map(|k| Sql::Text(k.clone())).collect());
        let (ids, id_values) = among_ids(&q.ids);
        let (rest, more) = self.bounds(q);
        clauses.extend([ids, rest]);
        values.extend(id_values.into_iter().chain(more));
        (clauses.join(" AND "), values)
    }

    /// The conditions on the run, the sequence numbers and the ground time.
    fn bounds(&self, q: &Query) -> (String, Vec<Sql>) {
        let mut clauses = vec!["1".to_string()];
        let mut values: Vec<Sql> = Vec::new();
        let mut one = |clause: &str, value: i64, clauses: &mut Vec<String>| {
            clauses.push(clause.to_string());
            values.push(Sql::Integer(value));
        };
        if !q.all_runs {
            one("run = ?", q.run.unwrap_or(self.run) as i64, &mut clauses);
        }
        // Sequence numbers are stored as signed 64-bit integers.
        let seq = |n: u64| n.min(i64::MAX as u64) as i64;
        if let Some(after) = q.after_seq {
            one("seq > ?", seq(after), &mut clauses);
        }
        if let Some(before) = q.before_seq {
            one("seq < ?", seq(before), &mut clauses);
        }
        if let Some(time) = q.time {
            if let Some(from) = time.from {
                one("ground_time >= ?", from.0, &mut clauses);
            }
            if let Some(to) = time.to {
                one("ground_time < ?", to.0, &mut clauses);
            }
        }
        (clauses.join(" AND "), values)
    }

    /// Matching rows in `seq` order, at most `at_most`, and the last row read when the rows SQL
    /// selected were not all read. Field and text filters are decided by `Query::matches`, the same
    /// code every storage uses, on the rows SQL selected.
    fn select(
        &self,
        q: &Query,
        sql_text: &str,
        values: Vec<Sql>,
        at_most: usize,
    ) -> Result<(Vec<Record>, Option<u64>)> {
        let conn = self.reader();
        let mut statement = conn.prepare_cached(sql_text).map_err(sql)?;
        let mut rows = statement.query(params_from_iter(values)).map_err(sql)?;
        let mut records = Vec::new();
        let mut read = 0;
        while let Some(row) = rows.next().map_err(sql)? {
            let record = record_from(row).map_err(sql)?;
            let seq = record.seq;
            read += 1;
            if q.matches(&record, self.kinds.get(&record.kind), self.run) {
                records.push(record);
            }
            if records.len() >= at_most || read >= SCAN_LIMIT {
                return Ok((records, Some(seq)));
            }
        }
        Ok((records, None))
    }

    fn query(&self, q: &Query) -> Result<Page> {
        let limit = q.limit as usize;
        let (conditions, values) = self.conditions(q);
        let mut text = format!("SELECT {COLUMNS} FROM records WHERE {conditions} ORDER BY seq");
        if q.filters.is_empty() && q.text.is_none() {
            // One more than the page, to know whether there is a next page.
            text.push_str(&format!(" LIMIT {}", limit + 1));
        }
        let (records, stopped_at) = self.select(q, &text, values, limit + 1)?;
        let mut page = page(records, limit);
        // Not every row was read: the next page starts after the last one read.
        page.next = page.next.or(stopped_at);
        Ok(page)
    }

    /// Every matching row; for the current state, which is one row per entity or identifier.
    fn all(&self, q: &Query, sql_text: &str, values: Vec<Sql>) -> Result<Vec<Record>> {
        let conn = self.reader();
        let mut statement = conn.prepare_cached(sql_text).map_err(sql)?;
        let mut rows = statement.query(params_from_iter(values)).map_err(sql)?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let record = record_from(row).map_err(sql)?;
            if q.matches(&record, self.kinds.get(&record.kind), self.run) {
                records.push(record);
            }
        }
        Ok(records)
    }

    /// The kinds the query asks for, or those that have records: one index seek per kind.
    fn kinds_of(&self, q: &Query, indexed: bool) -> Result<Vec<String>> {
        if !q.kinds.is_empty() {
            let mut kinds = q.kinds.clone();
            kinds.sort();
            kinds.dedup();
            return Ok(kinds);
        }
        let text = match indexed {
            true => {
                "WITH RECURSIVE kinds(kind) AS (SELECT min(kind) FROM records UNION ALL \
                 SELECT (SELECT min(kind) FROM records WHERE kind > kinds.kind) FROM kinds WHERE kind IS NOT NULL) \
                 SELECT kind FROM kinds WHERE kind IS NOT NULL"
            }
            false => "SELECT DISTINCT kind FROM records",
        };
        let conn = self.reader();
        let mut statement = conn.prepare_cached(text).map_err(sql)?;
        let kinds = statement.query_map([], |row| row.get(0)).map_err(sql)?.collect::<rusqlite::Result<_>>();
        kinds.map_err(sql)
    }

    /// The sequence numbers a run may hold, from where it and the run after it begin: a condition
    /// the indexes decide, where `run = ?` alone reads every row from the newest back to the run.
    fn seq_range(&self, q: &Query) -> Result<(String, Vec<Sql>)> {
        if q.all_runs {
            return Ok(("1".to_string(), Vec::new()));
        }
        let run = q.run.unwrap_or(self.run) as i64;
        let conn = self.reader();
        let bound = |text: &str| -> Result<Option<i64>> {
            conn.query_row(text, [run], |row| row.get(0)).optional().map(Option::flatten).map_err(sql)
        };
        let first = bound("SELECT first_seq FROM runs WHERE run = ?")?.unwrap_or(i64::MAX);
        let next = bound("SELECT min(first_seq) FROM runs WHERE run > ?")?.unwrap_or(i64::MAX);
        Ok(("seq >= ? AND seq < ?".to_string(), vec![Sql::Integer(first), Sql::Integer(next)]))
    }

    /// The latest record per entity for kinds with entities, per identifier for the others, without
    /// field or text filter. For a kind without entities the time is that of its identifiers, not of
    /// its records: the identifiers, then the newest record of each, are index seeks (`records_kind_id`).
    fn latest_by_index(&self, q: &Query, entity_kinds: &[&str]) -> Result<Page> {
        let (bounds, bound_values) = self.bounds(q);
        let (range, range_values) = self.seq_range(q)?;
        let within = format!("{bounds} AND {range}");
        let within_values = || bound_values.iter().chain(&range_values).cloned();
        let (ids, id_values) = among_ids(&q.ids);
        let id_values = || id_values.iter().cloned();
        let unfiltered = Query { all_runs: true, limit: q.limit, ..Query::default() };
        // A database of another tool, replayed, may lack the index: its kinds are grouped instead.
        let columns =
            "SELECT group_concat(name) FROM (SELECT name FROM pragma_index_info('records_kind_id') ORDER BY seqno)";
        let columns: Option<String> = self.reader().query_row(columns, [], |row| row.get(0)).map_err(sql)?;
        let indexed = columns.as_deref() == Some("kind,id,seq");
        let mut records = Vec::new();
        for kind in self.kinds_of(q, indexed)? {
            let of_kind = Sql::Text(kind.clone());
            let by_entity = entity_kinds.contains(&kind.as_str());
            let (text, values): (String, Vec<Sql>) = if by_entity || !indexed {
                let text = format!(
                    "SELECT {COLUMNS} FROM records WHERE seq IN (SELECT max(seq) FROM records \
                     WHERE kind = ? AND {ids} AND {within} GROUP BY {key}) ORDER BY seq",
                    key = if by_entity { "entity" } else { "id" },
                );
                (text, std::iter::once(of_kind).chain(id_values()).chain(within_values()).collect())
            } else {
                let text = format!(
                    "WITH RECURSIVE ids(id) AS (\
                     SELECT min(id) FROM records INDEXED BY records_kind_id WHERE kind = ? UNION ALL \
                     SELECT (SELECT min(id) FROM records INDEXED BY records_kind_id WHERE kind = ? AND id > ids.id) \
                     FROM ids WHERE id IS NOT NULL) \
                     SELECT {COLUMNS} FROM records WHERE seq IN (\
                     SELECT (SELECT seq FROM records INDEXED BY records_kind_id WHERE kind = ? AND id = ids.id \
                     AND {within} ORDER BY seq DESC LIMIT 1) FROM ids WHERE id IS NOT NULL AND {ids} UNION ALL \
                     SELECT (SELECT seq FROM records INDEXED BY records_kind_id WHERE kind = ? AND id IS NULL \
                     AND {within} ORDER BY seq DESC LIMIT 1) WHERE {none}) ORDER BY seq",
                    none = if q.ids.is_empty() { "1" } else { "0" },
                );
                let values = [of_kind.clone(), of_kind.clone(), of_kind.clone()].into_iter();
                let values = values.chain(within_values()).chain(id_values()).chain([of_kind]).chain(within_values());
                (text, values.collect())
            };
            records.extend(self.all(&unfiltered, &text, values)?);
        }
        records.sort_by_key(|r| r.seq);
        Ok(page(records, q.limit as usize))
    }

    fn latest(&self, q: &Query) -> Result<Page> {
        let limit = q.limit as usize;
        let entity_kinds: Vec<&str> = self.kinds.values().filter(|k| k.has_entities).map(|k| k.id.as_str()).collect();
        if q.filters.is_empty() && q.text.is_none() {
            return self.latest_by_index(q, &entity_kinds);
        }
        // With field or text filters: the latest among the records that match them. Rows are read
        // newest first and one record is kept per entity or identifier, so the memory held is that
        // of the answer, not of the run.
        let (conditions, values) = self.conditions(q);
        let text = format!("SELECT {COLUMNS} FROM records WHERE {conditions} ORDER BY seq DESC");
        let conn = self.reader();
        let mut statement = conn.prepare_cached(&text).map_err(sql)?;
        let mut rows = statement.query(params_from_iter(values)).map_err(sql)?;
        let mut latest = BTreeMap::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let record = record_from(row).map_err(sql)?;
            let kind = self.kinds.get(&record.kind);
            if !q.matches(&record, kind, self.run) {
                continue;
            }
            let key = match kind.is_some_and(|k| k.has_entities) {
                true => (record.kind.clone(), record.entity.clone(), None),
                false => (record.kind.clone(), None, record.id),
            };
            latest.entry(key).or_insert(record);
        }
        let mut records: Vec<Record> = latest.into_values().collect();
        records.sort_by_key(|r| r.seq);
        Ok(page(records, limit))
    }
}

/// The condition that `id` is one of `ids`, and the values it binds. No identifier is no condition.
fn among_ids(ids: &[u32]) -> (String, Vec<Sql>) {
    match ids.len() {
        0 => ("1".to_string(), Vec::new()),
        1..=MAX_LISTED_IDS => (
            format!("id IN ({})", vec!["?"; ids.len()].join(", ")),
            ids.iter().map(|id| Sql::Integer(i64::from(*id))).collect(),
        ),
        _ => {
            let list = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
            ("id IN (SELECT value FROM json_each(?))".to_string(), vec![Sql::Text(format!("[{list}]"))])
        }
    }
}

fn kinds(cfg: &StorageConfig) -> HashMap<String, KindSpec> {
    cfg.kinds.iter().map(|k| (k.id.clone(), k.clone())).collect()
}

fn page(mut records: Vec<Record>, limit: usize) -> Page {
    let more = records.len() > limit;
    records.truncate(limit);
    Page { next: records.last().filter(|_| more).map(|r| r.seq), records }
}

impl SqliteStorage {
    /// Run `work` on the open database, on a blocking thread.
    async fn with<T: Send + 'static>(&self, work: impl FnOnce(&Open) -> Result<T> + Send + 'static) -> Result<T> {
        let open = locked(&self.0).clone().ok_or_else(|| Error::storage("storage is not open"))?;
        let work = move || {
            if let Some(said) = &*locked(&open.damaged) {
                return Err(Error::storage(said));
            }
            let _ = DAMAGE.take();
            let result = work(&open);
            match DAMAGE.take() {
                Some(said) => Err(open.damage(format!("{}: sqlite: {said}", open.path.display()))),
                None => result,
            }
        };
        tokio::task::spawn_blocking(work).await.map_err(|e| Error::Io(e.into()))?
    }
}

#[async_trait]
impl Storage for SqliteStorage {
    fn check(&self, cfg: &StorageConfig) -> Result<()> {
        let path = database_path(cfg)?;
        let at = |e: &dyn std::fmt::Display| Error::Config(format!("{}: {e}", path.display()));
        options(&cfg.options)?;
        match (cfg.read_only, &cfg.database) {
            (true, _) if !path.is_file() => Err(at(&"no such database")),
            (false, Some(path)) => groundkit_core::check_new_file(path).map_err(|e| at(&e)),
            // The database of a run is new, in a run directory that is new.
            _ => Ok(()),
        }
    }

    async fn open(&self, cfg: &StorageConfig) -> Result<RunInfo> {
        let cfg = cfg.clone();
        let opening = move || if cfg.read_only { Open::read_only(&cfg) } else { Open::writable(&cfg) };
        let (open, run) = tokio::task::spawn_blocking(opening).await.map_err(|e| Error::Io(e.into()))??;
        *locked(&self.1) = open.readers.iter().map(|reader| locked(reader).get_interrupt_handle()).collect();
        *locked(&self.0) = Some(Arc::new(open));
        Ok(run)
    }

    async fn append(&self, batch: &[Record]) -> Result<()> {
        let batch = batch.to_vec();
        self.with(move |open| open.append(&batch)).await
    }

    async fn reserve(&self, through: u64) -> Result<()> {
        self.with(move |open| open.reserve(through)).await
    }

    async fn dictionary(&self, run: u32) -> Result<Option<Vec<u8>>> {
        self.with(move |open| {
            let text = "SELECT json FROM dictionaries WHERE hash = (SELECT dictionary_hash FROM runs WHERE run = ?1)";
            open.reader().query_row(text, [run], |row| row.get(0)).optional().map_err(sql)
        })
        .await
    }

    async fn query(&self, q: &Query) -> Result<Page> {
        let q = q.clone();
        self.with(move |open| open.query(&q)).await
    }

    async fn latest(&self, q: &Query) -> Result<Page> {
        let q = q.clone();
        self.with(move |open| open.latest(&q)).await
    }

    async fn runs(&self) -> Result<Vec<RunInfo>> {
        self.with(|open| read_runs(&open.reader())).await
    }

    async fn info(&self) -> Result<Option<StorageInfo>> {
        self.with(|open| open.info().map(Some)).await
    }

    async fn close(&self) -> Result<()> {
        let Some(open) = locked(&self.0).take() else { return Ok(()) };
        // A query still running is ended, not waited for: it would keep the write-ahead log beside the file.
        // Again until its connection is back: a query about to begin is not ended by the first.
        let readers = std::mem::take(&mut *locked(&self.1));
        let waited = tokio::time::Instant::now();
        while Arc::strong_count(&open) > 1 && waited.elapsed() < END_QUERIES {
            readers.iter().for_each(|reader| reader.interrupt());
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        tokio::task::spawn_blocking(move || {
            // No record may have come since the database left its path: its log is put aside before the
            // stop too, or it would stay there for the next program to apply to another database.
            let left = open.opened.as_ref().and_then(|opened| opened.check().err());
            if let Some(e) = &left {
                if let Some(kept) = open.put_aside() {
                    tracing::error!(error = %format!("{e}; {kept}"), "storage failed at the stop");
                }
            }
            // The write-ahead log is folded into the file, so the file alone is the database:
            // a replay of another process, or a query still running here, keeps the log open.
            // A replay in the middle of a query is waited for 1 s, less than a stop gives storage:
            // past that the log keeps its content, which the next open reads.
            // A log put aside keeps its content: it is all that is left of its records.
            if let (None, Ok(writer)) = (&left, open.writer()) {
                let _ = writer.busy_timeout(std::time::Duration::from_secs(1));
                let _ = writer.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
            }
            // The reader goes first: the last connection to close is then the writer, which
            // removes the log. A query still running closes its connection when it ends.
            if let Ok(Open { writer, readers, .. }) = Arc::try_unwrap(open) {
                drop(readers);
                drop(writer);
            }
        })
        .await
        .map_err(Error::storage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(dir: &tempfile::TempDir) -> (PathBuf, Open) {
        let path = dir.path().join("gds.db");
        let cfg = StorageConfig { database: Some(path.clone()), ..Default::default() };
        (path, Open::writable(&cfg).unwrap().0)
    }

    /// LNK-14: a query still running when storage is closed is ended, and the file alone is the database.
    #[test]
    fn close_ends_a_query_that_is_still_running() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gds.db");
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let outcome = runtime.block_on(async {
            let storage = Arc::new(SqliteStorage::default());
            storage.open(&StorageConfig { database: Some(path.clone()), ..Default::default() }).await.unwrap();
            let (running, started) = tokio::sync::oneshot::channel();
            let reading = storage.clone();
            let query = tokio::spawn(async move {
                // It reads the database, then counts for ever.
                let endless = "WITH RECURSIVE n(i) AS (SELECT count(*) FROM runs UNION ALL SELECT i + 1 FROM n) \
                               SELECT count(*) FROM n";
                let count = move |open: &Open| {
                    let reader = open.reader();
                    let _ = running.send(());
                    reader.query_row(endless, [], |row| row.get::<_, i64>(0)).map_err(sql)
                };
                reading.with(count).await
            });
            started.await.unwrap();
            let closed = tokio::time::timeout(std::time::Duration::from_secs(3), storage.close()).await;
            let ended = match closed {
                Ok(_) => Some(query.await.unwrap().is_err()),
                Err(_) => None,
            };
            let mut left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
            left.sort();
            (closed.is_ok_and(|closed| closed.is_ok()), ended, left)
        });
        // Not `drop`, which would wait for a query that was not ended.
        runtime.shutdown_background();
        assert_eq!(outcome, (true, Some(true), vec![std::ffi::OsString::from("gds.db")]));
    }

    #[test]
    fn the_records_served_as_a_storage_error_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let (path, open) = opened(&dir);
        drop(open);
        let conn = Connection::open(&path).unwrap();
        assert_eq!(unreadable(&conn).unwrap(), 0);
        let values =
            [("{}", "{}"), ("null", "{\"a\": 1}"), ("not json", "{}"), ("", "{}"), ("1", "[]"), ("1", "x"), ("{", "5")];
        for (seq, (body, meta)) in values.iter().enumerate() {
            let insert = "INSERT INTO records (seq, run, ground_time, kind, raw, meta, body) VALUES (?1, 1, 0, 'k', x'', ?2, ?3)";
            conn.execute(insert, params![seq as i64 + 1, meta, body]).unwrap();
        }
        assert_eq!(unreadable(&conn).unwrap(), 5);
    }

    #[test]
    fn a_database_of_an_earlier_schema_is_copied_then_migrated() {
        let dir = tempfile::tempdir().unwrap();
        let (path, open) = opened(&dir);
        drop(open);
        let before = std::fs::read(&path).unwrap();
        let backup = dir.path().join("gds.db.bak");
        let mut conn = Connection::open(&path).unwrap();
        let version = |conn: &Connection| meta(conn, "schema_version").unwrap();

        // Nothing to do at the current schema: no copy.
        migrate(&mut conn, &path, MIGRATIONS).unwrap();
        assert!(!backup.exists());

        // A step that fails leaves the database and its version as they were.
        let steps = ["ALTER TABLE runs ADD COLUMN note TEXT", "ALTER TABLE absent ADD COLUMN x"];
        let failed = migrate(&mut conn, &path, &steps).unwrap_err().to_string();
        assert!(failed.contains("gds.db: migration failed"), "{failed}");
        assert_eq!(version(&conn), Some(1));
        assert!(conn.prepare("SELECT note FROM runs").is_err());

        // Two schemas later: both steps run, in order, and the file as it was is kept beside it.
        let steps = ["ALTER TABLE runs ADD COLUMN note TEXT", "UPDATE runs SET note = 'migrated'"];
        migrate(&mut conn, &path, &steps).unwrap();
        assert_eq!(version(&conn), Some(3));
        let note: String = conn.query_row("SELECT note FROM runs", [], |row| row.get(0)).unwrap();
        assert_eq!(note, "migrated");
        assert_eq!(std::fs::read(&backup).unwrap(), before);
        // From schema 2, only the second step runs.
        set_meta(&conn, "schema_version", 2).unwrap();
        conn.execute("UPDATE runs SET note = 'old'", []).unwrap();
        migrate(&mut conn, &path, &steps).unwrap();
        assert_eq!(version(&conn), Some(3));
    }

    #[test]
    fn a_query_does_not_wait_for_another_and_a_write_does_not_queue_behind_one_that_hangs() {
        let dir = tempfile::tempdir().unwrap();
        let (_, open) = opened(&dir);
        // Every connection but one is busy: the next query still gets one at once.
        let busy: Vec<_> = (1..READERS).map(|_| open.reader()).collect();
        assert!(open.runs_readable());
        drop(busy);

        let writing = open.writer().unwrap();
        let refused = open.append(&[]).unwrap_err().to_string();
        assert!(refused.contains("the previous write has not finished"), "{refused}");
        drop(writing);
        open.append(&[]).unwrap();
    }

    impl Open {
        fn runs_readable(&self) -> bool {
            read_runs(&self.reader()).is_ok_and(|runs| runs.len() == 1)
        }
    }
}
