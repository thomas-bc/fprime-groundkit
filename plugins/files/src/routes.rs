//! Routes under `/api/v1/files`: upload and queue control, downlink list and download.

use crate::{base_name, path_inside, publish, Options, Shared, State, Transfer, TransferState, KIND_UPLINK};
use futures_util::StreamExt;
use groundkit_core::axum::body::{Body, BodyDataStream, HttpBody};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use groundkit_core::axum::extract::{Path, Query, State as Ctx};
use groundkit_core::axum::http::{header, StatusCode};
use groundkit_core::axum::response::{IntoResponse, Response};
use groundkit_core::axum::routing::{get, post};
use groundkit_core::axum::{Extension, Json, Router};
use groundkit_core::serde_json::{json, Value};
use groundkit_core::{ApiError, Context, Routes};
use serde::Deserialize;
use std::sync::Arc;

type Files = Extension<Arc<Shared>>;

pub(crate) fn routes(shared: Arc<Shared>) -> Routes {
    let router = Router::new()
        .route("/uplink", get(queue).post(upload))
        .route("/uplink/pause", post(pause))
        .route("/uplink/resume", post(resume))
        .route("/uplink/cancel-packet", post(cancel_packet))
        .route("/uplink/{id}/cancel", post(cancel))
        .route("/downlink", get(downlinks))
        .route("/downlink/{name}", get(download))
        .layer(Extension(shared));
    Routes { prefix: "files", router }
}

fn error(status: StatusCode, code: &'static str, message: impl Into<String>) -> ApiError {
    ApiError::new(status, code, message)
}

/// A GDS that replays a stored run transfers nothing: its queue is refused before anything is read or written.
fn transfers(ctx: &Context) -> Result<(), ApiError> {
    match ctx.uplink.read_only() {
        true => {
            let message = format!("{}: no file can be transferred", groundkit_core::READ_ONLY);
            Err(error(StatusCode::SERVICE_UNAVAILABLE, "read_only", message))
        }
        false => Ok(()),
    }
}

fn no_directory(message: String) -> ApiError {
    error(StatusCode::INSUFFICIENT_STORAGE, "no_directory", message)
}

fn queue_json(ctx: &Context, shared: &Shared, state: &State) -> Value {
    json!({
        "paused": state.paused,
        "link": ctx.status.link().as_str(),
        "last_received": ctx.status.last_received().map(groundkit_core::Timestamp::to_iso),
        // Where uploads are staged: the source path of each transfer starts with it.
        "directory": shared.options(ctx).ok().and_then(|options| options.uplink_dir().ok()),
        // Seconds between two packets of an upload that names none.
        "cooldown": shared.options(ctx).ok().map(|options| options.cooldown.as_secs_f64()),
        "max_cooldown": crate::MAX_COOLDOWN,
        "files": state.uplinks.iter().map(Transfer::to_json).collect::<Vec<_>>(),
    })
}

async fn queue(Ctx(ctx): Ctx<Context>, Extension(shared): Files) -> Json<Value> {
    Json(queue_json(&ctx, &shared, &shared.state()))
}

/// The members of `Upload`.
pub(crate) const UPLOAD_QUERY: &[&str] = &["name", "destination", "directory", "store", "packets", "chunk", "cooldown"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    /// Name of the file: what follows the last `/` (`upload_name`).
    name: String,
    /// Path on the spacecraft, passed unchanged.
    destination: Option<String>,
    /// Without a destination: the directory on the spacecraft the base name is joined to (`uplink_destination`).
    directory: Option<String>,
    /// The file storage directory an operator named for this uplink (`--file-storage-directory` of
    /// `file-uplink`): the source path of the start packet is then `<store>/fprime-uplink/<name>`, as
    /// `fprime-cli` sends it. Nothing is written there.
    store: Option<String>,
    /// Data packets to send, numbered from 1 and separated by commas; every packet when absent or empty.
    packets: Option<String>,
    /// Bytes of file data per packet, for this file; the `chunk-size` of the plugin when absent.
    chunk: Option<usize>,
    /// Seconds between two packets of this file; the `cooldown` of the plugin when absent.
    cooldown: Option<f64>,
}

