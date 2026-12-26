//! The encryption of a OneLibrary, which is SQLCipher 4 as it comes.
//!
//! Each page of 4096 bytes is encrypted by itself and ends with 80 bytes that
//! SQLite leaves alone: 16 that start the encryption, and 64 that prove the
//! page is whole. Every OneLibrary has the same key, and it has been public
//! since pyrekordbox documented it, so this keeps nothing secret. It is only
//! the form a player expects.

use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::Aes256;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha512};

const KEY: &[u8] = b"r8gddnr4k847830ar6cqzbkk0el6qytmb3trbbx805jm74vez64i5o8fnrqryqls";
const ROUNDS: u32 = 256_000;
pub(crate) const PAGE: usize = 4_096;
pub(crate) const RESERVED: usize = 80;
const START: usize = PAGE - RESERVED;
const PROOF: usize = PAGE - 64;
const SALT: usize = 16;
const MAGIC: &[u8; SALT] = b"SQLite format 3\0";

pub(crate) struct Cipher {
    salt: [u8; SALT],
    aes: Aes256,
    proof: [u8; 32],
}

impl Cipher {
    /// The salt sits in the file, where SQLite has its own name.
    pub(crate) fn new(salt: [u8; SALT]) -> Self {
        let mut key = [0; 32];
        pbkdf2::pbkdf2_hmac::<Sha512>(KEY, &salt, ROUNDS, &mut key);
        let mut proof = [0; 32];
        pbkdf2::pbkdf2_hmac::<Sha512>(&key, &salt.map(|byte| byte ^ 0x3a), 2, &mut proof);
        Self {
            salt,
            aes: Aes256::new(&key.into()),
            proof,
        }
    }

    /// The database in a file and its write-ahead log, in the clear. Nothing
    /// when a page is damaged or was made with another key.
    pub(crate) fn open(file: &[u8], log: &[u8]) -> Option<(Self, Vec<u8>)> {
        let cipher = Self::new(file.get(..SALT)?.try_into().ok()?);
        let mut pages: Vec<Vec<u8>> = file.chunks_exact(PAGE).map(<[u8]>::to_vec).collect();
        replay(&mut pages, log);
        let mut out = Vec::with_capacity(pages.len() * PAGE);
        for (index, page) in pages.iter().enumerate() {
            out.extend(cipher.decrypt(index, page)?);
        }
        out.get_mut(..SALT)?.copy_from_slice(MAGIC);
        Some((cipher, out))
    }

    pub(crate) fn seal(&self, plain: &[u8]) -> Vec<u8> {
        plain
            .chunks_exact(PAGE)
            .enumerate()
            .flat_map(|(index, page)| self.encrypt(index, page))
            .collect()
    }

    fn proof(&self, index: usize, page: &[u8]) -> Option<Hmac<Sha512>> {
        let from = if index == 0 { SALT } else { 0 };
        let mut proof = <Hmac<Sha512> as KeyInit>::new_from_slice(&self.proof).ok()?;
        proof.update(&page[from..PROOF]);
        proof.update(&(index as u32 + 1).to_le_bytes());
        Some(proof)
    }

    fn decrypt(&self, index: usize, page: &[u8]) -> Option<Vec<u8>> {
        self.proof(index, page)?.verify_slice(&page[PROOF..]).ok()?;
        let mut out = page.to_vec();
        let mut before: [u8; 16] = page[START..PROOF].get(..16)?.try_into().ok()?;
        let from = if index == 0 { SALT } else { 0 };
        for block in out[from..START].chunks_exact_mut(16) {
            let sealed: [u8; 16] = (&*block).try_into().ok()?;
            let mut open = sealed.into();
            self.aes.decrypt_block(&mut open);
            for (byte, (open, before)) in block.iter_mut().zip(open.iter().zip(before)) {
                *byte = open ^ before;
            }
            before = sealed;
        }
        out[START..].fill(0);
        Some(out)
    }

