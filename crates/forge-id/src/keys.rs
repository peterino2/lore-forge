//! Token signing keys and the JWTs signed with them.
//!
//! Keys are ES256 (P-256), persisted encrypted under the [`SecretKey`] so they survive
//! restarts. The JWKS lists the current key and the previous one, so tokens signed just
//! before a rotation keep verifying, and `loreserver` re-fetches keys when it meets an
//! unknown key ID.
//!
//! Only tokens this issuer signed are ever verified here, so verification accepts exactly the
//! form this module produces: `alg` ES256, `typ` `at+jwt` and a known `kid`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::RwLock;

use forge_store::SqlitePool;
use forge_store::sqlx;
use p256::ecdsa::Signature;
use p256::ecdsa::SigningKey;
use p256::ecdsa::VerifyingKey;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::signature::Verifier;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::crypto::SecretKey;
use crate::crypto::b64url;
use crate::crypto::b64url_decode;
use crate::crypto::random_bytes;

pub const ALG: &str = "ES256";
pub const TYP: &str = "at+jwt";

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("signing key {0} cannot be decrypted with the configured secret key")]
    Undecryptable(String),
    #[error("signing key {0} is corrupt")]
    Corrupt(String),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum JwtError {
    #[error("not a JWT")]
    Malformed,
    #[error("not signed the way this issuer signs")]
    UnexpectedHeader,
    #[error("signed with an unknown key")]
    UnknownKey,
    #[error("bad signature")]
    BadSignature,
    #[error("claims are not the expected shape")]
    Claims,
}

struct Ring {
    kid: String,
    signing: SigningKey,
    verifying: HashMap<String, VerifyingKey>,
    jwks: serde_json::Value,
}

/// The issuer's signing keys, loaded into memory.
pub struct Keys {
    pool: SqlitePool,
    secret: SecretKey,
    ring: RwLock<Arc<Ring>>,
}

fn jwk(kid: &str, key: &VerifyingKey) -> serde_json::Value {
    let point = key.to_sec1_point(false);
    json!({
        "kty": "EC",
        "crv": "P-256",
        "x": b64url(point.x().expect("uncompressed point has x")),
        "y": b64url(point.y().expect("uncompressed point has y")),
        "kid": kid,
        "alg": ALG,
        "use": "sig",
    })
}

fn generate() -> SigningKey {
    loop {
        if let Ok(key) = SigningKey::from_slice(&random_bytes::<32>()) {
            return key;
        }
    }
}

fn context(kid: &str) -> String {
    format!("lore-forge signing key {kid}")
}

impl Keys {
    /// Loads the stored keys, creating the first one on a new instance.
    pub async fn load_or_create(pool: SqlitePool, secret: SecretKey) -> Result<Self, KeyError> {
        let has_current: Option<(String,)> =
            sqlx::query_as("SELECT kid FROM signing_keys WHERE state = 'current'")
                .fetch_optional(&pool)
                .await?;
        if has_current.is_none() {
            insert_new(&pool, &secret).await?;
            tracing::info!("created the first token signing key");
        }
        let ring = load(&pool, &secret).await?;
        Ok(Self { pool, secret, ring: RwLock::new(Arc::new(ring)) })
    }