impl Upload {
    /// The transfer this request asks for, without its identifier and its size, or what is wrong with the
    /// request. `directory` is where uploads are staged; `fits` refuses a chunk size whose data packet
    /// the framing does not carry.
    fn validated(
        &self,
        options: &Options,
        directory: &std::path::Path,
        fits: impl Fn(usize) -> Result<(), String>,
    ) -> Result<Transfer, String> {
        // The operator's name is the name on the spacecraft only: the copy on this machine is named by the
        // identifier of the transfer, so that no text of the request reaches the file system of the GDS host.
        let name = crate::upload_name(&self.name)?.to_string();
        let destination = crate::uplink_destination(self.destination.as_deref(), self.directory.as_deref(), &name)?;
        crate::flight_path("destination", &destination)?;
        // The source path of the start packet: the name in the uplink directory
        // of the GDS (or of `store`), whatever directory of the operator's machine the file was read from.
        let source = match &self.store {
            Some(store) => crate::source_path(&format!("{store}/fprime-uplink/{name}")),
            None => crate::source_path(&format!("{}/{name}", directory.display())),
        };
        crate::flight_path("source", &source)?;
        // Sorted, each number once; an empty list is the whole file.
        let mut packets = Vec::new();
        for token in self.packets.iter().flat_map(|list| list.split(',')).map(str::trim).filter(|t| !t.is_empty()) {
            match token.parse::<u64>() {
                Ok(number) if number > 0 => packets.push(number),
                _ => return Err("Specify packet numbers as comma-separated list".into()),
            }
        }
        if options.cfdp.is_some() && !packets.is_empty() {
            return Err("packets cannot be selected with protocol cfdp: a class 1 transfer sends the whole file".into());
        }
        packets.sort_unstable();
        packets.dedup();
        if self.chunk.is_some_and(|chunk| chunk == 0 || chunk > usize::from(u16::MAX)) {
            return Err("chunk: between 1 and 65535".into());
        }
        // Before the file is staged or anything is sent: a data packet the framing does not carry.
        fits(self.chunk.unwrap_or(options.chunk))?;
        let cooldown = self.cooldown.map(|seconds| crate::cooldown("cooldown", seconds));
        let cooldown = cooldown.transpose().map_err(|refused| refused.to_string())?;
        Ok(Transfer {
            name,
            source,
            destination,
            packets: (!packets.is_empty()).then_some(packets),
            chunk: self.chunk,
            cooldown,
            ..Transfer::new(String::new(), TransferState::Queued)
        })
    }
}

/// The copy of an upload while its content arrives: its bytes count as bytes of the queue, so that
/// uploads together never hold more than the queue may, and the copy is removed unless the transfer
/// joins the queue (the upload is refused, fails, or its client goes away).
struct Staging<'a> {
    shared: &'a Shared,
    path: std::path::PathBuf,
    bytes: u64,
    queued: bool,
}

impl Staging<'_> {
    /// Count `more` bytes; the refusal when the file or the queue would be too large.
    fn add(&mut self, more: usize, max_upload: usize) -> Result<(), ApiError> {
        let mut state = self.shared.state();
        state.staging += more as u64;
        self.bytes += more as u64;
        if self.bytes > max_upload as u64 || u32::try_from(self.bytes).is_err() {
            let message = format!("the file is larger than {max_upload} bytes");
            return Err(error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", message));
        }
        state.full(0, max_upload).map_or(Ok(()), |message| Err(queue_full(message)))
    }

    /// The staged copy is whole: the transfer joins the queue, unless the queue filled meanwhile.
    fn queue(&mut self, transfer: &Transfer, max_upload: usize, stopping: bool) -> Result<(), ApiError> {
        let mut state = self.shared.state();
        // A GDS told to stop does not keep its queue: a body that ends after the signal is not queued.
        if state.stopped || stopping {
            let message = "the GDS is stopping, the uplink queue has stopped: the file is not queued";
            return Err(error(StatusCode::SERVICE_UNAVAILABLE, "stopped", message));
        }
        if let Some(message) = state.full(0, max_upload) {
            return Err(queue_full(message));
        }
        state.staging -= std::mem::take(&mut self.bytes);
        state.uplinks.push(transfer.clone());
        State::trim(&mut state.uplinks);
        self.queued = true;
        Ok(())
    }
}

