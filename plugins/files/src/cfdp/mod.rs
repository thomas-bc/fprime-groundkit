//! CFDP class 1 (unacknowledged) file transfer with `Svc.Ccsds.CfdpManager` (option `protocol = cfdp`).
//!
//! A packet of type FILE is then the packet type field followed by one CFDP PDU. `pdu` encodes and
//! decodes PDUs; the decoder puts what a PDU says in the transient `fprime.file.packet` record, and
//! `downlink` builds files from those records. The uplink queue of `crate::uplink` sends its file as
//! Metadata, File Data and EOF PDUs.

pub(crate) mod downlink;
pub mod pdu;

use crate::uplink::Seen;
use groundkit_core::kinds::{self, EventBody};
use groundkit_core::Record;
use serde::{Deserialize, Serialize};

/// The entity ids of the option `protocol = cfdp`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Entities {
    pub ground: u32,
    pub flight: u32,
}

/// The body of the `fprime.file.packet` record of one PDU; `raw` of the record is the PDU.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Received {
    #[serde(flatten)]
    pub header: pdu::Header,
    #[serde(flatten)]
    pub pdu: pdu::Pdu,
}

/// What an event of `CfdpManager` says about the uplink `transaction` of entity `ground`. Class 1 has
/// no acknowledgement: the events of the receiving transaction are all that tells how it ended.
pub(crate) fn seen(record: &Record, ground: u32, transaction: u32) -> Option<Seen> {
    if record.kind != kinds::EVENT {
        return None;
    }
    let event: EventBody = kinds::read(&record.body);
    let reason = || Seen::Failed(format!("the flight software reported {}: {}", event.name, event.display_text));
    if event.severity == "FATAL" {
        return Some(reason());
    }
    let number = |name: &str| event.args[name].as_u64();
    let sequence = match event.name.rsplit('.').next().unwrap_or_default() {
        "RxFileTransferCompleted" | "RxFileTransferFailed" => number("seqNum"),
        "RxTransactionLimitReached" => number("transactionSeq"),
        _ => return None,
    };
    if (number("srcEid"), sequence) != (Some(u64::from(ground)), Some(u64::from(transaction))) {
        return None;
    }
    Some(if event.name.ends_with("Completed") { Seen::Received } else { reason() })
}
