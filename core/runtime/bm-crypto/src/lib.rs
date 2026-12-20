//! Cryptography runtime hooks (SHA-256, HMAC-SHA256, Argon2id) for Bitmunk.

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

use bm_core::{BmBytes, BmStr};

type HmacSha256 = Hmac<Sha256>;

pub fn abi_version() -> u32 {
    1
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[no_mangle]
pub extern "C" fn bm_crypto_sha256_hex(data: BmBytes) -> BmStr {
    let mut hasher = Sha256::new();
    hasher.update(data.as_bytes());
    let digest = hasher.finalize();
    BmStr::from_rust_str(&bytes_to_hex(&digest))
}

#[no_mangle]
pub extern "C" fn bm_crypto_hmac_sha256_hex(key: BmBytes, msg: BmBytes) -> BmStr {
    let mut mac = match HmacSha256::new_from_slice(key.as_bytes()) {
        Ok(m) => m,
        Err(_) => return BmStr::empty(),
    };
    mac.update(msg.as_bytes());
    let digest = mac.finalize().into_bytes();
    BmStr::from_rust_str(&bytes_to_hex(&digest))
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
