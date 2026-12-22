//! The index of data products (DP-1, DP-5..8): files of the watched directory become
//! records of kind `fprime.data_product`, one entity per content hash, and are read
//! again and decoded on demand by the routes.

use crate::decode::{count_records, decode, read_header, DecodeOptions, DpError};
use crate::types::DpDictionary;
use crate::validate::{validate, HeaderSize, Invalid};
use crate::{OPTION_DIR, OPTION_MAX_BYTES, OPTION_MAX_RECORDS, OPTION_SETTLE_MS};
use groundkit_core::axum::extract::{Path as UrlPath, Query as UrlQuery, State};
use groundkit_core::axum::http::{header, StatusCode};
use groundkit_core::axum::response::{IntoResponse, Response};
use groundkit_core::axum::routing::get;
use groundkit_core::axum::{Json, Router};
use groundkit_core::serde_json::{json, Value};
use groundkit_core::{
    async_trait, ApiError, Context, FieldFilter, FieldSpec, FieldType, Filter, FlightTime, Handler, KindSpec,
    NewRecord, Op, PluginConfig, Query, RecordStream, Result, Routes,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

pub const KIND: &str = "fprime.data_product";

/// The only source until the files plugin reports completed downlinks (DP-1).
const SOURCE_WATCH: &str = "watch";

/// Sub-directories of the watched directory are followed this deep.
const MAX_DEPTH: usize = 8;
/// The directory in which the files plugin writes a downlink until it is finished: never listed.
const PARTIAL: &str = ".partial";

const SCHEMA: &str = r#"{
  "type": "object",
  "required": ["hash", "name", "sources", "missing", "size", "valid", "error"],
  "properties": {
    "hash": {"type": "string", "description": "SHA-256 of the file content, lowercase hex; also the entity"},
    "name": {"type": "string", "description": "File name of the first source"},
    "sources": {"type": "array", "items": {"type": "object", "properties": {
      "source": {"type": "string", "description": "watch"},
      "path": {"type": "string", "description": "Relative to the watched directory"}}}},
    "missing": {"type": "boolean", "description": "No file with this content is left"},
    "size": {"type": "integer"},
    "container": {"type": ["string", "null"]},
    "container_id": {"type": ["integer", "null"]},
    "priority": {"type": ["integer", "null"]},
    "time": {"type": ["object", "null"], "description": "base, context, seconds, microseconds"},
    "proc_types": {"type": ["integer", "null"]},
    "dp_state": {"type": ["string", "null"]},
    "data_size": {"type": ["integer", "null"]},
    "records": {"type": ["integer", "null"], "description": "Number of decoded records"},
    "valid": {"type": "boolean"},
    "error": {"type": ["string", "null"], "description": "First validation failure"}
  }
}"#;

pub(crate) fn kind() -> KindSpec {
    KindSpec {
        schema: SCHEMA,
        has_entities: true,
        fields: &[
            FieldSpec { name: "hash", pointer: "/hash", ty: FieldType::Text },
            FieldSpec { name: "name", pointer: "/name", ty: FieldType::Text },
            FieldSpec { name: "container", pointer: "/container", ty: FieldType::Text },
            FieldSpec { name: "priority", pointer: "/priority", ty: FieldType::Number },
            FieldSpec { name: "size", pointer: "/size", ty: FieldType::Number },
            FieldSpec { name: "valid", pointer: "/valid", ty: FieldType::Bool },
            FieldSpec { name: "missing", pointer: "/missing", ty: FieldType::Bool },
        ],
        text_fields: &["/name", "/container", "/error"],
        ..KindSpec::new(KIND, "A data product file; entity is its content hash, id its container identifier")
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    /// The watched directory; nothing is indexed without one.
    pub dir: Option<PathBuf>,
    /// A file is indexed once its size has not changed for this long (DP-6).
    pub settle: Duration,
    pub max_bytes: u64,
    /// A product with more records is listed with an error and is not decoded.
    pub max_records: u64,
}

impl Options {
    pub fn from_config(config: &PluginConfig) -> Result<Options> {
        let dir = config.get(OPTION_DIR);
        if let Some(dir) = &dir {
            groundkit_core::options::check_directory(OPTION_DIR, dir)?;
        }
        Ok(Options {
            dir: dir.filter(|dir| !dir.is_empty()).map(PathBuf::from),
            settle: Duration::from_millis(config.parse(OPTION_SETTLE_MS)?),
            max_bytes: config.parse(OPTION_MAX_BYTES)?,
            max_records: config.parse(OPTION_MAX_RECORDS)?,
        })
    }

    fn decode_options(&self, decompress: bool) -> DecodeOptions {
        DecodeOptions { decompress, max_bytes: self.max_bytes, max_records: self.max_records }
    }
}

/// SHA-256 and size of a file, and its content unless it is over `max_bytes`: such a file is
/// hashed in pieces and never held in memory. One read, so the hash names the content returned.
fn read_file(path: &Path, max_bytes: u64) -> std::io::Result<(String, u64, Option<Vec<u8>>)> {
    let mut file = std::fs::File::open(path)?;
    let (mut hasher, mut size, mut data) = (Sha256::new(), 0u64, None);
    if file.metadata()?.len() <= max_bytes {
        // One byte more shows a file that grew past the limit since.
        let mut content = Vec::new();
        (&mut file).take(max_bytes.saturating_add(1)).read_to_end(&mut content)?;
        hasher.update(&content);
        size = content.len() as u64;
        data = (size <= max_bytes).then_some(content);
    }
    if data.is_none() {
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
            size += n as u64;
        }
    }
    Ok((groundkit_core::hex(&hasher.finalize()), size, data))
}

