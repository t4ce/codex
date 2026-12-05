//! Framed local control messages for the TRUEOS media worker.
//!
//! A reader must finish one frame before starting another. Use a single
//! independent reader when servicing media concurrently with the connection.

use std::io;
use std::net::Ipv4Addr;
use std::net::SocketAddrV4;

use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt;

use crate::MAX_FRAME_BYTES;
use crate::Message;
use crate::decode_frame;
use crate::encode_frame;

pub const ADDRESS: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9774);
pub const VERSION: u32 = 1;

pub async fn read_message(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<Message>> {
    let mut header = [0; 4];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    let length = u32::from_be_bytes(header) as usize;
    if length > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Callex frame exceeds limit",
        ));
    }

    let mut frame = vec![0; header.len() + length];
    frame[..header.len()].copy_from_slice(&header);
    reader.read_exact(&mut frame[header.len()..]).await?;
    let message = decode_frame(&frame)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "incomplete Callex frame"))?;
    Ok(Some(message))
}

pub async fn write_message(
    writer: &mut (impl AsyncWrite + Unpin),
    message: &Message,
) -> io::Result<()> {
    writer.write_all(&encode_frame(message)?).await
}
