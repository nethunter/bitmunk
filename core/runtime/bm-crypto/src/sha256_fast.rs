//! Fast single-pass SHA-256 and HMAC-SHA256 with runtime x86_64 BMI2/AVX2 dispatch.
//! Keeps state and rolling 16-word message schedule compact to avoid register spills.

const INITIAL_STATE: [u32; 8] = [
    0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a,
    0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19,
];

const ROUND_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5,
    0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
    0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3,
    0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
    0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc,
    0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
    0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13,
    0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
    0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3,
    0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5,
    0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208,
    0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
];

#[inline(always)]
fn sha_round(
    a: u32,
    b: u32,
    c: u32,
    d: &mut u32,
    e: u32,
    f: u32,
    g: u32,
    h: &mut u32,
    wk: u32,
) {
    let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
    let ch = (e & f) ^ ((!e) & g);
    let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(wk);
    let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
    let maj = (a & b) | (c & (a | b));
    let t2 = s0.wrapping_add(maj);
    *d = d.wrapping_add(t1);
    *h = t1.wrapping_add(t2);
}

#[inline(always)]
fn expand_word(w: &mut [u32; 16], idx: usize) -> u32 {
    let w15 = w[(idx + 1) & 15];
    let w2 = w[(idx + 14) & 15];
    let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
    let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
    let next = w[idx]
        .wrapping_add(s0)
        .wrapping_add(w[(idx + 9) & 15])
        .wrapping_add(s1);
    w[idx] = next;
    next
}