/// What the index keeps of a product: header fields and the first validation failure.
#[derive(Debug, Clone, PartialEq)]
struct Summary {
    size: u64,
    fields: Value,
    flight_time: Option<FlightTime>,
    container_id: Option<u32>,
    error: Option<String>,
}

/// Validate a product (DP-5): header, container, checksums, then every record.
/// `data` is the content, or nothing when its `size` is over the size limit.
fn summarize(dict: &DpDictionary, size: u64, data: Option<&[u8]>, options: DecodeOptions) -> Summary {
    let mut summary = Summary { size, fields: json!({}), flight_time: None, container_id: None, error: None };
    let Some(data) = data else {
        summary.error = Some(crate::decode::over_limit(options.max_bytes).to_string());
        return summary;
    };
    let header = match read_header(dict, data) {
        Ok(header) => header,
        Err(e) => {
            summary.error = Some(format!("Truncated or unreadable header: {e}"));
            return summary;
        }
    };
    let container = dict.containers.get(&header.id);
    let [base, context, seconds, microseconds] = header.time;
    summary.fields = json!({
        "container": container.map(|c| c.name.clone()),
        "container_id": header.id,
        "priority": header.priority,
        "time": {"base": base, "context": context, "seconds": seconds, "microseconds": microseconds},
        "proc_types": header.proc_types,
        "dp_state": header.dp_state,
        "data_size": header.data_size,
    });
    summary.container_id = u32::try_from(header.id).ok();
    // A base or a context beyond 32 bits stays in the fields above; the record has no flight time then, and
    // the product is listed with that error, as an event with such a time is a decode error.
    let time_field = |name: &str, value: u64| {
        u32::try_from(value).map_err(|_| format!("Flight time: {name} {value} does not fit 32 bits"))
    };
    let time = time_field("base", base).and_then(|base| Ok((base, time_field("context", context)?)));
    summary.flight_time = time.as_ref().ok().map(|&(base, context)| FlightTime {
        base,
        context,
        seconds: seconds as u32,
        microseconds: microseconds as u32,
    });
    let checksums = validate(data, HeaderSize::Dictionary(header.size)).result;
    let records = count_records(dict, data, options);
    summary.fields["records"] = json!(records.as_ref().ok());
    summary.error = match (header.checksum_error(), container, checksums, records) {
        (Some(e), ..) => Some(e.to_string()),
        _ if time.is_err() => time.err(),
        (None, None, ..) => Some(format!("Unknown container: id {} is not in the dictionary", header.id)),
        (None, Some(_), Err(Invalid::Failed(e) | Invalid::Crash(e)), _) => Some(e),
        (None, Some(_), Ok(()), Err(e)) => Some(e.to_string()),
        (None, Some(_), Ok(()), Ok(_)) => None,
    };
    summary
}

/// What was last seen of one file of the watched directory.
struct Seen {
    size: u64,
    modified: Option<SystemTime>,
    /// When this size was first seen.
    since: Instant,
    /// Size, modification time and hash when it was indexed.
    indexed: Option<(u64, Option<SystemTime>, String)>,
}

struct Product {
    summary: Summary,
    /// Paths relative to the watched directory that hold this content now.
    paths: BTreeSet<String>,
    /// The name shown when no path is left.
    name: String,
    published: Option<Value>,
}

