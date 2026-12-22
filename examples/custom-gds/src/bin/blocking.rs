//! A plugin whose code blocks for ever where `--blocking-in` says: `handler`, `route`, `decoder` or
//! `framing`. Plugin code must not do this; `check.py` shows that the GDS still ends within 5 s of
//! the signal and stops the flight application (LNK-14).

use groundkit::core::axum::routing::get;
use groundkit::core::bytes::BytesMut;
use groundkit::core::prelude::*;
use std::sync::Arc;

/// Packets of this type go to the decoder that blocks.
const PACKET_TYPE: u32 = 0xB0;

fn block() {
    eprintln!("blocking");
    loop {
        std::thread::park();
    }
}

struct Blocking;

impl Plugin for Blocking {
    fn manifest(&self) -> Manifest {
        Manifest {
            name: "blocking",
            version: env!("CARGO_PKG_VERSION"),
            options: vec![OptionSpec { name: "in", help: "Where to block", default: Some("handler"), secret: false }],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_handler(Arc::new(|cfg| Ok(Box::new(BlockingHandler(cfg.get("in").as_deref() == Some("handler"))))))?;
        reg.add_decoder(Arc::new(|_| Ok(Box::new(BlockingDecoder))))?;
        reg.add_framing_layer("blocking", Arc::new(|_, _| Ok(Arc::new(BlockingFraming))))?;
        reg.add_framing_profile("blocking", &["blocking"])?;
        let router = axum::Router::new().route("/", get(|| async { block() }));
        reg.add_routes(Routes { prefix: "blocking", router })
    }
}

struct BlockingHandler(bool);

#[async_trait]
impl Handler for BlockingHandler {
    fn subscription(&self) -> Filter {
        Filter { kinds: vec![] }
    }

    async fn run(self: Box<Self>, mut ctx: Context, _: RecordStream) -> Result<()> {
        if self.0 {
            block();
        }
        ctx.shutdown.cancelled().await;
        Ok(())
    }
}

struct BlockingDecoder;

impl Decoder for BlockingDecoder {
    fn matches(&self) -> PacketMatch {
        PacketMatch { packet_type: Some(PacketType(PACKET_TYPE)), meta: vec![] }
    }

    fn decode(&self, _: &[u8], _: &PacketMeta, _: &Dictionary) -> std::result::Result<Vec<NewRecord>, DecodeError> {
        block();
        Ok(vec![])
    }
}

struct BlockingFraming;

impl FramingLayer for BlockingFraming {
    fn deframer(&self, _: &PeerInfo) -> Box<dyn Deframe> {
        Box::new(BlockingFraming)
    }
    fn framer(&self) -> Box<dyn Frame> {
        Box::new(BlockingFraming)
    }
}

impl Deframe for BlockingFraming {
    fn deframe(&mut self, _: &mut BytesMut, _: &mut Vec<Deframed>) -> Result<()> {
        block();
        Ok(())
    }
}

impl Frame for BlockingFraming {
    fn frame(&mut self, packet: &[u8], _: &PacketMeta, out: &mut BytesMut) -> Result<()> {
        out.extend_from_slice(packet);
        Ok(())
    }
}

fn main() -> std::process::ExitCode {
    groundkit::Gds::builder().with_defaults().with(Blocking).run()
}
