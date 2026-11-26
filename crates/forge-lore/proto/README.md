# Vendored Lore protocol definitions

Copied unchanged from [Lore](https://github.com/EpicGames/lore) (MIT licence), `lore-proto/proto/`,
at commit `6b12f00` (2026-11-25, workspace version `0.14.1-nightly`).

| File | Used for |
| --- | --- |
| `lore/user/v1/user.proto` | `UserService` and `RepositoryRegistryService`, which lore-forge serves at `user_url` |
| `lore/model/v1/model.proto` | Shared messages |
| `lore/revision/v1/revision.proto` | `RevisionService`: branches and revision lists, for the browser |
| `lore/repository/v1/repository.proto` | `RepositoryService`: the default branch, for the browser |
| `lore/thin_client/v1/thin_client.proto`, `model.proto` | `ThinClientService`: revisions, trees, diffs, for the browser |

Lore is pre-1.0. When upgrading the Lore version lore-forge targets, re-copy these files from the
matching Lore commit, update the commit above, and re-run the end-to-end test.
