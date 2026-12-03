//! An address where nothing answers.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::{TcpListener, TcpSocket, TcpStream};

/// A socket that listens and never accepts, with its queue full, so a connection to it waits
/// for its timeout as one to a host that is down does. Once it is dropped the address refuses.
pub struct DeadAddress {
    listener: TcpListener,
    _queued: Vec<TcpStream>,
}

impl DeadAddress {
    pub async fn start() -> io::Result<Self> {
        let socket = TcpSocket::new_v4()?;
        socket.bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
        let listener = socket.listen(0)?;
        let address = listener.local_addr()?;
        let mut queued = Vec::new();
        while queued.len() < 64 {
            let connect = TcpStream::connect(address);
            match tokio::time::timeout(Duration::from_millis(300), connect).await {
                Ok(stream) => queued.push(stream?),
                Err(_) => {
                    return Ok(Self {
                        listener,
                        _queued: queued,
                    });
                }
            }
        }
        Err(io::Error::other("the listening queue never filled"))
    }

    pub fn addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}
