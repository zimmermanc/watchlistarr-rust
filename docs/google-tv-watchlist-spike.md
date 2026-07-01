# Google TV / Google Search Watchlist Spike

Status: **INCONCLUSIVE** — no real Google shared Watchlist URL, Takeout archive, or Data Portability archive has been inspected yet.

## Current recommendation

For a 15-minute to hourly watchlist sync, prioritize a **non-authenticated shared Google Saved / Watchlist collection URL**. Google Data Portability is still useful for official schema verification, but it is archive-job based and not a good fit for frequent polling.

## Repo insertion point

This repo currently has a hard-wired Plex intake rather than a provider abstraction:

- `src/main.rs` starts the daemon sync loops and routes `models::Item` to Radarr/Sonarr.
- `src/plex/mod.rs` owns `PlexClient::get_watchlist() -> Vec<WatchlistItem>`.
- `src/models/mod.rs` contains the shared `Item`, `ItemType`, and `WatchlistItem` models.

The spike therefore adds local Google tools without changing the default daemon path:

```bash
watchlistarr --config config.yaml
```

still starts the existing Plex sync daemon. Google probing is under a subcommand.

## Implemented spike command

```bash
cargo run -- google-watchlist inspect-shared \
  "https://www.google.com/...shared collection url..." \
  --sentinel "A Unique Sentinel Movie Title"
```

Machine-readable output:

```bash
cargo run -- google-watchlist inspect-shared \
  "https://www.google.com/...shared collection url..." \
  --sentinel "A Unique Sentinel Movie Title" \
  --json
```

The command:

- fetches the URL with normal HTTP only;
- does **not** use browser automation, cookies, browser profiles, or Google login automation;
- rejects non-Google URLs except localhost for local tests;
- extracts candidate items from JSON-LD and JSON-ish embedded strings;
- searches for a sentinel title;
- redacts token-like query parameters and long URLs in output;
- reports `ETag` and `Last-Modified` if Google returns them, which may help a future polling implementation.

## Manual verification workflow

1. In Google TV or Google Search, add a very unique sentinel item to Watchlist.
2. Open Google Saved / Collections and share the Watchlist collection as a view-only link if Google allows it for the account/region.
3. Treat that link like a secret. Anyone with the view-only URL may be able to view the collection.
4. Run:

   ```bash
   cargo run -- google-watchlist inspect-shared \
     "SHARED_COLLECTION_URL" \
     --sentinel "YOUR UNIQUE SENTINEL TITLE"
   ```

5. Record the result below.

## Probe log

| Date (UTC) | Probe | Input | Result | Notes |
|---|---|---|---|---|
| 2026-05-28 | Repo inspection | local source | COMPLETE | No provider trait; safest spike path is subcommand + new module. |
| 2026-05-28 | Shared URL inspector implementation | fixture HTML tests | COMPLETE | Parser finds JSON-LD and JSON-ish sentinel fixtures. |
| TBD | Real shared collection URL | user-supplied view-only URL | PENDING | Needed to decide viability. |

## Conclusion states

Use one of these after real verification:

- **CONFIRMED_SHARED_URL**: shared Watchlist URL exposes titles/URLs reliably enough for polling.
- **CONFIRMED_EXPORT_ONLY**: official export contains Watchlist but shared URL is not viable.
- **NOT_FOUND**: tested shared/export paths do not contain the sentinel.
- **INCONCLUSIVE**: blocked by account region, sharing restrictions, OAuth verification, export issue, or missing real data.

Current conclusion: **INCONCLUSIVE**.

## Polling design notes if shared URL is confirmed

A future provider should:

- keep the shared URL in ignored local config or secret config;
- never print the full shared URL in logs;
- default to a conservative interval, e.g. 15–60 minutes;
- use exponential backoff on HTTP errors or parser failures;
- use `If-None-Match` / `If-Modified-Since` if Google returns usable `ETag` / `Last-Modified` headers;
- store last-seen item state under `.local/` or the repo's eventual cache location;
- diff against previous normalized items before sending anything to Radarr/Sonarr;
- fail closed if extraction confidence drops instead of deleting or flapping items.

## Official export/API notes

Google Data Portability remains useful for official verification, but not for 15-minute polling:

- `portabilityArchive:initiate` starts an archive job.
- `archiveJobs.getPortabilityArchiveState` polls job completion.
- Google documentation says archive completion can take minutes, hours, or days.
- For time-based access, repeated initiate calls within 24 hours can return `429 RESOURCE_EXHAUSTED`.
- Polling every 5–60 minutes is for job state, not fresh watchlist data.

Useful official docs:

- Data Portability methods: https://developers.google.com/data-portability/user-guide/methods
- Time-based access: https://developers.google.com/data-portability/user-guide/time-based
- Saved schema: https://developers.google.com/data-portability/schema-reference/save
- Search UGC media schema: https://developers.google.com/data-portability/schema-reference/search_ugc
- Google Search Saved/Collections help: https://support.google.com/websearch/answer/13128452

## Security / privacy rules

- Do not commit shared URLs, OAuth tokens, cookies, signed archive URLs, or downloaded personal exports.
- `.local/` is ignored for future cache/token/download state.
- Do not use Playwright, Puppeteer, Selenium, browser cookies, or browser-profile scraping.
- Do not automate Google login forms.
