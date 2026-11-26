//! The device authorization grant (RFC 8628), which `lore auth login` uses.

use forge_store::sqlx;
use serde::Serialize;

use super::Issuer;
use super::OAuthError;
use super::paths;
use crate::crypto;
use crate::users;

/// Letters that cannot be mistaken for one another or spell much, per RFC 8628 section 6.1.
const USER_CODE_ALPHABET: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";

/// The device authorization response.
#[derive(Debug, Serialize)]
pub struct DeviceAuthorization {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub expires_in: i64,
    pub interval: i64,
}

#[derive(sqlx::FromRow)]
struct PollRow {
    id: String,
    status: String,
    user_id: Option<String>,
    scope: String,
    interval_secs: i64,
    expires_at: i64,
    last_polled_at: Option<i64>,
    requested_by: String,
}

/// A pending request, as the approval page shows it.
#[derive(Debug, Clone)]
pub struct DeviceRequest {
    pub user_code: String,
    pub requested_by: String,
    pub created_at: i64,
}

fn user_code() -> String {
    let mut code = String::with_capacity(9);
    while code.len() < 9 {
        for byte in crypto::random_bytes::<16>() {
            // Rejection sampling keeps the distribution uniform: 240 is a multiple of 20.
            if byte < 240 && code.len() < 9 {
                if code.len() == 4 {
                    code.push('-');
                }
                code.push(USER_CODE_ALPHABET[(byte % 20) as usize] as char);
            }
        }
    }
    code
}

/// Puts a code as a person typed it into canonical `XXXX-XXXX` form, or `None` if it cannot
/// be one.
pub fn normalize_user_code(input: &str) -> Option<String> {
    let letters: String = input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if letters.len() != 8 || !letters.bytes().all(|b| USER_CODE_ALPHABET.contains(&b)) {
        return None;
    }
    Some(format!("{}-{}", &letters[..4], &letters[4..]))
}

impl Issuer {
    /// Starts a CLI login. `requested_by` describes the device, for the approval page.
    pub async fn device_authorize(
        &self,
        client_id: Option<&str>,
        scope: Option<&str>,
        requested_by: &str,
    ) -> Result<DeviceAuthorization, OAuthError> {
        if client_id != Some(self.config.client_id.as_str()) {
            return Err(OAuthError { status: 401, ..OAuthError::new("invalid_client") });
        }
        let now = forge_store::now();
        let lifetimes = self.config.lifetimes;
        // Housekeeping: expired requests are no use to anyone.
        sqlx::query("DELETE FROM device_codes WHERE expires_at < ?")
            .bind(now - 3600)
            .execute(&self.pool)
            .await?;
        let device_code = crypto::random_token();
        let mut code = user_code();
        for attempt in 0.. {
            let inserted = sqlx::query(
                "INSERT INTO device_codes (id, device_code_hash, user_code, client_id, scope,
                     requested_by, status, interval_secs, created_at, expires_at)
                 VALUES (?, ?, ?, ?, ?, ?, 'pending', ?, ?, ?)",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(crypto::hash_token(&device_code))
            .bind(&code)
            .bind(&self.config.client_id)
            .bind(scope.unwrap_or(""))
            .bind(requested_by.chars().take(200).collect::<String>())
            .bind(lifetimes.device_interval_secs)
            .bind(now)
            .bind(now + lifetimes.device_code_secs)
            .execute(&self.pool)
            .await;
            match inserted {
                Ok(_) => break,
                Err(error) if forge_store::is_unique_violation(&error) && attempt < 5 => {
                    code = user_code();
                }
                Err(error) => return Err(error.into()),
            }
        }
        let verification_uri = self.config.url(paths::DEVICE_VERIFICATION);
        Ok(DeviceAuthorization {
            verification_uri_complete: format!("{verification_uri}?user_code={code}"),
            verification_uri,
            device_code,
            user_code: code,
            expires_in: lifetimes.device_code_secs,
            interval: lifetimes.device_interval_secs,
        })
    }

