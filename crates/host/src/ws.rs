//! A small WebSocket writer for the deck feed.
//!
//! We write one text frame of deck state at a time. What the window sends
//! back is handed on as text: [`crate::desk`] reads it.

use std::io::{self, Read, Write};
use std::net::TcpStream;

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub(crate) struct Client {
    stream: TcpStream,
    pending: Vec<u8>,
}

impl Client {
    pub(crate) fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            pending: Vec::new(),
        }
    }

    /// Read whatever the browser has sent and add its text frames to `heard`,
    /// in order. `false` means the socket is done.
    pub(crate) fn pump(&mut self, heard: &mut Vec<String>) -> bool {
        let mut buf = [0u8; 2048];
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => return false,
                Ok(n) => {
                    self.pending.extend_from_slice(&buf[..n]);
                    if self.pending.len() > 16_384 {
                        return false;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => return false,
            }
        }
        loop {
            match self.next_frame() {
                Frame::NeedMore => return true,
                Frame::Done => {}
                Frame::Text(payload) => heard.extend(String::from_utf8(payload)),
                Frame::Close => return false,
                Frame::Ping(payload) => {
                    if !self.send(0xA, &payload) {
                        return false;
                    }
                }
            }
        }
    }

    pub(crate) fn send_text(&mut self, text: &str) -> bool {
        self.send(0x1, text.as_bytes())
    }

    fn send(&mut self, opcode: u8, payload: &[u8]) -> bool {
        if payload.len() > 60_000 {
            return false;
        }
        let mut frame = Vec::with_capacity(payload.len() + 4);
        frame.push(0x80 | opcode);
        if payload.len() < 126 {
            frame.push(payload.len() as u8);
        } else {
            frame.push(126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        match self.stream.write(&frame) {
            Ok(n) if n == frame.len() => true,
            Ok(_) => false,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => true,
            Err(_) => false,
        }
    }

    fn next_frame(&mut self) -> Frame {
        if self.pending.len() < 2 {
            return Frame::NeedMore;
        }
        let whole = self.pending[0] & 0x80 != 0;
        let opcode = self.pending[0] & 0x0f;
        let masked = self.pending[1] & 0x80 != 0;
        let short = (self.pending[1] & 0x7f) as usize;
        let mut header = 2usize;
        let len = if short == 126 {
            if self.pending.len() < 4 {
                return Frame::NeedMore;
            }
            header = 4;
            u16::from_be_bytes([self.pending[2], self.pending[3]]) as usize
        } else if short == 127 {
            return Frame::Close;
        } else {
            short
        };
        if !masked {
            return Frame::Close;
        }
        let total = header + 4 + len;
        if self.pending.len() < total {
            return Frame::NeedMore;
        }
        let mask = [
            self.pending[header],
            self.pending[header + 1],
            self.pending[header + 2],
            self.pending[header + 3],
        ];
        let mut payload = self.pending[header + 4..total].to_vec();
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
        self.pending.drain(..total);
        match opcode {
            0x8 => Frame::Close,
            0x9 => Frame::Ping(payload),
            // A control message is one whole frame. Pieces are not joined.
            0x1 if whole => Frame::Text(payload),
            _ => Frame::Done,
        }
    }
}

enum Frame {
    NeedMore,
    Done,
    Close,
    Ping(Vec<u8>),
    Text(Vec<u8>),
}

pub(crate) fn accept_key(key: &str) -> String {
    let mut material = String::with_capacity(key.len() + GUID.len());
    material.push_str(key.trim());
    material.push_str(GUID);
    base64(&sha1(material.as_bytes()))
}

fn sha1(message: &[u8]) -> [u8; 20] {
    let mut hash = [
        0x6745_2301u32,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (message.len() as u64).saturating_mul(8);
    let mut data = Vec::with_capacity(message.len() + 72);
    data.extend_from_slice(message);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in data.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for (index, block) in chunk.as_chunks::<4>().0.iter().enumerate() {
            words[index] = u32::from_be_bytes(*block);
        }
        for index in 16..80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (hash[0], hash[1], hash[2], hash[3], hash[4]);
        for (index, word) in words.iter().enumerate() {
            let (mixed, constant) = match index {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(mixed)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        hash[0] = hash[0].wrapping_add(a);
        hash[1] = hash[1].wrapping_add(b);
        hash[2] = hash[2].wrapping_add(c);
        hash[3] = hash[3].wrapping_add(d);
        hash[4] = hash[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (index, word) in hash.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut index = 0;
    while index + 3 <= bytes.len() {
        let packed = ((bytes[index] as u32) << 16)
            | ((bytes[index + 1] as u32) << 8)
            | bytes[index + 2] as u32;
        out.push(TABLE[((packed >> 18) & 63) as usize] as char);
        out.push(TABLE[((packed >> 12) & 63) as usize] as char);
        out.push(TABLE[((packed >> 6) & 63) as usize] as char);
        out.push(TABLE[(packed & 63) as usize] as char);
        index += 3;
    }
    if index < bytes.len() {
        let mut packed = (bytes[index] as u32) << 16;
        if index + 1 < bytes.len() {
            packed |= (bytes[index + 1] as u32) << 8;
        }
        out.push(TABLE[((packed >> 18) & 63) as usize] as char);
        out.push(TABLE[((packed >> 12) & 63) as usize] as char);
        if index + 1 < bytes.len() {
            out.push(TABLE[((packed >> 6) & 63) as usize] as char);
            out.push('=');
        } else {
            out.push('=');
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_nonce_matches_the_websocket_rfc() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
