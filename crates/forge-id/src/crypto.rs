//! Randomness, hashing and the environment-supplied secret key.

use aes_gcm::Aes256Gcm;
use aes_gcm::KeyInit;
use aes_gcm::aead::Aead;
use aes_gcm::aead::Payload;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::Digest;
use sha2::Sha256;

/// Fills an array from the operating system's random source.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("the operating system's random source failed");
    bytes
}

/// A random 256-bit token in base64url, for session, refresh and device codes.
pub fn random_token() -> String {
    b64url(random_bytes::<32>())
}

/// SHA-256 of a high-entropy token, the form tokens are stored in. Tokens are random, so an
/// unsalted fast hash is enough to make a database leak useless.
pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub fn b64url(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

/// Compares two byte strings in constant time.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

#[derive(Debug, thiserror::Error)]
pub enum SecretKeyError {
    #[error("the secret key must be 32 bytes, base64-encoded")]
    Malformed,
}

#[derive(Debug, thiserror::Error)]
#[error("decrypting a stored secret failed; the secret key may have changed")]
pub struct DecryptError;

/// The 32-byte key, supplied through the environment, that encrypts provider secrets and
/// token signing keys at rest. It is never written to the data directory.
#[derive(Clone)]
pub struct SecretKey {
    cipher: Aes256Gcm,
}

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey(..)")
    }
}

impl SecretKey {
    pub fn from_base64(text: &str) -> Result<Self, SecretKeyError> {
        let bytes = STANDARD
            .decode(text.trim())
            .or_else(|_| URL_SAFE_NO_PAD.decode(text.trim()))
            .map_err(|_| SecretKeyError::Malformed)?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SecretKeyError> {
        if bytes.len() != 32 {
            return Err(SecretKeyError::Malformed);
        }
        let cipher = Aes256Gcm::new_from_slice(bytes).map_err(|_| SecretKeyError::Malformed)?;
        Ok(Self { cipher })
    }

    /// A new random key in the form [`SecretKey::from_base64`] reads.
    pub fn generate_base64() -> String {
        STANDARD.encode(random_bytes::<32>())
    }

    /// Encrypts `plaintext`, binding it to `context` so a ciphertext cannot be moved to
    /// another row or purpose. The result is the 12-byte nonce followed by the ciphertext.
    pub fn seal(&self, context: &str, plaintext: &[u8]) -> Vec<u8> {
        let nonce = random_bytes::<12>();
        let payload = Payload { msg: plaintext, aad: context.as_bytes() };
        let ciphertext = self
            .cipher
            .encrypt(&nonce.into(), payload)
            .expect("AES-GCM encryption of a short message cannot fail");
        let mut sealed = nonce.to_vec();
        sealed.extend_from_slice(&ciphertext);
        sealed
    }

    pub fn open(&self, context: &str, sealed: &[u8]) -> Result<Vec<u8>, DecryptError> {
        if sealed.len() < 12 {
            return Err(DecryptError);
        }
        let (nonce, ciphertext) = sealed.split_at(12);
        let nonce: [u8; 12] = nonce.try_into().map_err(|_| DecryptError)?;
        let payload = Payload { msg: ciphertext, aad: context.as_bytes() };
        self.cipher.decrypt(&nonce.into(), payload).map_err(|_| DecryptError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_round_trips_and_binds_context() {
        let key = SecretKey::from_base64(&SecretKey::generate_base64()).unwrap();
        let sealed = key.seal("a", b"secret");
        assert_eq!(key.open("a", &sealed).unwrap(), b"secret");
        assert!(key.open("b", &sealed).is_err());
        let other = SecretKey::from_base64(&SecretKey::generate_base64()).unwrap();
        assert!(other.open("a", &sealed).is_err());
    }

    #[test]
    fn rejects_short_keys() {
        assert!(SecretKey::from_base64("c2hvcnQ=").is_err());
    }
}