    fn encrypt(&self, index: usize, page: &[u8]) -> Vec<u8> {
        let mut out = page.to_vec();
        // It has to differ from page to page, not to be a secret.
        let mut first = Sha512::new();
        first.update(self.salt);
        first.update((index as u32).to_le_bytes());
        first.update(page);
        let mut before = [0; 16];
        before.copy_from_slice(&first.finalize()[..16]);
        out[START..START + 16].copy_from_slice(&before);
        out[START + 16..PROOF].fill(0);
        let from = if index == 0 { SALT } else { 0 };
        for block in out[from..START].chunks_exact_mut(16) {
            for (byte, before) in block.iter_mut().zip(before) {
                *byte ^= before;
            }
            let mut sealed = aes::Block::default();
            sealed.copy_from_slice(block);
            self.aes.encrypt_block(&mut sealed);
            block.copy_from_slice(&sealed);
            before.copy_from_slice(&sealed);
        }
        if index == 0 {
            out[..SALT].copy_from_slice(&self.salt);
        }
        if let Some(proof) = self.proof(index, &out) {
            out[PROOF..].copy_from_slice(&proof.finalize().into_bytes());
        }
        out
    }
}

/// Put the pages of a write-ahead log over those of the file, up to the last
/// change that was finished. rekordbox leaves nearly everything in the log.
fn replay(pages: &mut Vec<Vec<u8>>, log: &[u8]) {
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_be_bytes(log.get(at..at + 4)?.try_into().ok()?))
    };
    let little = match word(0) {
        Some(0x377f_0682) => true,
        Some(0x377f_0683) => false,
        _ => return,
    };
    let sum = |mut sum: (u32, u32), bytes: &[u8]| {
        for pair in bytes.chunks_exact(8) {
            let word = |at: usize| {
                let four = [pair[at], pair[at + 1], pair[at + 2], pair[at + 3]];
                if little { u32::from_le_bytes(four) } else { u32::from_be_bytes(four) }
            };
            sum.0 = sum.0.wrapping_add(word(0)).wrapping_add(sum.1);
            sum.1 = sum.1.wrapping_add(word(4)).wrapping_add(sum.0);
        }
        sum
    };
    if word(8) != Some(PAGE as u32) || log.len() < 32 {
        return;
    }
    let mut running = sum((0, 0), &log[..24]);
    if (word(24), word(28)) != (Some(running.0), Some(running.1)) {
        return;
    }
    let mut waiting: Vec<(usize, &[u8])> = Vec::new();
    for at in (32..).step_by(24 + PAGE) {
        let (Some(page), Some(number), Some(size)) =
            (log.get(at + 24..at + 24 + PAGE), word(at), word(at + 4))
        else {
            return;
        };
        running = sum(sum(running, &log[at..at + 8]), page);
        // What an older log left behind it does not carry the same marks.
        if log[at + 8..at + 16] != log[16..24]
            || (word(at + 16), word(at + 20)) != (Some(running.0), Some(running.1))
            || number == 0
        {
            return;
        }
        waiting.push((number as usize - 1, page));
        if size > 0 {
            pages.resize(size as usize, vec![0; PAGE]);
            for (index, page) in waiting.drain(..) {
                if let Some(place) = pages.get_mut(index) {
                    place.copy_from_slice(page);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_sealed_opens_again_and_a_changed_byte_does_not() {
        let mut plain: Vec<u8> = (0..PAGE * 3).map(|at| (at * 7 % 251) as u8).collect();
        plain[..16].copy_from_slice(MAGIC);
        for page in plain.chunks_exact_mut(PAGE) {
            page[START..].fill(0);
        }
        let mut sealed = Cipher::new([9; 16]).seal(&plain);
        assert_eq!(&sealed[..16], &[9; 16]);
        assert_eq!(Cipher::open(&sealed, b"").unwrap().1, plain);
        sealed[PAGE + 100] ^= 1;
        assert!(Cipher::open(&sealed, b"").is_none());
    }
}