/// The state of the watched directory. `scan` is called at intervals and returns the
/// records to publish; it holds no file content.
pub struct Index {
    options: Options,
    files: HashMap<String, Seen>,
    products: BTreeMap<String, Product>,
}

impl Index {
    pub fn new(options: Options) -> Index {
        Index { options, files: HashMap::new(), products: BTreeMap::new() }
    }

    /// Whether a file of this name is a product: `*.fdp`, and `*.fdp.<n>`, the name a downlink
    /// takes when its own is already a file of the directory.
    fn named_as_product(name: &str) -> bool {
        let numbered = name.rsplit_once('.').filter(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        numbered.map_or(name, |(stem, _)| stem).ends_with(".fdp")
    }

    /// Regular files named `*.fdp` or `*.fdp.<n>` under `dir`; symbolic links are not followed and a downlink
    /// that is still being received (`PARTIAL`) is not a file yet (DP-6).
    fn list(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<(String, std::fs::Metadata)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let (Ok(name), Ok(meta)) = (entry.file_name().into_string(), std::fs::symlink_metadata(entry.path()))
            else {
                continue;
            };
            let relative = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            if meta.is_dir() && name == PARTIAL {
                continue;
            }
            if meta.is_dir() && depth < MAX_DEPTH {
                Index::list(&entry.path(), &relative, depth + 1, out);
            } else if meta.is_file() && Index::named_as_product(&name) {
                out.push((relative, meta));
            }
        }
    }

    /// Look at the directory once; `now` is the time of the look.
    pub fn scan(&mut self, dict: &DpDictionary, now: Instant) -> Vec<NewRecord> {
        let Some(dir) = self.options.dir.clone() else { return Vec::new() };
        let mut listed = Vec::new();
        Index::list(&dir, "", 0, &mut listed);
        let present: BTreeSet<&String> = listed.iter().map(|(path, _)| path).collect();
        let gone: Vec<String> = self.files.keys().filter(|path| !present.contains(path)).cloned().collect();
        for path in gone {
            if let Some((_, _, hash)) = self.files.remove(&path).and_then(|seen| seen.indexed) {
                self.forget(&hash, &path);
            }
        }
        for (path, meta) in &listed {
            let (size, modified) = (meta.len(), meta.modified().ok());
            let seen = self.files.entry(path.clone()).or_insert(Seen { size, modified, since: now, indexed: None });
            if seen.size != size {
                (seen.size, seen.since) = (size, now);
            }
            seen.modified = modified;
            let current = seen.indexed.as_ref().is_some_and(|(s, m, _)| (*s, *m) == (size, modified));
            if current || now.duration_since(seen.since) < self.options.settle {
                continue;
            }
            // The file may be replaced at any time: it is read once, and its hash names what was read.
            let decode_options = self.options.decode_options(true);
            let Ok((hash, hashed_size, data)) = read_file(&dir.join(path), decode_options.max_bytes) else { continue };
            let previous = seen.indexed.replace((size, modified, hash.clone()));
            if let Some(product) = previous.and_then(|(_, _, old)| self.products.get_mut(&old)) {
                product.paths.remove(path);
            }
            let name = path.rsplit('/').next().unwrap_or(path).to_string();
            let product = self.products.entry(hash).or_insert_with(|| Product {
                summary: summarize(dict, hashed_size, data.as_deref(), decode_options),
                paths: BTreeSet::new(),
                name: name.clone(),
                published: None,
            });
            product.paths.insert(path.clone());
        }
        let mut records = Vec::new();
        for (hash, product) in &mut self.products {
            if let Some(name) = product.paths.first().and_then(|path| path.rsplit('/').next()) {
                product.name = name.to_string();
            }
            let mut body = json!({
                "hash": hash,
                "name": product.name,
                "sources": product.paths.iter().map(|path| json!({"source": SOURCE_WATCH, "path": path})).collect::<Vec<_>>(),
                "missing": product.paths.is_empty(),
                "size": product.summary.size,
                "container": null, "container_id": null, "priority": null, "time": null, "proc_types": null,
                "dp_state": null, "data_size": null, "records": null,
                "valid": product.summary.error.is_none(),
                "error": product.summary.error,
            });
            for (key, value) in product.summary.fields.as_object().into_iter().flatten() {
                body[key] = value.clone();
            }
            if product.published.as_ref() != Some(&body) {
                product.published = Some(body.clone());
                records.push(NewRecord {
                    entity: Some(hash.clone()),
                    id: product.summary.container_id,
                    flight_time: product.summary.flight_time,
                    ..NewRecord::new(KIND, body)
                });
            }
        }
        records
    }

