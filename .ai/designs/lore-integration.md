# Lore integration

Status: design, nothing built. Last updated 2026-11-25.

Facts here were checked against Lore's `main` at commit `6b12f00` (2026-11-25), workspace
version `0.14.1-nightly`. Lore is pre-1.0, so re-check before relying on them.

## Minimum Lore version

**v0.14.0** (12 November 2026).

- v0.11.0 added OIDC login through the device grant and the per-repository token exchange.
- v0.12.0 added token refresh and logout revocation.
- v0.14.0 fixed verification of tokens from a token-exchange issuer.

## How Lore handles authentication

Verified in `docs/reference/lore-server-config.md` and
`docs/proposals/2026-08-20-oidc-oauth2-authentication.md`.

- `loreserver` has no user database. With `[server.auth]` configured it verifies a bearer JWT
  on every request, locally, against keys it fetched from the issuer. It makes no call to the
  issuer per request.
- It advertises the issuer to clients, which then log in at the issuer directly.
- Lore defines two modes:
  - **Tier 1:** actions are read from a role claim in the login token and apply to every
    repository on the server.
  - **Tier 2:** the client exchanges its login token for a short-lived token scoped to one
    repository, and the server reads permissions from that token's `resources` claim.
- lore-forge uses Tier 2.

## What the issuer must provide

Lore calls this the capability profile. lore-forge implements all of it; details are in
[token-issuer.md](token-issuer.md).

| Requirement | Standard | Used for |
| --- | --- | --- |
| Discovery document and JWKS | OIDC Discovery | Server and client find endpoints and keys |
| JWT access tokens with a stable `sub` | RFC 9068 (`at+jwt`) | Local verification |
| Device authorization grant | RFC 8628 | `lore auth login` |
| Refresh token grant | RFC 6749 | Keeping CLI logins alive |
| Client credentials grant | RFC 6749 | CI logins |
| Fixed audience | | Server rejects tokens minted for other services |
| Token exchange with a resource indicator | RFC 8693, RFC 8707 | Per-repository tokens |
| Revocation | RFC 7009 | `lore auth logout` |

## Server configuration lore-forge will generate

A sketch of the `loreserver` settings for this design. Field names are from the config
reference; the values are examples.

```toml
[server.auth]
jwt_issuer = "https://forge.example.com"
jwt_audience = ["https://lore.example.com"]
jwt_typ = "at+jwt"
resource_claim = "resources"          # enables per-repository authorization

[server.auth.oidc]
client_id = "lore-cli"
scopes = ["openid", "offline_access"]
resource_template = "https://lore.example.com/partitions/{id}"
# token_exchange_issuer defaults to jwt_issuer, which is what we want:
# lore-forge is both the login issuer and the exchange issuer.

[environment.endpoint]
user_url = "https://forge.example.com"   # registry and name lookup
```

Defaults worth knowing: `resource_id_template` is `urc-{id}` and `resource_wildcard` is
`urc-*`, so a resource entry for a repository is named `urc-<repository id>`.

**Start order:** `loreserver` fetches the issuer's keys at startup and refuses to start if it
cannot. lore-forge must be up first.

## Surfaces lore-forge uses

| Need | Lore surface | Verified |
| --- | --- | --- |
| Browse trees, history, diffs | `lore.thin_client.v1.ThinClientService`: `RevisionTree`, `RevisionInfo`, `RevisionDiff`, `ContentDiff` | Proto read |
| Download file content | HTTP `/v1/repository/{id}/content/{address}`, plus presigned URLs | Routes read |
| Activity, webhooks, CI triggers | `NotificationService.Subscribe`. Events: branch created, pushed, deleted; resource locked, unlocked; obliterate | Proto read; `[notification] mode = "local"` is the default |
| Locks | `LockService`: `Lock`, `Query`, `Status`, `Unlock`, `AdminLock` | Proto read |
| Repository and branch admin | `lore.repository.v1.RepositoryService`, `lore.revision.v1.RevisionService` | Proto read |
| Landing a change | `RevisionService.BranchPush` with `fast_forward_merge` | Proto read |

### Landing

`BranchPushRequest` takes the signature of a revision that is already on the server, and a
`fast_forward_merge` flag: when the new tip does not descend from the current one, the server
attempts the merge itself. So lore-forge can land a reviewed branch with one call and needs no
working copy or Lore library.

