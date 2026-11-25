# Web UI

Status: design, nothing built. Last updated 2026-11-25.

## Approach

The UI is rendered on the server by the same Rust binary that serves everything else. There is
no separate frontend application and no Node build step.

| Concern | Choice | Notes |
| --- | --- | --- |
| HTTP framework | axum | Lore's server uses it too |
| Templates | maud | Components are plain Rust functions, so a handler can return a whole page or one fragment. Askama is the alternative if HTML should live in template files |
| Interactivity | htmx | Vendored, not fetched from a CDN |
| Scripts | A few small hand-written ones | Only where HTML is not enough: diff viewer, image comparison, later 3D previews |
| Styles | Plain CSS with custom properties | |
| Assets | Embedded in the binary | One file to deploy |
| Live updates | Server-sent events | Fed by Lore's notification stream: activity, lock state, CI status |
| API | JSON under `/api/v1` | Calls the same core services as the pages; authenticated by API tokens |

The template and interactivity choices are recommendations that have not been explicitly
confirmed; "server-rendered" has.

## Why server rendering suits Lore

Lore is content-addressed. A tree, a file and a diff between two revisions are each fixed by
their hashes and never change.

- Rendered and syntax-highlighted output can be cached indefinitely, keyed by hash.
- The hash is a natural `ETag`, so browsers and proxies cache correctly without extra logic.
- Only branch tips, locks and activity are mutable; those are the parts driven by live updates.

## Large files

Game repositories hold very large binary files. lore-forge does not relay them.

- Downloads redirect to presigned URLs served by `loreserver`.
- The browser fetches large assets directly from `loreserver`.
- Listings and diffs are streamed from Lore's gRPC streams into the response rather than
  buffered.

## Security

The web UI shares a process with the token issuer, which holds the keys to every repository.
Repository content is untrusted: Markdown, SVG and HTML files can carry script.

- **Raw content on a separate origin.** Raw files and previews are served from a different
  hostname than the UI and issuer, so a malicious file cannot read session cookies or call the
  UI as the user.
- **Strict content security policy** on the main origin, with no inline script. Server
  rendering makes this straightforward; htmx is configured to work without inline handlers.
- **Rendered Markdown is sanitised** before it is placed in a page on the main origin.
- **Server-side sessions** with CSRF tokens on unsafe methods; see
  [accounts-and-sign-in.md](accounts-and-sign-in.md).
- **The canonical public URL is configured, not inferred** from request headers. Behind a
  reverse proxy, forwarded headers are trusted only when explicitly enabled.

## Acting as the user

When a page needs data from `loreserver`, lore-forge mints a short-lived repository-scoped
token carrying the browsing user's identity and their actual grants, and calls `loreserver`
with it.

- The web UI and the CLI are authorised by the same rule, enforced in the same place.
- lore-forge holds no standing super-user credential for reading repositories.
- The one exception is landing a change on a review-gated branch, where lore-forge uses its own
  landing identity; see [forge-features.md](forge-features.md).

## Routes (sketch)

| Path | Page |
| --- | --- |
| `/` | Dashboard: your repositories and recent activity |
| `/setup`, `/login`, `/signup/<key>` | Account entry points |
| `/device` | Approve a CLI login |
| `/settings/...` | Profile, linked providers, sessions, API tokens; instance settings for the owner |
| `/<owner>` | A user's or organisation's repositories |
| `/<owner>/<repo>` | Repository home |
| `/<owner>/<repo>/tree/<ref>/<path>` | File browser |
| `/<owner>/<repo>/history/<ref>` | Revision history |
| `/<owner>/<repo>/revision/<id>` | One revision and its diff |
| `/<owner>/<repo>/changes`, `/changes/<n>` | Change requests |
| `/<owner>/<repo>/locks` | Lock dashboard |
| `/<owner>/<repo>/settings` | Access, branch rules |
| `/.well-known/openid-configuration`, token and device endpoints | The issuer |
| `/api/v1/...` | JSON API |

Because owners occupy the top level of the path, reserved words such as `login`, `settings`
and `api` cannot be used as usernames or organisation names.

## Open questions

- Confirm maud and htmx.
- Hostname scheme for the raw-content origin, and how it is configured for small self-hosted
  installs that have only one hostname.
- Whether anonymous visitors can see anything.
