//! The public API of a running GDS, as this command line uses it.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use groundkit_client::{seq, Client, StreamMessage};
use groundkit_core::serde_json::Value;
use groundkit_core::{Error, Result};

const PAGE: &str = "1000";

/// A base64 packet of the API in hexadecimal.
pub fn hex(packet: &str) -> Result<String> {
    let bytes = STANDARD.decode(packet).map_err(|_| Error::Invalid("the packet is not base64".into()))?;
    Ok(groundkit_core::hex(&bytes))
}

/// Stored records of `kind` after `*after`, up to `until` when given, in the order of their
/// flight times (see `by_flight_time`); `*after` moves along.
pub async fn history(
    api: &Client,
    kind: &str,
    after: &mut u64,
    until: Option<u64>,
    on_record: &mut impl FnMut(&Value) -> bool,
) -> Result<()> {
    let mut held = Vec::new();
    'pages: loop {
        let from = after.to_string();
        let page = api.get("/records", &[("kind", kind), ("after_seq", &from), ("limit", PAGE)]).await?;
        for record in page["records"].as_array().into_iter().flatten() {
            let Some(at) = seq(&record["seq"]) else { continue };
            if until.is_some_and(|until| at > until) {
                break 'pages;
            }
            *after = at;
            held.push(record.clone());
        }
        match seq(&page["next"]) {
            Some(next) => *after = (*after).max(next),
            None => break,
        }
    }
    by_flight_time(&mut held);
    held.iter().for_each(|record| {
        on_record(record);
    });
    Ok(())
}

/// Records of `kind` after `*after`, stored ones first and then live ones, each
/// once (API-6). The stored ones, and the live ones that arrive within `HOLD` of each
/// other, are given in the order of their flight times (see `by_flight_time`). Returns
/// after the first accepted record when `first_only`; otherwise only on an error.
/// Reconnects where it stopped when the GDS drops this client for being slow.
pub async fn follow(
    api: &Client,
    kind: &str,
    after: &mut u64,
    first_only: bool,
    on_record: &mut impl FnMut(&Value) -> bool,
) -> Result<()> {
    loop {
        let mut stream = api.stream(kind, Some(*after)).await?;
        let mut held: Vec<Value> = Vec::new();
        // Stored records are held until the stream says it is live; live ones for `HOLD`.
        let (mut live, mut due) = (false, None);
        loop {
            let next = async {
                match due {
                    Some(due) if live => tokio::time::timeout_at(due, stream.next()).await.ok(),
                    _ => Some(stream.next().await),
                }
            };
            let (mut flush, mut lagged) = (false, false);
            match next.await.transpose()? {
                None => flush = true,
                Some(StreamMessage::Record(record)) => {
                    // A record seen before a reconnection is not printed twice.
                    if let Some(at) = seq(&record["seq"]).filter(|at| at > after) {
                        *after = at;
                        due = due.or(Some(tokio::time::Instant::now() + HOLD));
                        held.push(record);
                    }
                }
                Some(StreamMessage::Live(_)) => (live, flush) = (true, true),
                Some(StreamMessage::Lagged(last)) => {
                    *after = last.map_or(*after, |last| last.max(*after));
                    (flush, lagged) = (true, true);
                }
            }
            if flush {
                by_flight_time(&mut held);
                for record in held.drain(..) {
                    if on_record(&record) && first_only {
                        return Ok(());
                    }
                }
                due = None;
            }
            if lagged {
                break;
            }
        }
    }
}

/// How long `follow` holds a live record for others to put in order with it.
const HOLD: std::time::Duration = std::time::Duration::from_millis(100);

/// The order printed: by flight time, and
/// by arrival where the times are equal. Stored records and the API keep the order of arrival.
fn by_flight_time(records: &mut [Value]) {
    let field = |record: &Value, name: &str| record["flight_time"][name].as_u64().unwrap_or(0);
    records.sort_by_key(|record| (field(record, "seconds"), field(record, "microseconds")));
}

#[cfg(test)]
mod tests {
    use super::*;
    use groundkit_core::serde_json::json;

    #[test]
    fn a_base64_packet_is_shown_in_hexadecimal() {
        for (text, shown) in [("", ""), ("AQI=", "0102"), ("Zg==", "66"), ("Zm9vYmFy", "666f6f626172")] {
            assert_eq!(hex(text).unwrap(), shown);
        }
        assert!(hex("not base64!").is_err());
    }

    #[test]
    fn base64_packets_print_as_hexadecimal() {
        assert_eq!(hex("AAABAAAA").unwrap(), "000001000000");
        assert_eq!(hex("3q2+7w==").unwrap(), "deadbeef");
        assert_eq!(hex("3q2+").unwrap(), "deadbe");
        assert!(hex("*").is_err());
    }

    #[test]
    fn records_are_ordered_by_flight_time_then_arrival() {
        let record = |seq: u64, seconds: u64, microseconds: u64| json!({"seq": seq, "flight_time": {"seconds": seconds, "microseconds": microseconds}});
        // The pair of the verifier's capture: the later event arrived first.
        let mut records = vec![
            record(1, 1795286019, 21047),
            record(2, 1795286019, 21040),
            record(3, 1795286019, 21047),
            record(4, 5, 0),
        ];
        by_flight_time(&mut records);
        let order: Vec<u64> = records.iter().map(|r| r["seq"].as_u64().unwrap()).collect();
        assert_eq!(order, [4, 2, 1, 3]);
    }
}
