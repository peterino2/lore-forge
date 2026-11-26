//! Password hashing with Argon2id.

use std::sync::LazyLock;

use argon2::Argon2;
use argon2::PasswordHash;
use argon2::PasswordHasher;
use argon2::PasswordVerifier;

pub const MIN_LENGTH: usize = 10;
pub const MAX_LENGTH: usize = 1024;

/// A hash to verify against when the account does not exist, so a missing account takes as
/// long to reject as a wrong password.
static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| hash("not a real password"));

pub fn hash(password: &str) -> String {
    let salt = crate::crypto::random_bytes::<16>();
    Argon2::default()
        .hash_password_with_salt(password.as_bytes(), &salt)
        .expect("Argon2 hashing with default parameters cannot fail")
        .to_string()
}

pub fn verify(stored: &str, password: &str) -> bool {
    match PasswordHash::new(stored) {
        Ok(parsed) => Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok(),
        Err(_) => false,
    }
}

/// Spends the time a verification would, for a sign-in with an unknown username.
pub fn verify_dummy(password: &str) {
    let _ = verify(&DUMMY_HASH, password);
}

#[cfg(test)]
mod tests {
    #[test]
    fn round_trip() {
        let stored = super::hash("correct horse");
        assert!(super::verify(&stored, "correct horse"));
        assert!(!super::verify(&stored, "wrong horse"));
        assert!(!super::verify("garbage", "correct horse"));
    }
}
