//! Cryptography runtime hooks (SHA-256, HMAC-SHA256, Argon2id) for Bitmunk.

mod sha256_fast;

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;

use bm_core::{BmBytes, BmStr};

pub fn abi_version() -> u32 {
    1
}

fn digest_to_hex_bm_str(bytes: &[u8]) -> BmStr {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if bytes.len() == 32 {
        let mut hex = [0u8; 64];
        for (i, &b) in bytes.iter().enumerate() {
            hex[i * 2] = HEX[(b >> 4) as usize];
            hex[i * 2 + 1] = HEX[(b & 0x0f) as usize];
        }
        return BmStr::from_rust_bytes(&hex);
    }
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0x0f) as usize]);
    }
    BmStr::from_rust_bytes(&out)
}

#[no_mangle]
pub extern "C" fn bm_crypto_sha256_hex(data: BmBytes) -> BmStr {
    let digest = sha256_fast::sha256_digest(data.as_bytes());
    digest_to_hex_bm_str(&digest)
}

#[no_mangle]
pub extern "C" fn bm_crypto_hmac_sha256_hex(key: BmBytes, msg: BmBytes) -> BmStr {
    let digest = sha256_fast::hmac_sha256_digest(key.as_bytes(), msg.as_bytes());
    digest_to_hex_bm_str(&digest)
}

#[no_mangle]
pub extern "C" fn bm_crypto_argon2_hash(pwd: BmStr) -> BmStr {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    match argon2.hash_password(pwd.as_bytes(), &salt) {
        Ok(phc) => BmStr::from_rust_str(&phc.to_string()),
        Err(_) => BmStr::empty(),
    }
}

#[no_mangle]
pub extern "C" fn bm_crypto_argon2_verify(pwd: BmStr, hash: BmStr) -> bool {
    let Ok(hash_str) = std::str::from_utf8(hash.as_bytes()) else {
        return false;
    };
    let Ok(parsed) = PasswordHash::new(hash_str) else {
        return false;
    };
    Argon2::default()
        .verify_password(pwd.as_bytes(), &parsed)
        .is_ok()
}
