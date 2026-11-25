# Agent Notes

lore-forge is a Rust web server that sits beside Epic's [Lore](https://github.com/EpicGames/lore)
version control server. It provides accounts, sign-in through GitHub, Discord and Google, the
tokens Lore verifies, per-repository permissions, and a self-hosted forge UI on top.

**Status:** design only. No code has been written yet.

## Git commits

- **Do not add Claude or any other AI attribution to commits.** No `Co-Authored-By: Claude ...`
  trailer, no "Generated with Claude Code" line, no similar footer. This applies to commit
  messages and to pull request descriptions.
- Commit only when asked.

## Where things are

- [.ai/designs/](.ai/designs/) holds the design documents. Start with
  [architecture-overview.md](.ai/designs/architecture-overview.md), which links to the rest.

| Document | Covers |
| --- | --- |
| [architecture-overview.md](.ai/designs/architecture-overview.md) | The whole system, decisions made so far, build phases |
| [lore-integration.md](.ai/designs/lore-integration.md) | What Lore provides and requires, and how lore-forge connects to it |
| [accounts-and-sign-in.md](.ai/designs/accounts-and-sign-in.md) | Accounts, invites, provider linking, sessions |
| [token-issuer.md](.ai/designs/token-issuer.md) | The OIDC issuer: endpoints, grants, claims, keys |
| [namespaces-and-access.md](.ai/designs/namespaces-and-access.md) | User/org namespaces, teams, role presets, grants |
| [web-ui.md](.ai/designs/web-ui.md) | Server-rendered UI stack and its security constraints |
| [forge-features.md](.ai/designs/forge-features.md) | Repo browser, change requests, landing, activity |
| [storage.md](.ai/designs/storage.md) | SQLite, the data directory, tables |

## Working on the design

- Keep the design documents current. When a decision changes, edit the document that owns it
  and the decision table in the overview, rather than adding a new file that contradicts it.
- Each document separates what was **verified in Lore's source** from what is **assumed** or
  **open**. Keep that distinction when editing; do not promote an assumption to a fact without
  checking.
- Lore is pre-1.0 and changes quickly. Before relying on a Lore behaviour described here,
  re-check it against the Lore version in use. The documents record which commit they were
  checked against.
- Put open design decisions to the project owner as interactive questions with a recommended
  option, rather than listing them in prose and assuming an answer.

## References

- **Lore:** <https://github.com/EpicGames/lore>. Minimum version for this design is v0.14.0.
  The most relevant upstream files are listed in
  [lore-integration.md](.ai/designs/lore-integration.md).
- **piki:** the owner's Go project (a sibling checkout, `../piki`) is the reference for the
  account system. Its `agents/data-auth-services.md` maps the auth code.