#[inline(always)]
fn compress_block_core(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 16];
    let mut i = 0;
    while i < 16 {
        let o = i * 4;
        w[i] = u32::from_be_bytes([block[o], block[o + 1], block[o + 2], block[o + 3]]);
        i += 1;
    }

    let mut a = state[0];
    let mut b = state[1];
    let mut c = state[2];
    let mut d = state[3];
    let mut e = state[4];
    let mut f = state[5];
    let mut g = state[6];
    let mut h = state[7];

    macro_rules! step8 {
        ($base:expr, $get:ident) => {
            sha_round(a, b, c, &mut d, e, f, g, &mut h, $get(&mut w, $base).wrapping_add(ROUND_K[$base]));
            sha_round(h, a, b, &mut c, d, e, f, &mut g, $get(&mut w, $base + 1).wrapping_add(ROUND_K[$base + 1]));
            sha_round(g, h, a, &mut b, c, d, e, &mut f, $get(&mut w, $base + 2).wrapping_add(ROUND_K[$base + 2]));
            sha_round(f, g, h, &mut a, b, c, d, &mut e, $get(&mut w, $base + 3).wrapping_add(ROUND_K[$base + 3]));
            sha_round(e, f, g, &mut h, a, b, c, &mut d, $get(&mut w, $base + 4).wrapping_add(ROUND_K[$base + 4]));
            sha_round(d, e, f, &mut g, h, a, b, &mut c, $get(&mut w, $base + 5).wrapping_add(ROUND_K[$base + 5]));
            sha_round(c, d, e, &mut f, g, h, a, &mut b, $get(&mut w, $base + 6).wrapping_add(ROUND_K[$base + 6]));
            sha_round(b, c, d, &mut e, f, g, h, &mut a, $get(&mut w, $base + 7).wrapping_add(ROUND_K[$base + 7]));
        };
    }

    #[inline(always)]
    fn load_w(w: &mut [u32; 16], r: usize) -> u32 {
        w[r & 15]
    }
    #[inline(always)]
    fn next_w(w: &mut [u32; 16], r: usize) -> u32 {
        expand_word(w, r & 15)
    }

    step8!(0, load_w);
    step8!(8, load_w);
    step8!(16, next_w);
    step8!(24, next_w);
    step8!(32, next_w);
    step8!(40, next_w);
    step8!(48, next_w);
    step8!(56, next_w);

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2", enable = "bmi1", enable = "bmi2")]
unsafe fn compress_blocks_avx2_bmi2(state: &mut [u32; 8], blocks: &[[u8; 64]]) {
    use core::arch::x86_64::*;

    macro_rules! rotr32_v {
        ($v:expr, $n:expr) => {
            _mm_or_si128(_mm_srli_epi32($v, $n), _mm_slli_epi32($v, 32 - $n))
        };
    }

    #[inline(always)]
    unsafe fn simd_sigma0(x: __m128i) -> __m128i {
        let r7 = rotr32_v!(x, 7);
        let r18 = rotr32_v!(x, 18);
        let s3 = _mm_srli_epi32(x, 3);
        _mm_xor_si128(_mm_xor_si128(r7, r18), s3)
    }

    #[inline(always)]
    unsafe fn simd_sigma1(x: __m128i) -> __m128i {
        let r17 = rotr32_v!(x, 17);
        let r19 = rotr32_v!(x, 19);
        let s10 = _mm_srli_epi32(x, 10);
        _mm_xor_si128(_mm_xor_si128(r17, r19), s10)
    }

    #[inline(always)]
    unsafe fn next_sched4(m0: __m128i, m1: __m128i, m2: __m128i, m3: __m128i) -> __m128i {
        let w15 = _mm_alignr_epi8(m1, m0, 4);
        let w7 = _mm_alignr_epi8(m3, m2, 4);
        let base = _mm_add_epi32(_mm_add_epi32(m0, w7), simd_sigma0(w15));
        let lo_w2 = _mm_srli_si128(m3, 8);
        let partial = _mm_add_epi32(base, simd_sigma1(lo_w2));
        let hi_w2 = _mm_slli_si128(partial, 8);
        _mm_add_epi32(partial, simd_sigma1(hi_w2))
    }

    let bswap = _mm_set_epi8(12, 13, 14, 15, 8, 9, 10, 11, 4, 5, 6, 7, 0, 1, 2, 3);
    let kptr = ROUND_K.as_ptr() as *const __m128i;
    let mut wk_uninit = std::mem::MaybeUninit::<[u32; 64]>::uninit();
    let wp = wk_uninit.as_mut_ptr() as *mut __m128i;
    let w32 = wk_uninit.as_ptr() as *const u32;

    for blk in blocks {
        let bp = blk.as_ptr() as *const __m128i;
        let mut m0 = _mm_shuffle_epi8(_mm_loadu_si128(bp), bswap);
        let mut m1 = _mm_shuffle_epi8(_mm_loadu_si128(bp.add(1)), bswap);
        let mut m2 = _mm_shuffle_epi8(_mm_loadu_si128(bp.add(2)), bswap);
        let mut m3 = _mm_shuffle_epi8(_mm_loadu_si128(bp.add(3)), bswap);

        _mm_storeu_si128(wp, _mm_add_epi32(m0, _mm_loadu_si128(kptr)));
        _mm_storeu_si128(wp.add(1), _mm_add_epi32(m1, _mm_loadu_si128(kptr.add(1))));
        _mm_storeu_si128(wp.add(2), _mm_add_epi32(m2, _mm_loadu_si128(kptr.add(2))));
        _mm_storeu_si128(wp.add(3), _mm_add_epi32(m3, _mm_loadu_si128(kptr.add(3))));

        let mut g_idx = 4usize;
        while g_idx < 16 {
            m0 = next_sched4(m0, m1, m2, m3);
            _mm_storeu_si128(wp.add(g_idx), _mm_add_epi32(m0, _mm_loadu_si128(kptr.add(g_idx))));
            m1 = next_sched4(m1, m2, m3, m0);
            _mm_storeu_si128(wp.add(g_idx + 1), _mm_add_epi32(m1, _mm_loadu_si128(kptr.add(g_idx + 1))));
            m2 = next_sched4(m2, m3, m0, m1);
            _mm_storeu_si128(wp.add(g_idx + 2), _mm_add_epi32(m2, _mm_loadu_si128(kptr.add(g_idx + 2))));
            m3 = next_sched4(m3, m0, m1, m2);
            _mm_storeu_si128(wp.add(g_idx + 3), _mm_add_epi32(m3, _mm_loadu_si128(kptr.add(g_idx + 3))));
            g_idx += 4;
        }

        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        let mut f = state[5];
        let mut g = state[6];
        let mut h = state[7];

        let mut r = 0usize;
        while r < 64 {
            sha_round(a, b, c, &mut d, e, f, g, &mut h, *w32.add(r));
            sha_round(h, a, b, &mut c, d, e, f, &mut g, *w32.add(r + 1));
            sha_round(g, h, a, &mut b, c, d, e, &mut f, *w32.add(r + 2));
            sha_round(f, g, h, &mut a, b, c, d, &mut e, *w32.add(r + 3));
            sha_round(e, f, g, &mut h, a, b, c, &mut d, *w32.add(r + 4));
            sha_round(d, e, f, &mut g, h, a, b, &mut c, *w32.add(r + 5));
            sha_round(c, d, e, &mut f, g, h, a, &mut b, *w32.add(r + 6));
            sha_round(b, c, d, &mut e, f, g, h, &mut a, *w32.add(r + 7));
            r += 8;
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sha", enable = "sse4.1")]
unsafe fn compress_blocks_shani(state: &mut [u32; 8], blocks: &[[u8; 64]]) {
    use core::arch::x86_64::*;
    let s0123 = _mm_loadu_si128(state.as_ptr() as *const __m128i);
    let s4567 = _mm_loadu_si128(state.as_ptr().add(4) as *const __m128i);
    let mut state0 = _mm_shuffle_epi32(s0123, 0xB1);
    let mut state1 = _mm_shuffle_epi32(s4567, 0x1B);
    let tmp = _mm_alignr_epi8(state0, state1, 8);
    state1 = _mm_blend_epi16(state1, state0, 0xF0);
    state0 = tmp;
    let bswap = _mm_set_epi8(12, 13, 14, 15, 8, 9, 10, 11, 4, 5, 6, 7, 0, 1, 2, 3);

    for blk in blocks {
        let save0 = state0;
        let save1 = state1;
        let ptr = blk.as_ptr() as *const __m128i;
        let mut m0 = _mm_shuffle_epi8(_mm_loadu_si128(ptr), bswap);
        let mut m1 = _mm_shuffle_epi8(_mm_loadu_si128(ptr.add(1)), bswap);
        let mut m2 = _mm_shuffle_epi8(_mm_loadu_si128(ptr.add(2)), bswap);
        let mut m3 = _mm_shuffle_epi8(_mm_loadu_si128(ptr.add(3)), bswap);

        let mut round4 = |msg: __m128i, k_off: usize| {
            let kv = _mm_loadu_si128(ROUND_K.as_ptr().add(k_off) as *const __m128i);
            let t = _mm_add_epi32(msg, kv);
            state1 = _mm_sha256rnds2_epu32(state1, state0, t);
            let t2 = _mm_shuffle_epi32(t, 0x0E);
            state0 = _mm_sha256rnds2_epu32(state0, state1, t2);
        };

        round4(m0, 0);
        round4(m1, 4);
        m0 = _mm_sha256msg1_epu32(m0, m1);
        round4(m2, 8);
        m1 = _mm_sha256msg1_epu32(m1, m2);
        round4(m3, 12);

        for r in (16..64).step_by(16) {
            m0 = _mm_add_epi32(m0, _mm_alignr_epi8(m3, m2, 4));
            m0 = _mm_sha256msg2_epu32(m0, m3);
            m2 = _mm_sha256msg1_epu32(m2, m3);
            round4(m0, r);

            m1 = _mm_add_epi32(m1, _mm_alignr_epi8(m0, m3, 4));
            m1 = _mm_sha256msg2_epu32(m1, m0);
            m3 = _mm_sha256msg1_epu32(m3, m0);
            round4(m1, r + 4);

            m2 = _mm_add_epi32(m2, _mm_alignr_epi8(m1, m0, 4));
            m2 = _mm_sha256msg2_epu32(m2, m1);
            if r + 16 < 64 {
                m0 = _mm_sha256msg1_epu32(m0, m1);
            }
            round4(m2, r + 8);

            m3 = _mm_add_epi32(m3, _mm_alignr_epi8(m2, m1, 4));
            m3 = _mm_sha256msg2_epu32(m3, m2);
            if r + 16 < 64 {
                m1 = _mm_sha256msg1_epu32(m1, m2);
            }
            round4(m3, r + 12);
        }

        state0 = _mm_add_epi32(state0, save0);
        state1 = _mm_add_epi32(state1, save1);
    }

    let t = _mm_shuffle_epi32(state0, 0x1B);
    let u = _mm_shuffle_epi32(state1, 0xB1);
    let out0 = _mm_blend_epi16(t, u, 0xF0);
    let out1 = _mm_alignr_epi8(u, t, 8);
    _mm_storeu_si128(state.as_mut_ptr() as *mut __m128i, out0);
    _mm_storeu_si128(state.as_mut_ptr().add(4) as *mut __m128i, out1);
}

#[inline(always)]
fn compress_blocks(state: &mut [u32; 8], blocks: &[[u8; 64]]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("sha")
            && std::arch::is_x86_feature_detected!("sse4.1")
        {
            unsafe { compress_blocks_shani(state, blocks) };
            return;
        }
        if std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("bmi1")
            && std::arch::is_x86_feature_detected!("bmi2")
        {
            unsafe { compress_blocks_avx2_bmi2(state, blocks) };
            return;
        }
    }
    for blk in blocks {
        compress_block_core(state, blk);
    }
}

pub fn sha256_digest(data: &[u8]) -> [u8; 32] {
    let mut state = INITIAL_STATE;
    let full = data.len() / 64;
    if full > 0 {
        let blocks = unsafe {
            std::slice::from_raw_parts(data.as_ptr() as *const [u8; 64], full)
        };
        compress_blocks(&mut state, blocks);
    }
    let rem = &data[full * 64..];
    let mut tail = [[0u8; 64]; 2];
    tail[0][..rem.len()].copy_from_slice(rem);
    tail[0][rem.len()] = 0x80;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let n_tail = if rem.len() < 56 {
        tail[0][56..64].copy_from_slice(&bit_len.to_be_bytes());
        1
    } else {
        tail[1][56..64].copy_from_slice(&bit_len.to_be_bytes());
        2
    };
    compress_blocks(&mut state, &tail[..n_tail]);

    let mut out = [0u8; 32];
    for (i, &w) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }
    out
}

pub fn hmac_sha256_digest(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut kbuf = [0u8; 64];
    if key.len() > 64 {
        let kd = sha256_digest(key);
        kbuf[..32].copy_from_slice(&kd);
    } else {
        kbuf[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= kbuf[i];
        opad[i] ^= kbuf[i];
    }

    // Inner hash: SHA256(ipad || msg)
    let mut state = INITIAL_STATE;
    compress_blocks(&mut state, &[ipad]);
    let full = msg.len() / 64;
    if full > 0 {
        let blocks = unsafe {
            std::slice::from_raw_parts(msg.as_ptr() as *const [u8; 64], full)
        };
        compress_blocks(&mut state, blocks);
    }
    let rem = &msg[full * 64..];
    let mut tail = [[0u8; 64]; 2];
    tail[0][..rem.len()].copy_from_slice(rem);
    tail[0][rem.len()] = 0x80;
    let inner_bits = ((64 + msg.len()) as u64).wrapping_mul(8);
    let n_tail = if rem.len() < 56 {
        tail[0][56..64].copy_from_slice(&inner_bits.to_be_bytes());
        1
    } else {
        tail[1][56..64].copy_from_slice(&inner_bits.to_be_bytes());
        2
    };
    compress_blocks(&mut state, &tail[..n_tail]);

    let mut inner_digest = [0u8; 32];
    for (i, &w) in state.iter().enumerate() {
        inner_digest[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }

    // Outer hash: SHA256(opad || inner_digest) — exact 96 bytes = 2 blocks
    let mut outer_blocks = [[0u8; 64]; 2];
    outer_blocks[0] = opad;
    outer_blocks[1][..32].copy_from_slice(&inner_digest);
    outer_blocks[1][32] = 0x80;
    let outer_bits = (96u64 * 8).to_be_bytes();
    outer_blocks[1][56..64].copy_from_slice(&outer_bits);

    let mut ostate = INITIAL_STATE;
    compress_blocks(&mut ostate, &outer_blocks);
    let mut out = [0u8; 32];
    for (i, &w) in ostate.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hmac::{Hmac, Mac};
    use sha2::{Digest, Sha256};

    #[test]
    fn sha256_matches_reference_all_lengths() {
        for len in 0..=260 {
            let data: Vec<u8> = (0..len).map(|i| ((i * 37 + 13) & 0xff) as u8).collect();
            let got = sha256_digest(&data);
            let want: [u8; 32] = Sha256::digest(&data).into();
            assert_eq!(got, want, "sha256 mismatch at len={}", len);
        }
        let big: Vec<u8> = (0..8193).map(|i| ((i * 73 + 5) & 0xff) as u8).collect();
        let want_big: [u8; 32] = Sha256::digest(&big).into();
        assert_eq!(sha256_digest(&big), want_big);
    }

    #[test]
    fn hmac_sha256_matches_reference() {
        type HmacSha256 = Hmac<Sha256>;
        for klen in [0usize, 1, 16, 63, 64, 65, 130] {
            let key: Vec<u8> = (0..klen).map(|i| ((i * 19 + 3) & 0xff) as u8).collect();
            for mlen in [0usize, 1, 55, 56, 64, 128, 257] {
                let msg: Vec<u8> = (0..mlen).map(|i| ((i * 41 + 7) & 0xff) as u8).collect();
                let got = hmac_sha256_digest(&key, &msg);
                let mut mac = HmacSha256::new_from_slice(&key).unwrap();
                mac.update(&msg);
                let want: [u8; 32] = mac.finalize().into_bytes().into();
                assert_eq!(got, want, "hmac mismatch klen={} mlen={}", klen, mlen);
            }
        }
    }
}
