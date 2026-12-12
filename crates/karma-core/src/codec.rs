use std::io;

use bytes::{Buf, Bytes, BytesMut};
use karma_proto::frame::{self, LEN_PREFIX, MAX_SERVER_FRAME};
use karma_proto::peer::{MAX_PEER_FRAME, PeerMessage};
use karma_proto::server::ServerRequest;
use tokio_util::codec::{Decoder, Encoder};

/// A frame split into its u32 code and undecoded payload.
///
/// Decoding the payload is left to the caller so that one malformed message
/// doesn't tear down the connection: the frame boundary is still intact.
#[derive(Debug, Clone)]
pub struct RawMessage {
    pub code: u32,
    pub payload: Bytes,
}

/// Framing for connections whose messages carry a u32 code: the server
/// connection and `P` peer connections.
#[derive(Debug, Clone)]
pub struct MessageCodec {
    max_body: usize,
}

impl MessageCodec {
    #[must_use]
    pub fn server() -> Self {
        Self {
            max_body: MAX_SERVER_FRAME,
        }
    }

    #[must_use]
    pub fn peer() -> Self {
        Self {
            max_body: MAX_PEER_FRAME,
        }
    }
}

impl Decoder for MessageCodec {
    type Item = RawMessage;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<RawMessage>> {
        let Some(total) = frame::frame_len(src, self.max_body).map_err(invalid_data)? else {
            if let Some(prefix) = src.first_chunk::<LEN_PREFIX>() {
                // Cap eager reservation so an unauthenticated 4-byte length
                // prefix cannot pre-allocate 128 MiB before body bytes arrive.
                const MAX_EAGER_RESERVE: usize = 64 * 1024;
                let body = u32::from_le_bytes(*prefix) as usize;
                let needed = (LEN_PREFIX + body).saturating_sub(src.len());
                src.reserve(needed.min(MAX_EAGER_RESERVE));
            }
            return Ok(None);
        };
        let mut body = src.split_to(total);
        body.advance(LEN_PREFIX);
        let (code, _) = frame::split_code_u32(&body).map_err(invalid_data)?;
        body.advance(4);
        Ok(Some(RawMessage {
            code,
            payload: body.freeze(),
        }))
    }
}

impl Encoder<&ServerRequest> for MessageCodec {
    type Error = io::Error;

    fn encode(&mut self, req: &ServerRequest, dst: &mut BytesMut) -> io::Result<()> {
        dst.extend_from_slice(&req.to_frame());
        Ok(())
    }
}

impl Encoder<PeerMessage> for MessageCodec {
    type Error = io::Error;

    fn encode(&mut self, msg: PeerMessage, dst: &mut BytesMut) -> io::Result<()> {
        self.encode(&msg, dst)
    }
}

impl Encoder<&PeerMessage> for MessageCodec {
    type Error = io::Error;

    fn encode(&mut self, msg: &PeerMessage, dst: &mut BytesMut) -> io::Result<()> {
        dst.extend_from_slice(&msg.to_frame());
        Ok(())
    }
}

impl Encoder<Bytes> for MessageCodec {
    type Error = io::Error;

    fn encode(&mut self, frame: Bytes, dst: &mut BytesMut) -> io::Result<()> {
        dst.extend_from_slice(&frame);
        Ok(())
    }
}

fn invalid_data(e: karma_proto::FrameError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_frames_split_across_reads() {
        let mut codec = MessageCodec::server();
        let mut buf = BytesMut::new();
        let frame = [6, 0, 0, 0, 66, 0, 0, 0, 0xaa, 0xbb, 5, 0, 0, 0];

        buf.extend_from_slice(&frame[..7]);
        assert!(codec.decode(&mut buf).unwrap().is_none());

        buf.extend_from_slice(&frame[7..]);
        let msg = codec.decode(&mut buf).unwrap().unwrap();
        assert_eq!(msg.code, 66);
        assert_eq!(&msg.payload[..], [0xaa, 0xbb]);
        // The start of the next frame is left in the buffer.
        assert_eq!(&buf[..], [5, 0, 0, 0]);
    }

    #[test]
    fn rejects_frame_without_code() {
        let mut codec = MessageCodec::server();
        let mut buf = BytesMut::from(&[2, 0, 0, 0, 1, 0][..]);
        assert!(codec.decode(&mut buf).is_err());
    }

    #[test]
    fn large_prefix_does_not_eagerly_reserve_full_frame() {
        let mut codec = MessageCodec::peer();
        let mut buf = BytesMut::from(&(128u32 * 1024 * 1024).to_le_bytes()[..]);
        assert!(codec.decode(&mut buf).unwrap().is_none());
        assert!(buf.capacity() <= 128 * 1024);
    }
}
