# Architecture overview

Status: design, nothing built. Last updated 2026-11-25.

## What lore-forge is

A single Rust binary that runs beside an unmodified Lore server (`loreserver`) and provides
what Lore deliberately leaves out:

- accounts and sign-in, including GitHub, Discord and Google;
- the tokens `loreserver` verifies, scoped per repository;
- user and organisation namespaces, teams and permissions;
- a web forge: repository browsing, change requests, review-gated landing, activity.

lore-forge is **not** a proxy. Repository data flows directly between Lore clients and
`loreserver`. lore-forge handles login, tokens, permissions and the web UI.

## Why this shape

Lore's server has no user database and no login. It verifies JWTs issued by an external OIDC
issuer and reads permissions from token claims. Any off-the-shelf provider can supply global
roles, but Lore's own survey found no open-source provider able to issue the per-repository
tokens its finer-grained mode needs, and the sample service Lore ships for that is marked as
not for production. lore-forge fills that gap by being the issuer. See
[lore-integration.md](lore-integration.md).

## Block diagram

```
┌──────────┐  ┌──────────┐  ┌──────────┐  ┌──────────────────────────┐
│ Lore CLI │  │ Browser  │  │ CI jobs  │  │ Sign-in providers        │
│          │  │          │  │          │  │ GitHub, Discord, Google  │
└─┬──────┬─┘  └────┬─────┘  └────┬─────┘  └────────────┬─────────────┘
  │      │ login,  │ web UI      │ API tokens          │ OAuth redirects
  │      │ tokens  │             │                     │
  │   ┌──▼─────────▼─────────────▼─────────────────────▼─────────────┐
  │   │ lore-forge  (one Rust binary, one data directory)            │
  │   │ ┌──────────────────────────────────────────────────────────┐ │
  │   │ │ Web layer: server-rendered UI, JSON API                  │ │
  │   │ └──────────────────────────────────────────────────────────┘ │
  │   │ ┌────────────────┐ ┌────────────────┐ ┌────────────────────┐ │
  │   │ │ Accounts       │ │ Token issuer   │ │ Access             │ │
  │   │ │ sign-in,       │ │ signs Lore     │ │ orgs, teams,       │ │
  │   │ │ invites        │ │ tokens         │ │ role presets       │ │
  │   │ └────────────────┘ └────────────────┘ └────────────────────┘ │
  │   │ ┌────────────────┐ ┌────────────────┐ ┌────────────────────┐ │
  │   │ │ Repo browser   │ │ Change         │ │ Activity           │ │
  │   │ │ trees, diffs,  │ │ requests,      │ │ events, webhooks   │ │
  │   │ │ locks          │ │ landing        │ │                    │ │
  │   │ └────────────────┘ └────────────────┘ └────────────────────┘ │
  │   │ ┌───────────────────────────┐ ┌────────────────────────────┐ │
  │   │ │ Lore client               │ │ SQLite                     │ │
  │   │ │ gRPC as the signed-in user│ │ data, signing keys, cache  │ │
  │   │ └─────────────┬─────────────┘ └────────────────────────────┘ │
  │   └───────────────┼──────────────────────────────────────────────┘
  │ repository data   │ browse, land, subscribe      ▲ keys, registry,
  │ (QUIC / gRPC)     │                              │ name lookup
┌─▼───────────────────▼──────────────────────────────┴───────────────┐
│ loreserver: unmodified Lore server. Verifies tokens locally and    │
│ stores all repository data. Hosts every namespace's repositories.  │
└────────────────────────────────────────────────────────────────────┘
```

`loreserver` calls back into lore-forge for three things: signing keys at startup, approval of
repository creates and deletes, and user name lookups.

## Modules

One cargo workspace, built as a modular monolith. Crate names are provisional.

| Crate | Responsibility | Design document |
| --- | --- | --- |
| `forge-id` | Accounts, sessions, provider linking, the token issuer | [accounts-and-sign-in.md](accounts-and-sign-in.md), [token-issuer.md](token-issuer.md) |
| `forge-access` | Namespaces, orgs, teams, grants, role presets, the Lore registry service | [namespaces-and-access.md](namespaces-and-access.md) |
| `forge-lore` | Typed client for `loreserver` (gRPC and HTTP), minting on-behalf tokens. The only crate that depends on Lore's protocol definitions | [lore-integration.md](lore-integration.md) |
| `forge-core` | Change requests, reviews, comments, landing | [forge-features.md](forge-features.md) |
| `forge-events` | Lore notification subscriber: activity feed, webhooks | [forge-features.md](forge-features.md) |
| `forge-web` | HTTP server, templates, JSON API | [web-ui.md](web-ui.md) |
| `forge-store` | SQLite access and migrations | [storage.md](storage.md) |

There is no separate worker process. Landing a change is a single call to `loreserver`, so
background work runs as tasks inside the one binary.

## Decisions

| Topic | Decision | Source |
| --- | --- | --- |
| Relationship to Lore | Issuer and forge beside `loreserver`, not a proxy in front of it | Follows from Lore's design |
| Scope | Full forge, built in phases with identity first | Owner |
| UI | Server-rendered from the Rust binary | Owner |
| Second factor | None required. "2FA" in the original brief meant sign-in through GitHub, Discord or Google | Owner |
| Account model | Follow piki: local accounts, signup toggle, invite keys, explicit provider linking | Owner |
| Database | SQLite | Owner |
| Repository layout | GitHub-style user and organisation namespaces | Owner |
| Permission UI | Role presets, with an advanced per-action view | Owner |
| Landing | Per-branch choice between review-gated and direct push | Owner |
| Permission source | Grants managed in lore-forge, optional mapping from GitHub teams and Discord roles later | Recommended; owner had no preference |
| Deployment | `loreserver` as a separate process; lore-forge generates its auth config | Recommended; owner had no preference |
| Audience | A self-hosted instance for one studio or community | Assumed; owner had no preference |
| Per-repo tokens | Use Lore's per-repository token mode from the start | Recommended, not explicitly confirmed |
| Identity in Lore history | A stable internal user ID, with names resolved through lore-forge | Recommended, not explicitly confirmed |
| Who may create orgs | An owner setting, defaulting to instance admins only | Defaulted, not confirmed |

## Phases

1. **Identity.** `lore auth login` works end to end: accounts, provider sign-in, the issuer,
   namespaces, grants, per-repository tokens. Everything else depends on this.
2. **Read-only forge.** Repository list, file browser, history, diffs, locks, activity feed.
3. **Collaboration.** Branch-based change requests, reviews, comments, gated landing.
4. **Integrations.** Webhooks, Discord notifications, CI status checks, API tokens for CI.
5. **Game-development specifics.** Asset previews (textures, `.uasset` thumbnails), lock
   management.

## Things to keep in mind

- **Epic plans its own web client.** Lore's roadmap lists an open-source web client with code
  review tools as committed for 2027. lore-forge overlaps with it. The parts Epic is least
  likely to cover are the identity layer, GitHub and Discord integration, and single-binary
  self-hosting.
- **Lore is pre-1.0.** Its APIs and protocols can change between releases. All contact with
  Lore is confined to one crate for that reason.
- **The issuer is the most sensitive component.** Whoever holds its signing keys can mint
  access to every repository. See the security section of [web-ui.md](web-ui.md).