    fn forget(&mut self, hash: &str, path: &str) {
        if let Some(product) = self.products.get_mut(hash) {
            product.paths.remove(path);
        }
    }
}

/// The handler that keeps the index up to date while the GDS runs.
pub(crate) struct Indexer {
    options: Options,
}

impl Indexer {
    pub(crate) fn new(options: Options) -> Indexer {
        Indexer { options }
    }
}

#[async_trait]
impl Handler for Indexer {
    fn subscription(&self) -> Filter {
        Filter::kinds(&[KIND])
    }

    async fn run(self: Box<Self>, mut ctx: Context, mut records: RecordStream) -> Result<()> {
        let Some(dir) = self.options.dir.clone() else {
            ctx.status.set_state("no watched directory");
            return Ok(());
        };
        let dict = DpDictionary::from_json(&ctx.dictionary.json).map_err(groundkit_core::Error::Config)?;
        let dict = std::sync::Arc::new(dict);
        ctx.status.set_state(&format!("watching {}", dir.display()));
        let interval = (self.options.settle / 4).clamp(Duration::from_millis(50), Duration::from_secs(1));
        let mut index = Index::new(self.options);
        loop {
            let scan_dict = dict.clone();
            // File reads and decoding stay off the runtime threads.
            let scanned = tokio::task::spawn_blocking(move || {
                let found = index.scan(&scan_dict, Instant::now());
                (index, found)
            });
            let found;
            (index, found) = scanned.await.map_err(|e| groundkit_core::Error::Io(e.into()))?;
            ctx.status.count("products_indexed", found.len() as u64);
            for record in found {
                ctx.records.publish(record).await?;
            }
            let wait = tokio::time::sleep(interval);
            tokio::pin!(wait);
            loop {
                tokio::select! {
                    _ = ctx.shutdown.cancelled() => return Ok(()),
                    _ = &mut wait => break,
                    // Its own records come back on the subscription; nothing to do with them.
                    record = records.next() => if record.is_none() { return Ok(()) },
                }
            }
        }
    }
}

pub(crate) fn routes() -> Routes {
    Routes {
        prefix: "data-products",
        router: Router::new()
            .route("/", get(list))
            .route("/{hash}", get(detail))
            .route("/{hash}/export", get(export))
            .route("/{hash}/raw", get(raw)),
    }
}

type ApiResult<T> = std::result::Result<T, ApiError>;

/// `GET /api/v1/data-products`: every product of this run, as last indexed.
async fn list(State(ctx): State<Context>) -> ApiResult<Json<Value>> {
    // Every page is read. A product indexed again between two pages is in both: the later one is kept.
    let (mut latest, mut after_seq) = (HashMap::new(), None);
    loop {
        let query = Query { kinds: vec![KIND.into()], after_seq, limit: 10_000, ..Default::default() };
        let page = ctx.records.latest(query).await?;
        for record in page.records {
            latest.insert(record.entity.clone(), record);
        }
        after_seq = page.next;
        if after_seq.is_none() {
            break;
        }
    }
    let mut records: Vec<_> = latest.into_values().collect();
    records.sort_by_key(|record| record.seq);
    let products: Vec<&Value> = records.iter().map(|record| &record.body).collect();
    let directory = Options::from_config(&ctx.config)?.dir.map(|dir| dir.display().to_string());
    Ok(Json(json!({"directory": directory, "products": products})))
}

fn missing(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "missing", message)
}

/// The index entry of `hash`, as last written in any run: the hash names the content whatever run
/// indexed it, so a product of a stored run is found before the index of this run has read its file.
async fn entry(ctx: &Context, hash: &str) -> ApiResult<Value> {
    let by_hash = FieldFilter { field: "hash".into(), op: Op::Eq, value: json!(hash) };
    let kinds = vec![KIND.into()];
    let query = Query { kinds, filters: vec![by_hash], all_runs: true, limit: 1, ..Default::default() };
    let page = ctx.records.latest(query).await?;
    let record = page.records.into_iter().next();
    record
        .map(|record| record.body)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "unknown_product", format!("no data product {hash}")))
}