### Hooks are not used

Lore's server hooks (`lore-server/src/hooks/`) are Rust traits compiled into the server. There
are no out-of-process hooks. lore-forge does not rely on them; review gating is done through
token permissions instead (see [forge-features.md](forge-features.md)).

## Services lore-forge provides to Lore

Both are defined in `lore-proto/proto/lore/user/v1/user.proto` and reached through `user_url`.

### RepositoryRegistryService

- **`RepositoryRegister(id, name)`** — `loreserver` calls this before storing a new repository,
  forwarding the caller's login token, and refuses the create if the registry refuses. The
  registry may reject the name, deny permission, or report a missing prerequisite. This is how
  lore-forge enforces namespaces; see [namespaces-and-access.md](namespaces-and-access.md).
- **`RepositoryUnregister(id)`** — called before a delete, which is refused if the registry
  refuses. The forwarded token may be repository-scoped or the login token.
- **`RepositoryList`** — streams the repositories the caller has permissions on, with those
  permissions. Backs `lore repository list`.

### UserService

- **`UserGet`**, **`UserFind`** — resolve user IDs to display names and back. Lore records only
  an identifier in revision history, so this is how the CLI shows names for revision authors
  and lock holders.

## Repositories on one server

- One `loreserver` hosts many repositories. Each has an ID, a name, branches and metadata. Lore
  also calls a repository a "partition".
- Names are `/`-separated segments of ASCII alphanumerics, `-`, `_` and `.`; no segment is
  empty or starts with `.`. So `studio/game` is a valid name.
- Repositories are addressed as `lore://host:port/<name>`.
- Listing fails past 100,000 repositories, which indicates the intended scale.

## Token details that affect lore-forge

- **Signing algorithm:** the server takes the algorithm from each key's declared `alg` in the
  JWKS and verifies with the `jsonwebtoken` crate; RS256 is assumed only when `alg` is absent.
  lore-forge will use ES256 and always declare `alg`.
- **Identity:** the server reads the caller's identity from the `identity` claim, or the alias
  `https://lore.org/claims/identity`, falling back to `sub`. That value is recorded as the
  creator and committer of revisions.
- **Where a token may be sent:** the client refuses to send a token to a host the token does
  not name. It reads allowed hosts from a `root_domains` claim (or its namespaced alias), and
  otherwise from `aud` entries that are `https` URLs or domains. The audience must therefore
  cover the `loreserver` host.
- **Actions:** `read`, `write`, `owner`, `admin`, `migrate`, `push-protected`, `set-protected`,
  `obliterate`, `presign`. Any grant on a repository implies `read`.
- **Exchanged token lifetime:** at most five minutes in Lore's sample service. The client keeps
  an exchanged token until it expires, so a permission change takes effect within that window.

## Not relied upon

- **Lore's Rust crates.** They are unpublished (`publish = false`) and pre-1.0. lore-forge
  talks to Lore over its network protocols. Only `forge-lore` uses Lore's protocol
  definitions, pinned to a git revision.
- **Forks.** Lore's roadmap lists forks as "later, exploring", so change requests are
  branch-based.

## Unverified

- How `BranchPush` with `fast_forward_merge` reports a conflict.
- Whether a repository can be renamed, which decides whether namespaces can be renamed.
- Whether identical content is deduplicated across repositories or only within one.
- The exact form of `user_url` and whether both services must share one endpoint.
- Whether `NotificationService.Subscribe` is reachable by an external subscriber in the default
  `local` mode, and what permission it needs.
- What `loreserver` itself checks on repository create beyond asking the registry.
- How stable `ThinClientService` is between releases.

## Upstream files worth reading

- `docs/proposals/2026-08-20-oidc-oauth2-authentication.md` — the authentication design.
- `docs/reference/lore-server-config.md`, section "Authentication" — every setting.
- `contrib/oidc/README.md` and `contrib/oidc/exchange/` — runnable demos and the sample
  token exchange service, which is the contract lore-forge's issuer follows.
- `lore-proto/proto/` — all gRPC definitions.
- `docs/roadmap.md` — what Epic plans, including its own web client.