    /// Makes a new key current. The old current key stays in the JWKS as the previous key;
    /// the key before it is retired and its tokens stop verifying.
    pub async fn rotate(&self) -> Result<(), KeyError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE signing_keys SET state = 'retired' WHERE state = 'previous'")
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE signing_keys SET state = 'previous' WHERE state = 'current'")
            .execute(&mut *tx)
            .await?;
        insert_new(&mut *tx, &self.secret).await?;
        forge_store::audit(&mut *tx, None, "keys.rotate", "", "").await?;
        tx.commit().await?;
        let ring = load(&self.pool, &self.secret).await?;
        *self.ring.write().expect("key ring lock") = Arc::new(ring);
        Ok(())
    }

    /// Re-reads the keys from the database, so a rotation made by another process (the
    /// `rotate-signing-key` command) reaches this one.
    pub async fn reload(&self) -> Result<(), KeyError> {
        let ring = load(&self.pool, &self.secret).await?;
        *self.ring.write().expect("key ring lock") = Arc::new(ring);
        Ok(())
    }

    /// The current key's ID and when it was created.
    pub async fn current(&self) -> Result<Option<(String, i64)>, sqlx::Error> {
        sqlx::query_as("SELECT kid, created_at FROM signing_keys WHERE state = 'current'")
            .fetch_optional(&self.pool)
            .await
    }

    fn ring(&self) -> Arc<Ring> {
        self.ring.read().expect("key ring lock").clone()
    }

    /// The public keys for the JWKS endpoint.
    pub fn jwks(&self) -> serde_json::Value {
        self.ring().jwks.clone()
    }

    /// Signs `claims` as an `at+jwt` with the current key.
    pub fn sign<C: Serialize>(&self, claims: &C) -> String {
        let ring = self.ring();
        let header = json!({ "alg": ALG, "typ": TYP, "kid": ring.kid });
        let input = format!(
            "{}.{}",
            b64url(serde_json::to_vec(&header).expect("header serialises")),
            b64url(serde_json::to_vec(claims).expect("claims serialise")),
        );
        let signature: Signature = ring.signing.sign(input.as_bytes());
        format!("{input}.{}", b64url(signature.to_bytes()))
    }

    /// Checks the signature of a token this issuer signed and decodes its claims. Says
    /// nothing about expiry or audience; callers check those.
    pub fn verify<C: DeserializeOwned>(&self, token: &str) -> Result<C, JwtError> {
        let mut parts = token.split('.');
        let (Some(header), Some(payload), Some(signature), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(JwtError::Malformed);
        };
        let header_json: serde_json::Value =
            serde_json::from_slice(&b64url_decode(header).ok_or(JwtError::Malformed)?)
                .map_err(|_| JwtError::Malformed)?;
        if header_json.get("alg").and_then(|v| v.as_str()) != Some(ALG)
            || header_json.get("typ").and_then(|v| v.as_str()) != Some(TYP)
        {
            return Err(JwtError::UnexpectedHeader);
        }
        let kid = header_json.get("kid").and_then(|v| v.as_str()).ok_or(JwtError::UnexpectedHeader)?;
        let ring = self.ring();
        let key = ring.verifying.get(kid).ok_or(JwtError::UnknownKey)?;
        let signature = b64url_decode(signature).ok_or(JwtError::Malformed)?;
        let signature = Signature::from_slice(&signature).map_err(|_| JwtError::BadSignature)?;
        let signed = &token[..header.len() + 1 + payload.len()];
        key.verify(signed.as_bytes(), &signature).map_err(|_| JwtError::BadSignature)?;
        serde_json::from_slice(&b64url_decode(payload).ok_or(JwtError::Malformed)?)
            .map_err(|_| JwtError::Claims)
    }
}

async fn insert_new<'e, E>(executor: E, secret: &SecretKey) -> Result<(), KeyError>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    let key = generate();
    let kid = b64url(random_bytes::<12>());
    let public = jwk(&kid, key.verifying_key());
    let sealed = secret.seal(&context(&kid), &key.to_bytes());
    sqlx::query(
        "INSERT INTO signing_keys (kid, alg, private_key, public_jwk, state, created_at)
         VALUES (?, ?, ?, ?, 'current', ?)",
    )
    .bind(&kid)
    .bind(ALG)
    .bind(sealed)
    .bind(public.to_string())
    .bind(forge_store::now())
    .execute(executor)
    .await?;
    Ok(())
}

