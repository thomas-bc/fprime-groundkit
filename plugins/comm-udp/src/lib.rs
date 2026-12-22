//! Link adapter `udp`: datagrams both ways. Frames go to the
//! flight software at `address`; its datagrams are received on `recv-port` of `recv-address`, this machine only by default.

use async_trait::async_trait;
use bytes::BytesMut;
use groundkit_core::{
    Adapter, Error, LinkReader, LinkWriter, Manifest, OptionSpec, PeerInfo, Plugin, PluginConfig, Registry, Result,
};
use std::net::Ipv4Addr;
use std::num::NonZeroU16;
use std::sync::Arc;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

/// Bytes of datagrams held for the link, at most. Beyond it the socket is left to the kernel, which drops
/// what its own buffer cannot take.
const HELD: u32 = 16 * 1024 * 1024;

pub struct UdpPlugin;

impl Plugin for UdpPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            name: "comm-udp",
            version: env!("CARGO_PKG_VERSION"),
            options: vec![
                OptionSpec {
                    name: "address",
                    help: "Address and port of the flight software, to which the udp adapter sends",
                    default: Some("127.0.0.1:50000"),
                    secret: false,
                },
                OptionSpec {
                    name: "recv-port",
                    help: "Local port on which the udp adapter receives from the flight software",
                    default: Some("50001"),
                    secret: false,
                },
                OptionSpec {
                    name: "recv-address",
                    help: "Local address on which the udp adapter receives. The default takes flight software on this \
                           machine only; 0.0.0.0 takes it from any machine",
                    default: Some("127.0.0.1"),
                    secret: false,
                },
            ],
            ..Default::default()
        }
    }

    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_option_check(Arc::new(|cfg, _| Options::read(cfg).map(|_| ())));
        reg.add_adapter("udp", Arc::new(|cfg| Ok(Box::new(Udp::bind(Options::read(cfg)?)?))))
    }
}

struct Options {
    address: String,
    recv_address: Ipv4Addr,
    recv_port: NonZeroU16,
}

impl Options {
    fn read(cfg: &PluginConfig) -> Result<Options> {
        let address: String = cfg.parse("address")?;
        groundkit_core::options::check_address("address", &address)?;
        if address.ends_with(":0") {
            return Err(Error::Config(format!("address: {address:?} names no port to send to")));
        }
        Ok(Options { address, recv_address: cfg.parse("recv-address")?, recv_port: cfg.parse("recv-port")? })
    }
}

struct Udp {
    address: String,
    /// Bound when the adapter is built, so a port in use stops startup.
    receive: Arc<UdpSocket>,
    send: Arc<UdpSocket>,
    warning: Option<String>,
}

impl Udp {
    /// Must be called inside the runtime.
    fn bind(options: Options) -> Result<Udp> {
        let (at, port) = (options.recv_address, options.recv_port.get());
        let socket = |at: (&str, u16)| -> std::io::Result<Arc<UdpSocket>> {
            let socket = std::net::UdpSocket::bind(at)?;
            socket.set_nonblocking(true)?;
            Ok(Arc::new(UdpSocket::from_std(socket)?))
        };
        let receive = socket((&at.to_string(), port)).map_err(|e| {
            let moved_by = "--comm-udp-recv-port";
            Error::link(format!("udp {}", groundkit_core::options::listen_error(moved_by, &format!("{at}:{port}"), &e)))
        })?;
        let send = socket(("0.0.0.0", 0)).map_err(|e| Error::link(format!("udp: {e}")))?;
        let risk = "what anyone sends there is taken for data of the spacecraft";
        let warning = groundkit_core::options::exposure_warning("--comm-udp-recv-address", (at, port).into(), risk);
        Ok(Udp { address: options.address, receive, send, warning })
    }
}

#[async_trait]
impl Adapter for Udp {
    async fn connect(&mut self) -> Result<(Box<dyn LinkReader>, Box<dyn LinkWriter>, PeerInfo)> {
        // No connection exists: the address is resolved, so a name that does not resolve is reported.
        let to = tokio::net::lookup_host(&self.address)
            .await
            .ok()
            .and_then(|mut found| found.find(|a| a.is_ipv4()))
            .ok_or_else(|| Error::link(format!("udp {}: no such address", self.address)))?;
        // The datagrams are read as one stream of bytes: a frame may span two.
        let peer = PeerInfo { address: format!("udp {}", self.address), message_boundaries: false };
        Ok((Box::new(Reader::start(self.receive.clone())), Box::new(Writer(self.send.clone(), to)), peer))
    }

    fn warning(&self) -> Option<String> {
        self.warning.clone()
    }
}

type Datagram = std::io::Result<(Vec<u8>, OwnedSemaphorePermit)>;

/// The datagrams of the socket, taken from it by a task of their own as they arrive. The buffer of the
/// kernel for a socket is small (208 KiB by default on Linux) and what does not fit is dropped: flight
/// software that sends a file as one burst fills it while the link decodes and stores what it read.
struct Reader {
    datagrams: mpsc::UnboundedReceiver<Datagram>,
    drain: tokio::task::JoinHandle<()>,
}

impl Reader {
    fn start(socket: Arc<UdpSocket>) -> Reader {
        Reader::holding(socket, Arc::new(Semaphore::new(HELD as usize)))
    }

