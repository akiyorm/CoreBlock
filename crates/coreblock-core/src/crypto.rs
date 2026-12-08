use std::fs;
use std::io;

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;

use crate::paths;

type HmacSha256 = Hmac<Sha256>;

/// HMAC anahtarını yükler; yoksa 32 baytlık yeni bir anahtar üretir.
pub fn load_or_create_secret() -> io::Result<Vec<u8>> {
    paths::ensure_dirs()?;
    load_key_at(&paths::secret_path())
}

pub(crate) fn load_key_at(path: &std::path::Path) -> io::Result<Vec<u8>> {
    if path.try_exists()? {
        use std::io::Read;
        let mut key = Vec::with_capacity(33);
        fs::File::open(path)?.take(33).read_to_end(&mut key)?;
        if key.len() == 32 {
            return Ok(key);
        }
        return Err(io::Error::other("Invalid signing key length"));
    }
    let mut key = vec![0u8; 32];
    OsRng.try_fill_bytes(&mut key).map_err(io::Error::other)?;
    let mut f = fs::File::create_new(&path)?;
    std::io::Write::write_all(&mut f, &key)?;
    f.sync_all()?;
    Ok(key)
}

pub fn sign(key: &[u8], data: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    hex::encode(mac.finalize().into_bytes())
}

pub fn verify(key: &[u8], data: &[u8], signature_hex: &str) -> bool {
    let Ok(expected) = hex::decode(signature_hex.trim()) else {
        return false;
    };
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    mac.verify_slice(&expected).is_ok()
}

pub fn hash_secret(value: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(value.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("Cannot hash credential: {e}"))
}

pub fn verify_secret(hash: &str, value: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(value.as_bytes(), &parsed)
        .is_ok()
}

/// Karışık olmayan, okunabilir tek kullanımlık kurtarma kodu:
/// `XXXXX-XXXXX-XXXXX-XXXXX`
pub fn generate_recovery_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0u8; 20];
    OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(23);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && i % 5 == 0 {
            out.push('-');
        }
        out.push(ALPHABET[(*b as usize) % ALPHABET.len()] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify() {
        let key = b"0123456789abcdef0123456789abcdef";
        let sig = sign(key, b"hello");
        assert!(verify(key, b"hello", &sig));
        assert!(!verify(key, b"hell0", &sig));
    }

    #[test]
    fn password_roundtrip() {
        let h = hash_secret("correct horse battery staple").unwrap();
        assert!(verify_secret(&h, "correct horse battery staple"));
        assert!(!verify_secret(&h, "wrong"));
    }

    #[test]
    fn recovery_code_shape() {
        let c = generate_recovery_code();
        assert_eq!(c.len(), 23);
        assert_eq!(c.matches('-').count(), 3);
    }
}