async fn load(pool: &SqlitePool, secret: &SecretKey) -> Result<Ring, KeyError> {
    let rows: Vec<(String, Vec<u8>, String)> = sqlx::query_as(
        "SELECT kid, private_key, state FROM signing_keys
          WHERE state IN ('current', 'previous') ORDER BY state = 'current' DESC",
    )
    .fetch_all(pool)
    .await?;
    let mut current = None;
    let mut verifying = HashMap::new();
    let mut public = Vec::new();
    for (kid, sealed, state) in rows {
        let bytes = secret
            .open(&context(&kid), &sealed)
            .map_err(|_| KeyError::Undecryptable(kid.clone()))?;
        let signing =
            SigningKey::from_slice(&bytes).map_err(|_| KeyError::Corrupt(kid.clone()))?;
        let verifying_key = *signing.verifying_key();
        public.push(jwk(&kid, &verifying_key));
        verifying.insert(kid.clone(), verifying_key);
        if state == "current" {
            current = Some((kid, signing));
        }
    }
    let (kid, signing) = current.ok_or_else(|| KeyError::Corrupt("current".into()))?;
    Ok(Ring { kid, signing, verifying, jwks: json!({ "keys": public }) })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn keys(store: &forge_store::Store, secret: &SecretKey) -> Keys {
        Keys::load_or_create(store.pool().clone(), secret.clone()).await.unwrap()
    }

    #[tokio::test]
    async fn signs_verifies_and_survives_restart() {
        let store = forge_store::testing::store().await;
        let secret = SecretKey::from_base64(&SecretKey::generate_base64()).unwrap();
        let first = keys(&store, &secret).await;
        let token = first.sign(&json!({ "sub": "u1" }));
        let claims: serde_json::Value = first.verify(&token).unwrap();
        assert_eq!(claims["sub"], "u1");

        let reloaded = keys(&store, &secret).await;
        assert_eq!(reloaded.jwks(), first.jwks());
        let _: serde_json::Value = reloaded.verify(&token).unwrap();
    }

    #[tokio::test]
    async fn rejects_tampering_and_foreign_headers() {
        let store = forge_store::testing::store().await;
        let secret = SecretKey::from_base64(&SecretKey::generate_base64()).unwrap();
        let keys = keys(&store, &secret).await;
        let token = keys.sign(&json!({ "sub": "u1" }));
        let (signed, signature) = token.rsplit_once('.').unwrap();
        let (header, _) = signed.split_once('.').unwrap();

        let forged_payload = format!("{header}.{}.{signature}", b64url(br#"{"sub":"admin"}"#));
        assert_eq!(keys.verify::<serde_json::Value>(&forged_payload), Err(JwtError::BadSignature));

        let none_header = b64url(br#"{"alg":"none","typ":"at+jwt"}"#);
        let unsigned = format!("{none_header}.{}.", b64url(br#"{"sub":"admin"}"#));
        assert_eq!(keys.verify::<serde_json::Value>(&unsigned), Err(JwtError::UnexpectedHeader));

        assert_eq!(keys.verify::<serde_json::Value>("a.b"), Err(JwtError::Malformed));
    }

    #[tokio::test]
    async fn rotation_keeps_the_previous_key_for_one_generation() {
        let store = forge_store::testing::store().await;
        let secret = SecretKey::from_base64(&SecretKey::generate_base64()).unwrap();
        let keys = keys(&store, &secret).await;
        let old = keys.sign(&json!({ "n": 1 }));
        keys.rotate().await.unwrap();
        assert_eq!(keys.jwks()["keys"].as_array().unwrap().len(), 2);
        let _: serde_json::Value = keys.verify(&old).unwrap();
        keys.rotate().await.unwrap();
        assert_eq!(keys.verify::<serde_json::Value>(&old), Err(JwtError::UnknownKey));
    }

    #[tokio::test]
    async fn a_different_secret_key_cannot_load_the_keys() {
        let store = forge_store::testing::store().await;
        let secret = SecretKey::from_base64(&SecretKey::generate_base64()).unwrap();
        keys(&store, &secret).await;
        let other = SecretKey::from_base64(&SecretKey::generate_base64()).unwrap();
        assert!(matches!(
            Keys::load_or_create(store.pool().clone(), other).await,
            Err(KeyError::Undecryptable(_))
        ));
    }
}