    /// `room` has one permit for each byte that may be held.
    fn holding(socket: Arc<UdpSocket>, room: Arc<Semaphore>) -> Reader {
        let (taken, datagrams) = mpsc::unbounded_channel();
        let drain = tokio::spawn(async move {
            // Room for the largest datagram: a shorter buffer would cut it.
            let mut datagram = vec![0u8; 65535];
            loop {
                let read = match socket.recv(&mut datagram).await {
                    // An empty datagram is not the end of the link.
                    Ok(0) => continue,
                    Ok(read) => read,
                    Err(error) => {
                        let _ = taken.send(Err(error));
                        return;
                    }
                };
                // A datagram is at most 65535 bytes.
                let Ok(permit) = room.clone().acquire_many_owned(read as u32).await else { return };
                if taken.send(Ok((datagram[..read].to_vec(), permit))).is_err() {
                    return;
                }
            }
        });
        Reader { datagrams, drain }
    }
}

impl Drop for Reader {
    /// The next connection reads the socket itself.
    fn drop(&mut self) {
        self.drain.abort();
    }
}

#[async_trait]
impl LinkReader for Reader {
    async fn read(&mut self, buf: &mut BytesMut) -> Result<usize> {
        match self.datagrams.recv().await {
            Some(Ok((datagram, _room))) => {
                buf.extend_from_slice(&datagram);
                Ok(datagram.len())
            }
            Some(Err(error)) => Err(Error::Io(error)),
            None => Ok(0),
        }
    }
}

struct Writer(Arc<UdpSocket>, std::net::SocketAddr);

#[async_trait]
impl LinkWriter for Writer {
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        self.0.send_to(data, self.1).await.map(|_| ()).map_err(Error::Io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter_at(recv_address: &str, address: &str, port: &str) -> Result<Udp> {
        let mut cfg = PluginConfig::default();
        cfg.set("address", address);
        cfg.set("recv-port", port);
        cfg.set("recv-address", recv_address);
        Udp::bind(Options::read(&cfg)?)
    }

    fn adapter(address: &str, port: &str) -> Result<Udp> {
        adapter_at("127.0.0.1", address, port)
    }

    #[tokio::test]
    async fn a_port_other_machines_reach_has_a_warning() {
        let free = std::net::UdpSocket::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port().to_string();
        assert_eq!(adapter("127.0.0.1:1", &free).unwrap().warning(), None);
        let warning = adapter_at("0.0.0.0", "127.0.0.1:1", &free).unwrap().warning().unwrap();
        assert!(warning.contains(&format!("--comm-udp-recv-address 0.0.0.0:{free}")), "{warning}");
    }

    #[tokio::test]
    async fn frames_go_to_the_address_and_datagrams_are_read_from_the_port() {
        let flight = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let free = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut udp = adapter(&flight.local_addr().unwrap().to_string(), &free.to_string()).unwrap();
        let (mut reader, mut writer, peer) = udp.connect().await.unwrap();
        assert!(!peer.message_boundaries);
        writer.write(b"up").await.unwrap();
        let mut got = [0u8; 16];
        let (n, _) = flight.recv_from(&mut got).await.unwrap();
        assert_eq!(&got[..n], b"up");
        flight.send_to(b"", ("127.0.0.1", free)).await.unwrap();
        flight.send_to(b"down", ("127.0.0.1", free)).await.unwrap();
        let mut buf = BytesMut::new();
        assert_eq!(reader.read(&mut buf).await.unwrap(), 4);
        assert_eq!(&buf[..], b"down");
        // A second adapter on the same port is refused when it is built.
        let refused = adapter("127.0.0.1:1", &free.to_string()).err().unwrap().to_string();
        assert!(
            refused.contains("another program holds this port") && refused.contains("--comm-udp-recv-port"),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn a_burst_larger_than_the_socket_buffer_is_held_until_the_link_reads_it() {
        let flight = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let free = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let udp = adapter(&flight.local_addr().unwrap().to_string(), &free.to_string()).unwrap();
        let room = Arc::new(Semaphore::new(HELD as usize));
        let held = || HELD as usize - room.available_permits();
        let mut reader = Reader::holding(udp.receive.clone(), room.clone());
        // 8 MiB, which no default socket buffer takes, sent while the link reads nothing. The sender waits
        // for each datagram to leave the socket, as flight software that paces itself to a reader would.
        let datagrams: u32 = 8 * 1024;
        let sent = async {
            for number in 0..datagrams {
                let mut datagram = number.to_be_bytes().to_vec();
                datagram.resize(1024, 0);
                flight.send_to(&datagram, ("127.0.0.1", free)).await.unwrap();
                while held() < (number as usize + 1) * 1024 {
                    tokio::task::yield_now().await;
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), sent).await.expect("datagrams left in the socket");
        for number in 0..datagrams {
            let mut buf = BytesMut::new();
            assert_eq!(reader.read(&mut buf).await.unwrap(), 1024);
            assert_eq!(buf[..4], number.to_be_bytes(), "datagram {number}");
        }
        assert_eq!(held(), 0);
    }

    #[tokio::test]
    async fn a_port_that_is_none_is_refused() {
        for port in ["0", "65536", "x", ""] {
            assert!(adapter("127.0.0.1:1", port).is_err(), "{port}");
        }
    }
}
