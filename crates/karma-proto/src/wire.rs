//! Primitive wire types: little-endian integers, bools, and length-prefixed
//! strings and byte arrays.

use std::net::Ipv4Addr;

use crate::DecodeError;

/// Cursor over a message payload.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    #[must_use]
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    #[must_use]
    pub fn remaining(&self) -> usize {
        self.buf.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if self.buf.len() < n {
            return Err(DecodeError::UnexpectedEof {
                needed: n,
                remaining: self.buf.len(),
            });
        }
        let (head, tail) = self.buf.split_at(n);
        self.buf = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        Ok(self.take(N)?.try_into().expect("take returned N bytes"))
    }

    pub fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u16(&mut self) -> Result<u16, DecodeError> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Result<u32, DecodeError> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn i32(&mut self) -> Result<i32, DecodeError> {
        self.array().map(i32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Result<u64, DecodeError> {
        self.array().map(u64::from_le_bytes)
    }

    /// Any non-zero byte is `true`; other clients are not always strict.
    pub fn bool(&mut self) -> Result<bool, DecodeError> {
        Ok(self.u8()? != 0)
    }

    pub fn bytes(&mut self) -> Result<&'a [u8], DecodeError> {
        let len = self.u32()? as usize;
        self.take(len)
    }

    pub fn string(&mut self) -> Result<String, DecodeError> {
        self.bytes().map(decode_string)
    }

    /// IPv4 addresses are sent as a little-endian u32 whose most significant
    /// byte is the first octet.
    pub fn ipv4(&mut self) -> Result<Ipv4Addr, DecodeError> {
        self.u32().map(Ipv4Addr::from)
    }

    /// Reads a u32 count followed by that many items.
    pub fn list<T>(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Result<T, DecodeError>,
    ) -> Result<Vec<T>, DecodeError> {
        let count = self.u32()? as usize;
        // Bound initial pre-allocation by both payload headroom in bytes and
        // a small constant ceiling so a hostile count cannot trigger an OOM
        // abort via `count * size_of::<T>()` before items are actually parsed.
        let max_by_bytes = self.remaining() / std::mem::size_of::<T>().max(1);
        let initial_cap = count.min(max_by_bytes).min(1024);
        let mut items = Vec::with_capacity(initial_cap);
        for _ in 0..count {
            items.push(item(self)?);
        }
        Ok(items)
    }

    /// Reads an optional trailing field: `None` once the payload is exhausted.
    ///
    /// Many messages grew extra fields over the years that older clients and
    /// servers omit.
    pub fn optional<T>(
        &mut self,
        item: impl FnOnce(&mut Self) -> Result<T, DecodeError>,
    ) -> Result<Option<T>, DecodeError> {
        if self.is_empty() {
            Ok(None)
        } else {
            item(self).map(Some)
        }
    }
}

/// Strings are UTF-8 in practice, but old clients send Latin-1. Fall back to
/// it instead of failing, since every byte sequence is valid Latin-1.
#[must_use]
pub fn decode_string(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_owned(),
        Err(_) => raw.iter().copied().map(char::from).collect(),
    }
}

/// Builds a message payload, optionally inside a length-prefixed frame.
#[derive(Debug, Default, Clone)]
pub struct Writer {
    buf: Vec<u8>,
    framed: bool,
}

impl Writer {
    /// A bare payload without length prefix or code.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A frame with a u32 message code (server and peer messages).
    #[must_use]
    pub fn frame_u32(code: u32) -> Self {
        let mut w = Self {
            buf: vec![0; 4],
            framed: true,
        };
        w.u32(code);
        w
    }

    /// A frame with a u8 message code (peer init and distributed messages).
    #[must_use]
    pub fn frame_u8(code: u8) -> Self {
        let mut w = Self {
            buf: vec![0; 4],
            framed: true,
        };
        w.u8(code);
        w
    }

    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(u8::from(v))
    }

    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.u32(len_u32(v.len()));
        self.buf.extend_from_slice(v);
        self
    }

    pub fn string(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }

    /// Appends bytes as-is, without a length prefix.
    pub fn raw(&mut self, v: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(v);
        self
    }

    pub fn ipv4(&mut self, v: Ipv4Addr) -> &mut Self {
        self.u32(u32::from(v))
    }

    /// Writes a u32 count followed by each item.
    pub fn list<T>(&mut self, items: &[T], mut item: impl FnMut(&mut Self, &T)) -> &mut Self {
        self.u32(len_u32(items.len()));
        for i in items {
            item(self, i);
        }
        self
    }

    /// Returns the bytes, filling in the length prefix if this is a frame.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        if self.framed {
            let len = len_u32(self.buf.len() - 4);
            self.buf[..4].copy_from_slice(&len.to_le_bytes());
        }
        self.buf
    }
}

fn len_u32(len: usize) -> u32 {
    u32::try_from(len).expect("protocol values are limited to u32::MAX bytes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives_round_trip() {
        let mut w = Writer::new();
        w.u8(7)
            .u16(0xBEEF)
            .u32(0xDEAD_BEEF)
            .i32(-2)
            .u64(1 << 40)
            .bool(true)
            .string("héllo")
            .ipv4(Ipv4Addr::new(192, 168, 1, 20));
        let bytes = w.finish();

        let mut r = Reader::new(&bytes);
        assert_eq!(r.u8().unwrap(), 7);
        assert_eq!(r.u16().unwrap(), 0xBEEF);
        assert_eq!(r.u32().unwrap(), 0xDEAD_BEEF);
        assert_eq!(r.i32().unwrap(), -2);
        assert_eq!(r.u64().unwrap(), 1 << 40);
        assert!(r.bool().unwrap());
        assert_eq!(r.string().unwrap(), "héllo");
        assert_eq!(r.ipv4().unwrap(), Ipv4Addr::new(192, 168, 1, 20));
        assert!(r.is_empty());
    }

    #[test]
    fn ipv4_byte_order_matches_wire() {
        // 10.0.0.1 arrives as the bytes 01 00 00 0a.
        let mut r = Reader::new(&[0x01, 0x00, 0x00, 0x0a]);
        assert_eq!(r.ipv4().unwrap(), Ipv4Addr::new(10, 0, 0, 1));
    }

    #[test]
    fn latin1_fallback() {
        assert_eq!(decode_string(b"caf\xe9"), "café");
        assert_eq!(decode_string("café".as_bytes()), "café");
    }

    #[test]
    fn truncated_string_is_an_error() {
        let mut r = Reader::new(&[5, 0, 0, 0, b'a', b'b']);
        assert_eq!(
            r.string(),
            Err(DecodeError::UnexpectedEof {
                needed: 5,
                remaining: 2
            })
        );
    }

    #[test]
    fn hostile_list_count_does_not_overallocate() {
        let mut r = Reader::new(&[0xff, 0xff, 0xff, 0xff]);
        assert!(r.list(Reader::u32).is_err());

        // Large payload with hostile count for a 72-byte item must not pre-allocate gigabytes.
        let mut buf = vec![0u8; 64 * 1024];
        buf[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut r = Reader::new(&buf);
        let err = r.list(|r| -> Result<[u8; 72], DecodeError> {
            let s = r.string()?;
            if s.len() > 72 {
                return Err(DecodeError::Invalid("too long"));
            }
            Ok([0u8; 72])
        });
        assert!(err.is_err());
    }

    #[test]
    fn frame_length_is_patched() {
        let mut w = Writer::frame_u32(1);
        w.u8(9);
        assert_eq!(w.finish(), [5, 0, 0, 0, 1, 0, 0, 0, 9]);
    }
}
