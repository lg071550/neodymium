use super::{Error, Node, Result, http};
use nd_types::{MarketId, SignedTx};
use serde_json::Value;
use std::{collections::VecDeque, net::TcpStream, time::Duration};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;
pub struct Orders {
    socket: Socket,
    pending: VecDeque<u64>,
}
pub struct Books(Socket);
#[derive(Debug)]
pub struct Receipt {
    pub id: u64,
    pub status: u16,
    pub body: Value,
}
#[derive(Debug)]
pub struct Book {
    pub seq: u64,
    pub tick: u64,
    pub mark: u64,
    pub index: u64,
    pub bids: [(u64, u64); 5],
    pub asks: [(u64, u64); 5],
}

impl Node {
    fn socket(&self, path: &str, timeout: Duration) -> Result<Socket> {
        let base = self
            .base
            .strip_prefix("http")
            .ok_or_else(|| Error::Node("expected http(s) base URL".into()))?;
        let (mut socket, _) = tungstenite::connect(format!("ws{base}/v1/fast/{path}")).map_err(http)?;
        let tcp = match socket.get_mut() {
            MaybeTlsStream::Plain(s) => s,
            MaybeTlsStream::Rustls(s) => s.get_mut(),
            _ => return Err(Error::Node("unsupported transport".into())),
        };
        tcp.set_nodelay(true).map_err(http)?;
        tcp.set_read_timeout(Some(timeout)).map_err(http)?;
        tcp.set_write_timeout(Some(timeout)).map_err(http)?;
        Ok(socket)
    }
    pub fn fast_orders(&self, timeout: Duration) -> Result<Orders> {
        Ok(Orders {
            socket: self.socket("orders", timeout)?,
            pending: VecDeque::with_capacity(32),
        })
    }
    pub fn fast_book(&self, market: MarketId, timeout: Duration) -> Result<Books> {
        Ok(Books(self.socket(&format!("book/{market}"), timeout)?))
    }
}

fn read(socket: &mut Socket) -> Result<tungstenite::Bytes> {
    loop {
        match socket.read().map_err(http)? {
            Message::Binary(bytes) => return Ok(bytes),
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => return Err(Error::Node("stream closed or invalid frame".into())),
        }
    }
}

impl Orders {
    pub fn pending(&self) -> usize {
        self.pending.len()
    }
    pub fn send(&mut self, id: u64, tx: &SignedTx) -> Result<()> {
        if self.pending.len() >= 32 || self.pending.contains(&id) {
            return Err(Error::Node("pipeline full or duplicate pending id".into()));
        }
        let mut frame = Vec::with_capacity(256);
        frame.extend_from_slice(&id.to_le_bytes());
        borsh::to_writer(&mut frame, tx).map_err(http)?;
        if frame.len() > 65536 + 8 {
            return Err(Error::Node("transaction exceeds 64 KiB".into()));
        }
        self.socket.send(Message::Binary(frame.into())).map_err(http)?;
        self.pending.push_back(id);
        Ok(())
    }

    pub fn recv(&mut self) -> Result<Receipt> {
        let id = *self
            .pending
            .front()
            .ok_or_else(|| Error::Node("no outstanding request".into()))?;
        let frame = read(&mut self.socket)?;
        if frame.len() < 10 || frame[..8] != id.to_le_bytes() {
            return Err(Error::Node("receipt id mismatch".into()));
        }
        let status = u16::from_le_bytes(frame[8..10].try_into().unwrap());
        let body = serde_json::from_slice(&frame[10..]).map_err(http)?;
        self.pending.pop_front();
        Ok(Receipt { id, status, body })
    }
}
impl Books {
    pub fn recv(&mut self) -> Result<Book> {
        let data = read(&mut self.0)?;
        if data.len() != 192 {
            return Err(Error::Node("invalid book size".into()));
        }
        let word = |i: usize| u64::from_le_bytes(data[i * 8..i * 8 + 8].try_into().unwrap());
        let side = |n: usize| std::array::from_fn(|i| (word(n + i * 2), word(n + i * 2 + 1)));
        Ok(Book {
            seq: word(0),
            tick: word(1),
            mark: word(2),
            index: word(3),
            bids: side(4),
            asks: side(14),
        })
    }
}