impl Drop for Staging<'_> {
    fn drop(&mut self) {
        self.shared.state().staging -= self.bytes;
        if !self.queued {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn queue_full(message: String) -> ApiError {
    error(StatusCode::TOO_MANY_REQUESTS, "queue_full", message)
}

/// The bytes of a refused upload that are read after the refusal, at most: the queue never holds more.
const DISCARDED: u64 = crate::MAX_QUEUED_BYTES;

/// The request body is the content of the file.
async fn upload(
    Ctx(ctx): Ctx<Context>,
    Extension(shared): Files,
    Query(upload): Query<Upload>,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let (announced, whole) = (body.size_hint().lower(), body.size_hint().exact());
    let mut content = body.into_data_stream();
    let answer = staged(&ctx, &shared, &upload, (announced, whole), &mut content).await;
    if answer.is_err() {
        // A client sends the whole file before it reads the answer. Closing the connection on what it
        // still sends would give it a reset in place of the refusal, so the rest is read and dropped.
        tokio::spawn(async move {
            let mut left = DISCARDED;
            while let Some(Ok(part)) = content.next().await {
                left = left.saturating_sub(part.len() as u64);
                if left == 0 {
                    break;
                }
            }
        });
    }
    answer
}

/// Stage the `content` of an upload that announces `announced` bytes at least, `whole` when it announces its
/// size, and queue it.
async fn staged(
    ctx: &Context,
    shared: &Arc<Shared>,
    upload: &Upload,
    (announced, whole): (u64, Option<u64>),
    content: &mut BodyDataStream,
) -> Result<Json<Value>, ApiError> {
    transfers(ctx)?;
    let options = shared.options(ctx)?;
    let invalid = |message: String| error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", message);
    let directory = options.uplink_dir().map_err(no_directory)?;
    let fits = |chunk| {
        crate::chunk_fits(
            chunk,
            options.cfdp.is_some(),
            ctx.uplink.max_packet(),
            ctx.uplink.packet_limit(),
            &ctx.dictionary,
        )
    };
    let mut transfer = upload.validated(&options, &directory, fits).map_err(invalid)?;
    // A list of packets that names one the file does not have: with the size the request announces, and
    // again with the size that arrived.
    let chunk = transfer.chunk.unwrap_or(options.chunk);
    let beyond = |packets: &Option<Vec<u64>>, size: u64| {
        let count = size.div_ceil(chunk as u64);
        match packets.iter().flatten().find(|number| **number > count) {
            Some(number) => Err(invalid(format!(
                "packets: packet {number} is beyond the end of the file: {size} bytes are {count} data packets of {chunk} bytes"
            ))),
            None => Ok(()),
        }
    };
    if let Some(size) = whole {
        beyond(&transfer.packets, size)?;
    }
    // Before the content is read, with the size the request announces if it does, and again with its
    // size as it arrives.
    if announced > options.max_upload as u64 {
        let message = format!("the file is larger than {} bytes", options.max_upload);
        return Err(error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", message));
    }
    if let Some(message) = shared.state().full(announced, options.max_upload) {
        return Err(queue_full(message));
    }
    // Two uploads of one name are two transfers to one path of the spacecraft: each has its own copy.
    transfer.id = shared.new_id("up");
    let path = path_inside(&directory, &transfer.id).map_err(invalid)?;
    let failed = |e: std::io::Error| error(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string());
    let mut file = crate::create_new(&path).await.map_err(failed)?;
    let mut staging = Staging { shared, path, bytes: 0, queued: false };
    // The content goes to the file as it arrives: it is never held whole, and the uplink handler
    // sees the transfer only once its copy is whole.
    while let Some(part) = content.next().await {
        let part =
            part.map_err(|e| error(StatusCode::BAD_REQUEST, "bad_request", format!("the file did not arrive: {e}")))?;
        staging.add(part.len(), options.max_upload)?;
        file.write_all(&part).await.map_err(failed)?;
    }
    file.flush().await.map_err(failed)?;
    beyond(&transfer.packets, staging.bytes)?;
    transfer.size = staging.bytes;
    staging.queue(&transfer, options.max_upload, ctx.shutdown.is_stopping())?;
    publish(ctx, transfer.record(KIND_UPLINK)).await;
    shared.wake.notify_one();
    // The protocol tells `fprime-gk file-uplink` which event of the flight software confirms the file.
    let mut queued = transfer.to_json();
    queued["protocol"] = if options.cfdp.is_some() { "cfdp" } else { "fprime" }.into();
    Ok(Json(queued))
}

/// Pause the queue. The file being sent is canceled.
async fn pause(Ctx(ctx): Ctx<Context>, Extension(shared): Files) -> Result<Json<Value>, ApiError> {
    transfers(&ctx)?;
    let mut state = shared.state();
    state.paused = true;
    shared.wake.notify_one();
    Ok(Json(queue_json(&ctx, &shared, &state)))
}

/// Resume the queue; refused while the link is not connected (FIL-4).
async fn resume(Ctx(ctx): Ctx<Context>, Extension(shared): Files) -> Result<Json<Value>, ApiError> {
    transfers(&ctx)?;
    if ctx.status.link() != groundkit_core::LinkState::Connected {
        let message = "the link is not connected: the uplink queue stays paused";
        return Err(error(StatusCode::SERVICE_UNAVAILABLE, "link_down", message));
    }
    let mut state = shared.state();
    state.paused = false;
    shared.wake.notify_one();
    Ok(Json(queue_json(&ctx, &shared, &state)))
}

/// Send a cancel packet by hand. Its packet index is 0: it is sent when
/// no file is being sent, and the index starts again at zero at the end of each file. While a file is being sent
/// it is refused: the flight side would drop the rest of the file, and the page disables its button then.
async fn cancel_packet(Ctx(ctx): Ctx<Context>, Extension(shared): Files) -> Result<Json<Value>, ApiError> {
    transfers(&ctx)?;
    if shared.options(&ctx)?.cfdp.is_some() {
        let message = "no cancel packet with protocol cfdp: cancel the uplink in the queue instead";
        return Err(error(StatusCode::CONFLICT, "conflict", message));
    }
    if shared.state().uplinks.iter().any(|t| t.state == TransferState::Transferring) {
        let message = "a file is being sent: cancel that uplink instead";
        return Err(error(StatusCode::CONFLICT, "conflict", message));
    }
    let bytes =
        crate::packet::encode(&crate::packet::descriptor(&ctx.dictionary), 0, &crate::packet::FilePacket::Cancel);
    match ctx.uplink.send_packet(&bytes, &Default::default(), "files", false).await {
        Ok(_) => Ok(Json(json!({ "sequence": 0 }))),
        Err(e) => Err(error(StatusCode::SERVICE_UNAVAILABLE, "link_down", e.to_string())),
    }
}

/// Cancel the file being sent, or remove a queued file.
async fn cancel(
    Ctx(ctx): Ctx<Context>,
    Extension(shared): Files,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    transfers(&ctx)?;
    let removed = {
        let mut state = shared.state();
        let Some(transfer) = state.uplinks.iter_mut().find(|t| t.id == id) else {
            return Err(error(StatusCode::NOT_FOUND, "not_found", "no uplink has this identifier"));
        };
        match transfer.state {
            TransferState::Queued => {
                transfer.state = TransferState::Removed;
                Some(transfer.clone())
            }
            // The last packet has left and the answer of the flight side is awaited: nothing is left to cancel.
            TransferState::Transferring if transfer.ended.is_some() => {
                let message = "every packet is sent: the uplink ends by the answer of the flight software";
                return Err(error(StatusCode::CONFLICT, "conflict", message));
            }
            TransferState::Transferring => {
                transfer.cancel = true;
                shared.wake.notify_one();
                None
            }
            state => {
                let message = format!("the uplink has ended ({})", state.as_str());
                return Err(error(StatusCode::CONFLICT, "conflict", message));
            }
        }
    };
    if let Some(transfer) = &removed {
        if let Some(directory) = shared.options(&ctx).ok().and_then(|options| options.uplink_dir().ok()) {
            let _ = tokio::fs::remove_file(directory.join(&transfer.id)).await;
        }
        publish(&ctx, transfer.record(KIND_UPLINK)).await;
    }
    Ok(Json(queue_json(&ctx, &shared, &shared.state())))
}

/// The downlinks of this run, and the files of the downlink directory: those received whole, and those that
/// lost packets under a name that says so (`INCOMPLETE`). A file that is being received is in a directory of
/// its own (`PARTIAL`), neither listed nor served.
async fn downlinks(Ctx(ctx): Ctx<Context>, Extension(shared): Files) -> Result<Json<Value>, ApiError> {
    let directory = shared.options(&ctx)?.downlink_dir().map_err(no_directory)?;
    let mut files = Vec::new();
    if let Ok(mut entries) = tokio::fs::read_dir(&directory).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let (Ok(meta), Some(name)) = (entry.metadata().await, entry.file_name().to_str()) {
                if meta.is_file() {
                    files.push((name.to_string(), meta.len()));
                }
            }
        }
    }
    files.sort();
    let files: Vec<_> = files.iter().map(|(name, size)| json!({"name": name, "size": size})).collect();
    let transfers: Vec<_> = shared.state().downlinks.iter().map(Transfer::to_json).collect();
    Ok(Json(json!({"directory": directory.display().to_string(), "transfers": transfers, "files": files})))
}

/// A downlinked file, as an attachment the browser does not interpret (UI-6). The file is read as it is
/// sent: its size is never held in memory.
async fn download(
    Ctx(ctx): Ctx<Context>,
    Extension(shared): Files,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let not_found = || error(StatusCode::NOT_FOUND, "not_found", "no downlinked file has this name");
    let directory = shared.options(&ctx)?.downlink_dir().map_err(no_directory)?;
    // The name must be a base name already: nothing is stripped from a request (FIL-3).
    if base_name(&name) != Ok(name.as_str()) {
        return Err(not_found());
    }
    let path = path_inside(&directory, &name).map_err(|_| not_found())?;
    // A link out of the directory is not followed.
    if !tokio::fs::symlink_metadata(&path).await.is_ok_and(|m| m.is_file()) {
        return Err(not_found());
    }
    let file = tokio::fs::File::open(&path).await.map_err(|_| not_found())?;
    let length = file.metadata().await.map_err(|_| not_found())?.len();
    let content = futures_util::stream::try_unfold(file, |mut file| async move {
        let mut chunk = vec![0; 64 * 1024];
        let read = file.read(&mut chunk).await?;
        chunk.truncate(read);
        Ok::<_, std::io::Error>((read > 0).then_some((chunk, file)))
    });
    // Only characters that need no quoting; the full name is in the UTF-8 form.
    let plain: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"._-".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream".to_string()),
        (header::CONTENT_LENGTH, length.to_string()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{encoded}")),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
    ];
    Ok((headers, Body::from_stream(content)).into_response())
}

#[cfg(test)]
mod tests {
    use super::Upload;
    use std::time::Duration;

    #[test]
    fn an_upload_request_is_a_transfer_or_says_what_is_wrong() {
        let mut config = groundkit_core::PluginConfig::default();
        config.set("directory", "/store");
        let options = crate::Options::read(&config, &None).unwrap();
        let directory = options.uplink_dir().unwrap();
        let fits = |chunk: usize| if chunk > 1000 { Err(format!("chunk size {chunk}")) } else { Ok(()) };
        let request = |change: fn(&mut Upload)| {
            let mut upload = Upload {
                name: "dir/a.bin".into(),
                destination: Some("/flight/a.bin".into()),
                directory: None,
                store: None,
                packets: None,
                chunk: None,
                cooldown: None,
            };
            change(&mut upload);
            upload.validated(&options, &directory, fits)
        };
        let whole = request(|_| {}).unwrap();
        assert_eq!((whole.name.as_str(), whole.source.as_str()), ("a.bin", "/store/uplink/a.bin"));
        assert_eq!((whole.destination.as_str(), whole.state.as_str()), ("/flight/a.bin", "queued"));
        assert_eq!((whole.packets, whole.chunk, whole.cooldown), (None, None, None));
        let chosen = request(|upload| {
            upload.packets = Some(" 3, 1,3,,".into());
            upload.store = Some("/op".into());
            upload.chunk = Some(1000);
            upload.cooldown = Some(0.5);
        })
        .unwrap();
        assert_eq!((chosen.packets, chosen.source.as_str()), (Some(vec![1, 3]), "/op/fprime-uplink/a.bin"));
        assert_eq!((chosen.chunk, chosen.cooldown), (Some(1000), Some(Duration::from_millis(500))));
        type Change = fn(&mut Upload);
        let refused: [(Change, &str); 10] = [
            (|upload| upload.name = "dir/".into(), "not a usable file name"),
            (|upload| upload.destination = None, "no destination"),
            (|upload| upload.destination = Some("a\0".into()), "control character"),
            (|upload| upload.store = Some("s".repeat(250)), "at most 255"),
            (|upload| upload.packets = Some("1,x".into()), "packet numbers"),
            (|upload| upload.packets = Some("0".into()), "packet numbers"),
            (|upload| upload.chunk = Some(0), "between 1 and 65535"),
            (|upload| upload.chunk = Some(1001), "chunk size 1001"),
            (|upload| upload.cooldown = Some(-1.0), "cooldown"),
            // A time no clock can add to now.
            (|upload| upload.cooldown = Some(1e19), "cooldown"),
        ];
        for (change, message) in refused {
            let found = request(change).unwrap_err();
            assert!(found.contains(message), "{found}: {message}");
        }
    }
}