    /// The pending request with this user code, if it has not expired.
    pub async fn pending_device_request(
        &self,
        user_code: &str,
    ) -> Result<Option<DeviceRequest>, sqlx::Error> {
        let Some(code) = normalize_user_code(user_code) else {
            return Ok(None);
        };
        let row: Option<(String, String, i64)> = sqlx::query_as(
            "SELECT user_code, requested_by, created_at FROM device_codes
              WHERE user_code = ? AND status = 'pending' AND expires_at > ?",
        )
        .bind(code)
        .bind(forge_store::now())
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(user_code, requested_by, created_at)| DeviceRequest {
            user_code,
            requested_by,
            created_at,
        }))
    }

    /// Approves or denies a pending request on behalf of `user_id`. False if there was no
    /// such pending request.
    pub async fn decide_device_request(
        &self,
        user_code: &str,
        user_id: &str,
        approve: bool,
    ) -> Result<bool, sqlx::Error> {
        let Some(code) = normalize_user_code(user_code) else {
            return Ok(false);
        };
        let mut tx = self.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE device_codes SET status = ?, user_id = ?
              WHERE user_code = ? AND status = 'pending' AND expires_at > ?",
        )
        .bind(if approve { "approved" } else { "denied" })
        .bind(user_id)
        .bind(&code)
        .bind(forge_store::now())
        .execute(&mut *tx)
        .await?;
        let decided = updated.rows_affected() == 1;
        if decided {
            let action = if approve { "device.approve" } else { "device.deny" };
            forge_store::audit(&mut *tx, Some(user_id), action, &code, "").await?;
        }
        tx.commit().await?;
        Ok(decided)
    }

    /// The token request with `grant_type=urn:ietf:params:oauth:grant-type:device_code`.
    pub(super) async fn device_code_grant(
        &self,
        form: &super::Form,
    ) -> Result<serde_json::Value, OAuthError> {
        let device_code = form.require("device_code")?;
        if form.get("client_id")? != Some(self.config.client_id.as_str()) {
            return Err(OAuthError::new("invalid_client"));
        }
        let now = forge_store::now();
        let row: Option<PollRow> = sqlx::query_as(
            "SELECT id, status, user_id, scope, interval_secs, expires_at, last_polled_at,
                    requested_by
               FROM device_codes WHERE device_code_hash = ?",
        )
        .bind(crypto::hash_token(device_code))
        .fetch_optional(&self.pool)
        .await?;
        let Some(PollRow {
            id,
            status,
            user_id,
            scope,
            interval_secs: interval,
            expires_at,
            last_polled_at: last_polled,
            requested_by,
        }) = row
        else {
            return Err(OAuthError::new("invalid_grant"));
        };
        if expires_at <= now {
            return Err(OAuthError::new("expired_token"));
        }
        match status.as_str() {
            "pending" => {
                let too_fast = last_polled.is_some_and(|last| now - last < interval);
                // Each slow_down widens the interval by five seconds, per RFC 8628 3.5.
                let next_interval = if too_fast { interval + 5 } else { interval };
                sqlx::query("UPDATE device_codes SET last_polled_at = ?, interval_secs = ? WHERE id = ?")
                    .bind(now)
                    .bind(next_interval)
                    .bind(&id)
                    .execute(&self.pool)
                    .await?;
                Err(OAuthError::new(if too_fast { "slow_down" } else { "authorization_pending" }))
            }
            "denied" => Err(OAuthError::new("access_denied")),
            "consumed" => Err(OAuthError::new("invalid_grant")),
            "approved" => {
                // Consume first, so two polls racing cannot both get tokens.
                let consumed = sqlx::query(
                    "UPDATE device_codes SET status = 'consumed' WHERE id = ? AND status = 'approved'",
                )
                .bind(&id)
                .execute(&self.pool)
                .await?;
                if consumed.rows_affected() != 1 {
                    return Err(OAuthError::new("invalid_grant"));
                }
                let user = match user_id {
                    Some(user_id) => users::get(&self.pool, &user_id).await?,
                    None => None,
                };
                let Some(user) = user.filter(|user| !user.disabled) else {
                    return Err(OAuthError::new("access_denied"));
                };
                self.start_login(&user, &scope, &requested_by, None).await
            }
            _ => Err(OAuthError::server_error()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_codes_are_well_formed_and_normalize() {
        for _ in 0..100 {
            let code = user_code();
            assert_eq!(code.len(), 9);
            assert_eq!(normalize_user_code(&code).as_deref(), Some(code.as_str()));
        }
        assert_eq!(normalize_user_code("bcdf ghjk").as_deref(), Some("BCDF-GHJK"));
        assert_eq!(normalize_user_code("BCDF-GHJA"), None);
        assert_eq!(normalize_user_code("BCDF"), None);
    }
}
