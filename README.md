# Wiki module

The Wiki module owns Wiki page metadata and content, page access rules, search/title lookup, tags, and revision-related workflows. Rust handlers and persistence are under `src/`, schema changes under `migrations/`, and browser assets under `www/`.

## Integration and access control

`module_definition_with_files_provider()` registers Wiki around the same `FilesProvider` instance used by the Files module. Wiki therefore requires Files to be linked into the site binary and enabled at runtime. Wiki retains page-level authorization; access to an image is checked against the ACL of a page that references it, rather than relying on browser-side ACL state alone.

The module registers separate open, authenticated, read, edit, and setup routes with their corresponding policies. Its menu and browser-page routes are in `keel.mod.yaml`; backend routes are registered in `src/api.rs` and its submodules. This is a separate Cargo package with local path dependencies on `../../core` and `../../mods/files`.

## Legacy migration

The legacy Wiki importer preserves revisions linked directly from a page. It ignores revision-to-revision links only when both endpoints are `wiki` + `revision` entities with exactly one matching page-parent relation for the same Wiki page ID. Other incoming or outgoing relation shapes remain validation errors. For Wiki pages and revisions, an outgoing `job` edge is ignored only when its target is tagged `backupjob`, and an inbound `log` edge only when its source is tagged `backupjob`. Outgoing `log` edges from Wiki pages/revisions are ignored regardless of target; all other endpoint or relation shapes remain validation errors. For a revision also tagged `passec-entry`, the Wiki projection ignores the PassSec `content` and `timestamp` properties, its `passec-bucket --entry--> revision` link, and inbound `log` links only from `backupjob` or `passec-entry` sources; PassSec validates its own projection independently. The owner-approved `text` property is ignored on Wiki revisions; `timestamp` is ignored on Wiki pages and on revisions when the same revision also contains `text`. All other unknown properties, tags, and relation shapes remain errors. The legacy runtime does not expose revision children in revision responses and removes them when storing a revision; regression tests cover this narrow omission and reject revision links from non-revision sources. On Wiki pages and revisions, the `legacy` source marker and exact empty user-tag marker `user-` are ignored and counted as migration metadata, not imported as user-facing tags. A missing `body` property maps to an empty string, and a missing `title` property maps to the source entity's `id`; present non-string body/title values remain validation errors. Legacy `Page.toObj()` derives a display-normalized title for missing titles, but the owner-directed migration stores the raw ID in Keel's title field. A Wiki page with no owner relation is assigned target user `admin`; a valid single owner is preserved and multiple/invalid page owners remain errors. The target `admin` account must already exist, and linked Wiki image Files records inherit the resulting page owner. A revision with no owner relation uses its single valid author as owner; a revision with neither relation, or with invalid/multiple explicit owners or authors, remains an error. A missing page or revision author relation defaults to its resolved owner (for pages, including `admin` when owner is absent); present invalid or multiple author relations remain errors. Legacy `Page.toObj()` serializes missing authors as `null`, while Keel exposes the resolved owner in the author field for this migration. Other non-user tags remain validation errors.

The Wiki setup importer ignores and counts the legacy `enablePublicPages` property on global `wikisetup` and per-user `mywikisetup` records, plus `access` only on per-user `mywikisetup` records. Both setup models return `{}` and do not read these settings in their response path. Other properties on either setup shape remain validation errors. Setup diagnostics include the source storage ID without exposing property values.

Wiki user tags accept lowercase ASCII letters/numbers, Danish `å`, `æ`, and `ø`, plus the existing hyphen and underscore separators. Inputs are lowercased and normalized to NFC, so uppercase Danish forms and decomposed `a` + ring normalize consistently; other non-ASCII letters and punctuation remain invalid. Legacy tag extraction applies the same rule and stores canonical tags. Files has no ASCII-only tag validator: its API/storage preserve user tag text, so no Files change was needed.

## Configuration variables

Wiki has no module-specific resource-budget environment variable yet. The planned shared upload controls are `KEEL_UPLOAD_MAX_IN_FLIGHT=16`, `KEEL_UPLOAD_IDLE_TIMEOUT_SECS=30`, and `KEEL_UPLOAD_MAX_DURATION_SECS=1800` (30 minutes), with shared HTTP defaults `KEEL_HTTP_MAX_IN_FLIGHT=256` and `KEEL_HTTP_REQUEST_TIMEOUT_SECS=30`. They are documentation-only and are not currently enforced. Keep the existing 10 MiB Wiki image-upload limit; the shared buffered-body cap must not accidentally reduce it. See the co-located Keel checkout's `docs/RESOURCE-BUDGETS.md` for all defaults and scope rules.

## Development and tests

Run from this package directory:

```sh
cargo fmt -- --check
cargo test --offline --locked
cargo clippy --offline --locked --all-targets -- -D warnings
```

Browser UI/API compatibility tests are being restored with roadmap step 39; the removed Node tests covered only the discarded replacement UI helpers. PostgreSQL-backed legacy import tests are ignored by default. They require a disposable database and the configured `TEST_DATABASE_URL`; legacy-source rehearsals may also require the documented `KEEL_TEST_ENTITY_STORAGE_*` inputs. Keep production records and credentials out of fixtures and logs.
