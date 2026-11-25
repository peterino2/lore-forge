# Storage

Status: design, nothing built. Last updated 2026-11-25.

## What lore-forge stores

lore-forge stores everything about people, permissions and collaboration. It stores **no
repository data**; that is entirely in `loreserver`.

## SQLite

The owner chose SQLite, matching piki.

- **One binary, one data directory.** Running an instance means one process and one directory
  to back up, alongside `loreserver`'s own storage.
- **Write-ahead logging** so readers do not block the single writer.
- **Numbered SQL migrations** applied at startup, as in piki.
- **No high availability.** One instance, one database file. This fits the assumed audience of
  a single self-hosted studio or community.

### The token exchange path must not write

Every active Lore client exchanges a token for each repository it uses about every five
minutes. With SQLite's single writer, that path is kept read-only: it resolves grants and
signs. Anything recorded about exchanges (last-used times, audit entries) is batched and
written periodically, not per request. See [token-issuer.md](token-issuer.md).

### Library

Not yet decided. `sqlx` (async, compile-time-checked queries, built-in migrations) is the
default candidate; `rusqlite` with a dedicated writer thread is the alternative.

## Data directory

| Item | Contents |
| --- | --- |
| Main database | All tables below |
| Render cache | Rendered and highlighted trees, files and diffs, keyed by content hash. Disposable; kept out of the main database so backups stay small |
| Generated `loreserver` config | The auth settings lore-forge produces for the Lore server |

## Secrets

One 32-byte key, supplied through the environment, encrypts:

- provider client secrets (GitHub, Discord, Google);
- lore-forge's private token signing keys.

The key is not stored in the data directory. As in piki, losing it means provider secrets must
be re-entered; here it also means new signing keys, which invalidates outstanding tokens and
requires `loreserver` to pick up the new keys.

Stored only as hashes, never recoverable: passwords, session tokens, refresh tokens, API
tokens, device codes, invite-flow state.

## Tables (phase 1 sketch)

Names are provisional.

### Accounts — following piki

| Table | Holds |
| --- | --- |
| `users` | Username, display name, password hash, instance role, disabled flag |
| `sessions` | Hashed token, user, method used, user agent, created, expires, revoked |
| `invite_keys`, `invite_key_uses` | Key, name, maximum uses, active flag; who used it |
| `oauth_provider_configs` | Provider, client ID, encrypted secret, enabled |
| `oauth_identities` | `(provider, subject id)` → user; unique per user and provider |
| `oauth_flows` | Hashed state, intent, PKCE verifier, nonce, expiry, used |
| `passkey_credentials`, `passkey_ceremonies` | Public keys; single-use ceremony state |
| `settings` | Instance settings: signup toggle, canonical URL, who may create organisations |

### Namespaces and access

| Table | Holds |
| --- | --- |
| `namespaces` | Name, kind (user or organisation). The single name table |
| `orgs`, `org_members` | Organisation details; member and organisation role |
| `teams`, `team_members` | Teams within an organisation |
| `repos` | Lore repository ID, namespace, name, base permission, per-branch landing settings |
| `grants` | Repository, subject (user, team or service account), preset, extra actions |

### Issuer

| Table | Holds |
| --- | --- |
| `signing_keys` | Key ID, algorithm, encrypted private key, public key, state |
| `device_codes` | Hashed device code, user code, client, status, expiry |
| `refresh_tokens` | Hashed token, user, created, last used, revoked. Shown in the session list |
| `service_accounts` | Non-human identities and their owner |
| `api_tokens` | Hashed token, owner, name, scopes, expiry, last used |

### Shared

| Table | Holds |
| --- | --- |
| `audit_log` | Who did what, when: sign-ins, grant changes, settings changes, landings |

### Later phases

Change requests, reviews, comments, activity events, webhooks and their deliveries, check
statuses. Full-text search can use SQLite's FTS5.

## Backups

- Back up the main database and the encryption key (stored separately).
- The render cache does not need backing up.
- Repository data is backed up through `loreserver`'s own storage.

## Open questions

- `sqlx` or `rusqlite`.
- How long to retain audit entries and activity events.
- Whether exchanged-token activity is audited at all.
