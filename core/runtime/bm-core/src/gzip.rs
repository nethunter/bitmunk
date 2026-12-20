//! Deterministic RFC 1952 gzip encoder (LZ77 + RFC 1951 fixed Huffman DEFLATE).
//! Zero external dependencies; fixed `MTIME = 0` for reproducible OCI container digests.

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];

const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];

const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];

const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

const HASH_BITS: usize = 15;
const HASH_SIZE: usize = 1 << HASH_BITS;
const HASH_MASK: usize = HASH_SIZE - 1;
const WINDOW_SIZE: usize = 32768;
const MAX_MATCH: usize = 258;
const MIN_MATCH: usize = 3;
const MAX_CHAIN: usize = 32;

struct BitWriter {
    out: Vec<u8>,
    bit_buf: u64,
    bit_count: u32,
}

impl BitWriter {
    fn new(capacity: usize) -> Self {
        Self {
            out: Vec::with_capacity(capacity),
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn write_bits_lsb(&mut self, val: u32, nbits: u32) {
        self.bit_buf |= (val as u64) << self.bit_count;
        self.bit_count += nbits;
        while self.bit_count >= 8 {
            self.out.push((self.bit_buf & 0xff) as u8);
            self.bit_buf >>= 8;
            self.bit_count -= 8;
        }
    }

    #[inline]
    fn write_huff_msb(&mut self, code: u32, nbits: u32) {
        let rev = (code.reverse_bits()) >> (32 - nbits);
        self.write_bits_lsb(rev, nbits);
    }

    #[inline]
    fn write_litlen(&mut self, sym: u16) {
        if sym <= 143 {
            self.write_huff_msb(0x30 + sym as u32, 8);
        } else if sym <= 255 {
            self.write_huff_msb(0x190 + (sym - 144) as u32, 9);
        } else if sym <= 279 {
            self.write_huff_msb((sym - 256) as u32, 7);
        } else {
            self.write_huff_msb(0xc0 + (sym - 280) as u32, 8);
        }
    }

    #[inline]
    fn write_match(&mut self, length: usize, distance: usize) {
        let len_u16 = length as u16;
        let mut lidx = 28usize;
        for i in 0..28 {
            if len_u16 < LEN_BASE[i + 1] {
                lidx = i;
                break;
            }
        }
        self.write_litlen(257 + lidx as u16);
        let lextra = LEN_EXTRA[lidx] as u32;
        if lextra > 0 {
            self.write_bits_lsb((len_u16 - LEN_BASE[lidx]) as u32, lextra);
        }

        let dist_u16 = distance as u16;
        let mut didx = 29usize;
        for i in 0..29 {
            if dist_u16 < DIST_BASE[i + 1] {
                didx = i;
                break;
            }
        }
        self.write_huff_msb(didx as u32, 5);
        let dextra = DIST_EXTRA[didx] as u32;
        if dextra > 0 {
            self.write_bits_lsb((dist_u16 - DIST_BASE[didx]) as u32, dextra);
        }
    }

    fn flush_byte(&mut self) {
        if self.bit_count > 0 {
            self.out.push((self.bit_buf & 0xff) as u8);
            self.bit_buf = 0;
            self.bit_count = 0;
        }
    }
}

#[inline]
fn hash3(data: &[u8], pos: usize) -> usize {
    let v = ((data[pos] as usize) << 10)
        ^ ((data[pos + 1] as usize) << 5)
        ^ (data[pos + 2] as usize);
    (v.wrapping_mul(2654435761)) & HASH_MASK
}

pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

pub fn gzip_compress(data: &[u8]) -> Vec<u8> {
    let mut bw = BitWriter::new(data.len() / 2 + 64);

    // Deterministic RFC 1952 gzip header (MTIME = 0, OS = unknown)
    bw.out
        .extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);

    // Single final fixed-Huffman DEFLATE block: BFINAL=1, BTYPE=01 -> LSB bits 1, 1, 0 -> 0b011
    bw.write_bits_lsb(0b011, 3);

    let n = data.len();
    if n > 0 {
        let mut head = vec![u32::MAX; HASH_SIZE];
        let mut prev = vec![u32::MAX; WINDOW_SIZE];
        let mut pos = 0usize;

        while pos < n {
            let mut best_len = 0usize;
            let mut best_dist = 0usize;

            if pos + MIN_MATCH <= n {
                let h = hash3(data, pos);
                let mut cand = head[h];
                prev[pos & (WINDOW_SIZE - 1)] = cand;
                head[h] = pos as u32;

                let max_len = MAX_MATCH.min(n - pos);
                let mut steps = 0usize;
                while cand != u32::MAX && steps < MAX_CHAIN {
                    let cpos = cand as usize;
                    if pos <= cpos || pos - cpos > WINDOW_SIZE {
                        break;
                    }
                    let dist = pos - cpos;
                    if data[cpos] == data[pos]
                        && data[cpos + best_len] == data[pos + best_len]
                    {
                        let mut mlen = 0usize;
                        while mlen < max_len && data[cpos + mlen] == data[pos + mlen] {
                            mlen += 1;
                        }
                        if mlen >= MIN_MATCH && mlen > best_len {
                            best_len = mlen;
                            best_dist = dist;
                            if best_len == max_len {
                                break;
                            }
                        }
                    }
                    let next_cand = prev[cpos & (WINDOW_SIZE - 1)];
                    if next_cand >= cand {
                        break;
                    }
                    cand = next_cand;
                    steps += 1;
                }
            }

            if best_len >= MIN_MATCH {
                bw.write_match(best_len, best_dist);
                let end = pos + best_len;
                pos += 1;
                while pos < end {
                    if pos + MIN_MATCH <= n {
                        let h = hash3(data, pos);
                        prev[pos & (WINDOW_SIZE - 1)] = head[h];
                        head[h] = pos as u32;
                    }
                    pos += 1;
                }
            } else {
                bw.write_litlen(data[pos] as u16);
                pos += 1;
            }
        }
    }

    // End of block (256)
    bw.write_litlen(256);
    bw.flush_byte();

    // RFC 1952 trailer: CRC32 + ISIZE (little-endian)
    let crc = crc32_ieee(data);
    let isize_val = data.len() as u32;
    bw.out.extend_from_slice(&crc.to_le_bytes());
    bw.out.extend_from_slice(&isize_val.to_le_bytes());

    bw.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn gunzip_via_cli(gz: &[u8]) -> Vec<u8> {
        let mut child = Command::new("gzip")
            .arg("-dc")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn gzip -dc");
        child.stdin.as_mut().unwrap().write_all(gz).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "gzip -dc failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    #[test]
    fn gzip_roundtrip_empty_text_and_binary() {
        let samples: Vec<Vec<u8>> = vec![
            vec![],
            b"hello world".to_vec(),
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_vec(),
            (0..8192).map(|i| ((i * 31 + (i / 17)) & 0xff) as u8).collect(),
            b"The quick brown fox jumps over the lazy dog. ".repeat(500),
        ];
        for sample in samples {
            let gz = gzip_compress(&sample);
            let gz2 = gzip_compress(&sample);
            assert_eq!(gz, gz2, "gzip output must be deterministic");
            let dec = gunzip_via_cli(&gz);
            assert_eq!(dec, sample);
        }
    }
}
