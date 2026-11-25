# Token issuer

Status: design, nothing built. Last updated 2026-11-25.

lore-forge is the OpenID Connect issuer that `loreserver` trusts. This document covers what it
must serve. The requirements come from Lore; see [lore-integration.md](lore-integration.md).

## Role

- Lore clients log in at lore-forge and receive tokens.
- `loreserver` verifies those tokens locally with lore-forge's public keys.
- lore-forge is both the login issuer and the token-exchange issuer, under one issuer URL.

lore-forge is an issuer for Lore clients. It is not a general-purpose identity provider for
other applications.

## Endpoints

| Endpoint | Purpose |
| --- | --- |
| `/.well-known/openid-configuration` | Discovery document |
| JWKS endpoint | Public signing keys, each with `alg` declared |
| Device authorization endpoint | Starts a CLI login |
| Token endpoint | All grants below |
| Revocation endpoint | `lore auth logout` |
| Device verification page | Browser page where the person approves a CLI login (part of the web UI) |

## Grants on the token endpoint

| Grant | Used by | Result |
| --- | --- | --- |
| Device code (RFC 8628) | `lore auth login` | Login token and refresh token |
| Refresh token | Lore client, automatically | New login token; refresh token rotated |
| Client credentials | CI, `lore auth login --client-id` | Login token for a service account |
| Token exchange (RFC 8693), login token in | Lore client, per repository | Repository-scoped token |
| Token exchange (RFC 8693), API token in | CI without a browser | Login token for the token's user |

The device grant must honour the polling rules Lore's client expects: `interval`,
`slow_down`, `expired_token` and `access_denied`.

## Tokens

### Login token

A JWT access token (`typ: at+jwt`) identifying the user.

| Claim | Value |
| --- | --- |
| `iss` | lore-forge's issuer URL |
| `sub` | Stable internal user ID |
| `aud` | The `loreserver` deployment URL |
| `identity` | The identity Lore records in history (see below) |
| `root_domains` | Hosts the token may be sent to, if `aud` alone does not cover them |
| `name`, `preferred_username` | For display |
| `exp`, `iat` | Short lifetime; renewed by refresh |

It carries no repository permissions. `loreserver` accepts it for calls that do not name one
repository, such as creating a repository, and forwards it to lore-forge's registry.

### Repository-scoped token

Issued by token exchange for exactly one repository.

- Same `iss`, `sub`, `aud` and `identity` as the login token, so the caller is the same user to
  `loreserver` in both.
- Adds `resources: [{"resource_id": "urc-<repository id>", "permission": [...]}]` with the
  actions the user holds on that repository.
- Lifetime of at most five minutes, and never past the login token's expiry.

### Exchange behaviour

1. The client sends its login token as `subject_token` and names the repository as
   `resource=<resource_template with the repository id>`.
2. lore-forge verifies the login token, resolves the user's actions on that repository from
   its grants, and signs the scoped token.
3. Errors follow the sample service Lore ships: `invalid_grant` for a login token that does
   not verify (the client reports "not authenticated"), `invalid_target` for a repository the
   user has no grant on (the client reports "not authorized").

### Performance constraint

Every active Lore client repeats the exchange for each repository it uses about every five
minutes. This path must be cheap: it reads grants and signs, and performs no database write.
Audit records for exchanges are batched or sampled. See [storage.md](storage.md).

### Refresh tokens

- Opaque, stored hashed, rotated on use.
- One per CLI login. Shown in the user's session list and revocable there.
- Lore's client requests `offline_access` on every login; lore-forge issues a refresh token
  for it.
- Revocation through the revocation endpoint ends the login.

## Signing keys

- **Algorithm:** ES256, with `alg` always declared in the JWKS. `loreserver` takes the
  algorithm from the declared value.
- **Storage:** private keys are stored encrypted with the same environment-supplied key that
  protects provider secrets.
- **Rotation:** the JWKS publishes the current key and the previous one. `loreserver` re-fetches
  keys when it sees an unknown key ID, so rotation needs no server restart.
- **Stability:** keys persist across restarts. Lore's sample service regenerates its key on
  every start, which invalidates all outstanding tokens; lore-forge must not.

## Identity claim

Lore records `identity` (or `sub` when absent) as the creator and committer of revisions.

**Recommended, not yet confirmed:** set it to the stable internal user ID and serve names
through Lore's `UserService`. See [accounts-and-sign-in.md](accounts-and-sign-in.md).

## Service accounts and CI

- A service account is a non-human identity owned by a user or organisation.
- It logs in with client credentials, or with an API token through token exchange.
- It receives grants like any user. The `push-protected` action is how a CI account is allowed
  to push to a protected branch.

## Revocation and how fast changes apply

| Change | Takes effect |
| --- | --- |
| Grant added or removed | Within five minutes, when the client's scoped token expires |
| CLI login revoked | When the current login token expires; no new tokens after that |
| User disabled | Same as a revoked login, for all of that user's logins |
| Signing key rotated out | When removed from the JWKS |

Lifetimes for the login token and refresh token are not yet decided.

## Security notes

- The private signing keys grant access to every repository. They are the most sensitive data
  lore-forge holds.
- The token endpoint and the cookie-authenticated web UI share a process. Constraints that
  keep untrusted repository content away from them are in [web-ui.md](web-ui.md).
- The audience is fixed to the deployment, so tokens cannot be replayed against another
  service, and Lore's client will not send them to a host the token does not name.

## Open questions

- Login token and refresh token lifetimes.
- Whether the audience alone covers every host a token must reach, or a `root_domains` claim
  is needed (relevant if `loreserver` and lore-forge are on unrelated domains).
- Whether to keep an audit trail of token exchanges, and at what granularity.