/// The content of an indexed product, read again from the watched directory. A file
/// that is gone, changed, or outside the directory is missing and is not read (DP-8).
fn content(options: &Options, body: &Value) -> ApiResult<Vec<u8>> {
    let hash = body["hash"].as_str().unwrap_or_default();
    let dir = options.dir.as_ref().ok_or_else(|| missing("no watched directory is configured for this run"))?;
    let root = dir.canonicalize().map_err(|_| missing("the watched directory is gone"))?;
    for source in body["sources"].as_array().into_iter().flatten() {
        let Some(relative) = source["path"].as_str().map(Path::new) else { continue };
        if !relative.components().all(|part| matches!(part, Component::Normal(_))) {
            continue;
        }
        let path = dir.join(relative);
        let regular =
            std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() <= options.max_bytes);
        let inside = path.canonicalize().is_ok_and(|real| real.starts_with(&root));
        if !regular || !inside {
            continue;
        }
        match std::fs::read(&path) {
            Ok(data) if groundkit_core::hex(&Sha256::digest(&data)) == hash => return Ok(data),
            _ => continue,
        }
    }
    Err(missing("the file of this data product is missing"))
}

/// `?decompress=false` keeps compression records as they are, as `fprime-dp decode -z`.
fn options_of(ctx: &Context, query: &HashMap<String, String>) -> ApiResult<(Options, DecodeOptions)> {
    let options = Options::from_config(&ctx.config)?;
    let decompress = query.get("decompress").is_none_or(|value| value != "false");
    let decode_options = options.decode_options(decompress);
    Ok((options, decode_options))
}

fn decoded(
    ctx: &Context,
    body: &Value,
    query: &HashMap<String, String>,
) -> ApiResult<std::result::Result<crate::Decoded, DpError>> {
    let (options, decode_options) = options_of(ctx, query)?;
    let data = content(&options, body)?;
    let dict = DpDictionary::from_json(&ctx.dictionary.json).map_err(groundkit_core::Error::Config)?;
    Ok(decode(&dict, &data, decode_options))
}

/// `work` on a thread for blocking work: reading, hashing and decoding a product would hold a
/// thread that serves every other request.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> ApiResult<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|e| groundkit_core::Error::Io(e.into()))?
}

/// `GET /api/v1/data-products/<hash>`: the index entry with its decoded header and
/// records, or the reason it does not decode. Values are encoded per API-4.
async fn detail(
    State(ctx): State<Context>,
    UrlPath(hash): UrlPath<String>,
    UrlQuery(query): UrlQuery<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let body = entry(&ctx, &hash).await?;
    blocking(move || {
        let (decoded, error) = match decoded(&ctx, &body, &query) {
            Ok(Ok(decoded)) => (crate::json::for_api(&decoded.to_json()), Value::Null),
            Ok(Err(e)) => (Value::Null, json!({"code": "decode_failed", "message": e.to_string()})),
            Err(e) if e.code == "missing" => (Value::Null, json!({"code": e.code, "message": e.message})),
            Err(e) => return Err(e),
        };
        Ok(Json(json!({"product": body, "decoded": decoded, "error": error})))
    })
    .await
}

/// `GET /api/v1/data-products/<hash>/export`: the JSON file `fprime-gk dp decode` writes
/// for this product, byte for byte (DP-4).
async fn export(
    State(ctx): State<Context>,
    UrlPath(hash): UrlPath<String>,
    UrlQuery(query): UrlQuery<HashMap<String, String>>,
) -> ApiResult<Response> {
    let body = entry(&ctx, &hash).await?;
    blocking(move || {
        let decoded = decoded(&ctx, &body, &query)?
            .map_err(|e| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "decode_failed", e.to_string()))?;
        let text = groundkit_core::serde_json::to_string_pretty(&decoded.to_json()).unwrap_or_default();
        Ok(attachment(&body, Some("json"), "application/json", text.into_bytes()))
    })
    .await
}

/// `GET /api/v1/data-products/<hash>/raw`: the file of this product, as it was indexed.
async fn raw(State(ctx): State<Context>, UrlPath(hash): UrlPath<String>) -> ApiResult<Response> {
    let body = entry(&ctx, &hash).await?;
    blocking(move || {
        let data = content(&Options::from_config(&ctx.config)?, &body)?;
        Ok(attachment(&body, None, "application/octet-stream", data))
    })
    .await
}

/// `content` as a file to save, named after the product, with `extension` in place of its own.
fn attachment(body: &Value, extension: Option<&str>, content_type: &str, content: Vec<u8>) -> Response {
    let mut name = PathBuf::from(body["name"].as_str().unwrap_or("product"));
    if let Some(extension) = extension {
        name.set_extension(extension);
    }
    // The name comes from a file: keep only what is safe inside a quoted header value.
    let name: String =
        name.to_string_lossy().chars().filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c)).collect();
    let headers = [
        (header::CONTENT_TYPE, content_type.to_string()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
    ];
    (headers, content).into_response()
}
