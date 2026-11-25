# Accounts and sign-in

Status: design, nothing built. Last updated 2026-11-25.

The account system follows **piki**, the owner's Go project (`../piki`). Piki's
`agents/data-auth-services.md` maps its auth code; the schema is in
`internal/db/migrations/` (`013_oauth.sql`, `016_google_sso_sessions.sql`). Where this document
says "as in piki", that is the behaviour to match.

## Principles

- **The lore-forge account is the identity.** GitHub, Discord and Google are ways to sign in
  to an existing account, not sources of identity.
- **No second factor is required.** The "2FA" in the original brief meant sign-in through
  those providers.
- **`loreserver` never sees credentials.** It trusts tokens that lore-forge signs.

## Getting an account

As in piki:

- **First run:** `/setup` creates the instance owner with a username and password. It is only
  available while no user exists.
- **Signup toggle:** the owner turns public signup on or off.
- **Invite keys:** the owner can require an invite key for signup. A key has a name, a maximum
  number of uses and an active flag, and records who used it. Signup with a key uses a path of
  the form `/signup/<key>`.

## Signing in

Three methods, all ending in the same kind of session:

1. **Username and password.**
2. **A linked provider:** GitHub, Discord or Google.
3. **A passkey** (optional, registered from the profile).

### Provider sign-in

As in piki:

- **Existing accounts only.** A provider can sign a person in only after they linked it from
  their profile while signed in.
- **Explicit linking, never by email.** A link is keyed by `(provider, subject id)`. Sign-ins
  are never matched to accounts by email address or username. This prevents takeover through a
  provider account that merely shares an email.
- **One link per provider per account.**
- **Provider tokens are not kept.** They are used once to read the identity, then revoked
  (GitHub, Discord) or discarded (Google).
- **Flows are single-use.** Each sign-in or link attempt is a row with a hashed state value, an
  intent (`signin` or `link`), a PKCE verifier, a nonce where the provider supports it, and an
  expiry.
- **Start is a CSRF-protected POST** from the login form, so the "stay signed in" choice
  travels with the flow.

Protocol notes:

- GitHub and Discord are plain OAuth 2.0 authorization-code flows followed by an identity
  request.
- Google is OpenID Connect with PKCE and a per-flow nonce; identity comes from the ID token.

### Provider configuration

As in piki:

- The owner enters each provider's client ID and secret in the settings UI and enables it.
- The settings page shows the exact callback URL to register with the provider.
- Secrets are stored encrypted (AES-GCM) with a 32-byte key supplied through the environment.
  The same key protects lore-forge's token signing keys (see [token-issuer.md](token-issuer.md)).
- The owner sets the instance's canonical public URL. Callback URLs, passkey configuration and
  the issuer URL derive from it, never from request headers.

### Passkeys

As in piki: optional, registered from the profile while signed in, usernameless sign-in with
user verification, only the public key stored. They are an additional sign-in method, not a
required second step.

## Sessions

As in piki:

- A session token is random; only its hash is stored.
- Cookies are `HttpOnly`, `Secure` in production and `SameSite=Lax`. Unsafe methods require a
  CSRF token.
- "Stay signed in" keeps a session for 30 days after last use, up to 90 days in total.
- Each session records how it was created (password, provider, passkey) and its user agent.
- Users see their active sessions in their profile and can revoke one or all others.

### What lore-forge adds

Lore CLI logins appear in the same list. Each `lore auth login` produces a refresh token; it
is listed beside browser sessions with its creation time and last use, and revoking it ends
that CLI login. See [token-issuer.md](token-issuer.md).

## Device approval

`lore auth login` opens the browser on a lore-forge page carrying a short code.

- If the person is not signed in, they sign in by any method above.
- They then see which device is asking and approve or deny.
- If already signed in, approval is one click.

This page is part of the web UI and uses the ordinary browser session.

## Instance roles

Separate from repository permissions:

| Role | Can |
| --- | --- |
| Owner | Everything, including provider configuration and instance settings |
| Admin | Manage users, invites and organisations |
| Member | Use the instance according to their grants |

Repository and organisation permissions are in
[namespaces-and-access.md](namespaces-and-access.md).

## API tokens

As in piki, a user can create named API tokens, stored hashed, with scopes and optional
expiry. In lore-forge they serve two purposes:

- authenticating to lore-forge's JSON API;
- logging the Lore CLI in without a browser, for CI. Lore defines API-key login as a token
  exchange with the subject token type `urn:lore:params:oauth:token-type:api-key`.

## Identity recorded by Lore

Lore writes the caller's identity into revision history permanently.

**Recommended, not yet confirmed:** put a stable internal user ID in the token, not the
username, and have lore-forge answer Lore's name lookup service. Usernames can then change
without rewriting history, and the CLI still shows names. The alternative is to use the
username directly, which is simpler but makes usernames effectively permanent.

## Open questions

- Whether an invite may be redeemed directly with a provider, creating an account that never
  has a password. Piki does not allow this; the design currently matches piki.
- Whether usernames can be changed, which depends on the identity decision above and on
  namespace renames (see [namespaces-and-access.md](namespaces-and-access.md)).
