# HentaiPaw Downloader

Windows desktop downloader for `hentaipaw.com` **Articles** — Rust + Tauri v2,
with a React/TypeScript/Tailwind UI. One `/articles/{id}` URL becomes one
**Download Job**, which resolves its **Article** metadata and **Slide Sequence**
and saves every **Slide** byte-for-byte into a folder. The **Download Job**
list, user Settings and **Completed History** persist in SQLite under the data
root across restarts.

Domain terms are defined in [`GLOSSARY.md`](GLOSSARY.md); transport governance is
in [`docs/adr/0002-evidence-gated-site-transport.md`](docs/adr/0002-evidence-gated-site-transport.md).

## Layout

| Path | Contents |
|---|---|
| `crates/engine/` | Tauri-independent `DownloaderEngine`, its two ports (`SiteTransport`, `ClearanceProvider`), SQLite store, parsers, reqwest adapter, Seam 1 integration tests |
| `src-tauri/` | Thin Tauri v2 shell: data root, per-root single-instance lock, Rust-built window, IPC commands/events, CSP and capabilities |
| `scripts/` | Local fixture server and launch smoke script |
| `.github/workflows/ci.yml` | Windows CI: frontend tests, Rust tests, NSIS build, launch smoke |
| `src/`, `index.html`, `package.json`, `vite.config.ts`, `tsconfig.json` | React UI (owned by the UI work) |

The React UI under `src/` is owned by the UI work; backend changes do not edit
it. A built frontend (`dist/`) is still required before `cargo test --workspace`
or `npm run tauri build`, because Tauri embeds it at compile time.

## Prerequisites

- Windows 10/11 with WebView2 Runtime
- Rust stable (`rust-toolchain.toml` requests `rustfmt` + `clippy`) and MSVC
  Build Tools
- Node.js 26 and npm 12 (for the UI, fixture server and Tauri CLI)

Put Cargo on `PATH` (`$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"`)
before invoking `npx tauri`.

## Commands

```powershell
# Seam 1: engine integration tests against a real local HTTP server
cargo test -p hentaipaw-engine

# Shell configuration unit tests (override hardening)
cargo test -p hentaipaw-downloader

# Everything (needs a built frontend in dist/ so Tauri can embed it)
cargo test --workspace

cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Complete frontend + installer sequence
npm ci
npm run typecheck
npm test
npm run build
npm run tauri build

# Launch smoke against the built executable (after any release build)
./scripts/smoke-run.ps1
```

`cargo test --workspace` and other Rust builds of `src-tauri` embed
`build.frontendDist` (`../dist`) at compile time, so `dist/` must exist. The
frontend build (`npm run build`) creates it in the merged branch.

### Local backend-only build (no frontend)

For backend work without the UI, an **untracked** placeholder `dist/index.html`
may be used. Do not commit it or any other `dist/` file. The tracked
`tauri.conf.json` keeps `beforeBuildCommand: "npm run build"`; a local-only
untracked config override skips only that step:

```powershell
# .tmp/ is gitignored
'{"build":{"beforeBuildCommand":null}}' | Set-Content .tmp/build-local.json
npx tauri build --config .tmp/build-local.json --ci
```

This produces `target/release/hentaipaw-downloader.exe` and
`target/release/bundle/nsis/HentaiPaw Downloader_0.1.0_x64-setup.exe`.
The installer is not run by any local check; install it only when you intend to
install the app. CI runs the real `npm run tauri build`.

### Manual run against the local fixture server

`scripts/fixture-server.mjs` serves two synthetic Articles (ids `9000001` and
`9000002`), their viewer Flight documents and raw Slide bytes on loopback. It
never contacts `hentaipaw.com`.

```powershell
node scripts/fixture-server.mjs --port 48777

# In another shell, with the built executable:
$env:HENTAIPAW_SITE_BASE_URL = 'http://127.0.0.1:48777'
$env:HENTAIPAW_DOWNLOAD_ROOT = Join-Path $env:TEMP 'hentaipaw-downloads'
$env:LOCALAPPDATA = Join-Path $env:TEMP 'hentaipaw-localappdata'
.\target\release\hentaipaw-downloader.exe
# Paste http://127.0.0.1:48777/articles/9000001 into the UI.
```

### Smoke script

`scripts/smoke-run.ps1` starts the fixture server on a loopback port, then runs
the built executable with isolated child-process environment and verifies:

- the app starts and its window (`HentaiPaw Downloader`) appears;
- the data root is `<LOCALAPPDATA>\hentaipaw-downloader`, its WebView2 data
  directory is `<data root>\ui\EBWebView`, and the `.instance.lock` file exists;
- an inherited `WEBVIEW2_USER_DATA_FOLDER` pointing at a conflicting directory
  is neutralized at process start, so the conflicting profile is never created
  and the profile stays under the data root;
- a second instance on the same data root exits with code `2`
  (`EXIT_ALREADY_RUNNING`) in under 20 s and leaves the first window untouched;
- an instance on a different data root starts alongside the first and both
  windows stay alive until the second is closed;
- a remote `HENTAIPAW_SITE_BASE_URL`, a loopback URL that is not an origin
  (for example `http://127.0.0.1:48777/articles/x`), and a
  `HENTAIPAW_DOWNLOAD_ROOT` outside the OS temp directory are refused at startup
  (exit code `1`); a rejected override leaves no data root behind.

The smoke script asserts that the download root is not created at startup:
startup no longer creates or validates it, because a saved setting may point at
an unavailable drive and the app must still start.

Useful switches: `-ExePath <path>`, `-FixturePort <n>` (for the placeholder
harness, which expects 48777), `-KeepTemp`, `-TimeoutSeconds <n>`.
The script only stops processes it started; it never touches unrelated
`transport-spike.exe` or other instances.

## Environment overrides

Production defaults need no environment variables:

| Variable | Default | Purpose / restriction |
|---|---|---|
| `LOCALAPPDATA` | Windows user setting | Standard per-user app data base; the data root is always `<LOCALAPPDATA>\hentaipaw-downloader`. Smoke sets it for the child so real app state and WebView2 profile are untouched. Must be absolute. |
| `HENTAIPAW_SITE_BASE_URL` | `https://hentaipaw.com/` | **Smoke/dev only.** Points documents at the local fixture server. Only loopback `http(s)` origins are accepted (`127.0.0.1`, `::1`, `localhost`); remote values fail startup. While active, a loopback-only transport ignores environment/system proxies and refuses any request or redirect hop whose host is not loopback, so a Slide URL or redirect cannot leave the machine. Different loopback ports still work. |
| `HENTAIPAW_DOWNLOAD_ROOT` | `<Downloads>\HentaiPaw Downloader` | **Smoke/dev only.** Replaces the default download root only; a download root saved in Settings wins over it. Must be an absolute path inside the OS temp directory. Values outside temp or relative paths fail startup. |

The overrides cannot redirect the released app to a remote site or an arbitrary
directory; the production default remains `https://hentaipaw.com/` and the
user's Downloads folder. `HENTAIPAW_DOWNLOAD_ROOT` and `HENTAIPAW_SITE_BASE_URL`
are read only at startup.

Settings remember only an explicitly saved download root. Until the user saves
one, the engine uses the default resolved by `AppConfig` (including a valid
`HENTAIPAW_DOWNLOAD_ROOT` override). Once saved, the stored root wins over the
override on later starts. The saved root is not touched at startup: if its drive
is unavailable, the app still starts and reports that root from `get_settings()`.

Configuration resolution builds the validated `EngineConfig` (origin shape is
still checked by `EngineConfig::new`) before startup creates any directory or
takes the instance lock. The loopback-only transport is fixed when built:
normal mode keeps reqwest's inherited proxy behaviour (proxy configuration is
owned by #19), while loopback mode ignores every proxy.

`WEBVIEW2_USER_DATA_FOLDER` is not an app setting: it is removed as the first
action of `run()`, before any thread exists, because WebView2 would otherwise
prefer it over the window's `data_directory` and move the profile outside the
locked data root.

## Security posture

- **CSP** (`src-tauri/tauri.conf.json`): `default-src 'self'`; bundled scripts
  and styles only (`script-src 'self'`, `style-src 'self'`); inline **style
  attributes** only via `style-src-attr 'unsafe-inline'` (for progress-bar
  widths); Tauri IPC via `connect-src ipc: http://ipc.localhost`; no remote
  origins. Tauri still injects its asset nonces/hashes into `script-src` and
  `style-src`. `devCsp` is a separate, loopback-only Vite-dev policy (`'unsafe-inline'`
  for Vite's dev preamble/HMR on `http://127.0.0.1:1420`) and is not used by the
  built application.
- **Capabilities** (`src-tauri/capabilities/default.json`): the main window is
  granted only `core:event:allow-listen` and `core:event:allow-unlisten`, which
  is what the `BackendAdapter` event subscription uses. Application commands
  are allowed by default in Tauri v2; no filesystem, shell, HTTP, dialog or
  window permissions are granted. `pick_download_root` opens the native folder
  dialog from Rust (`tauri-plugin-dialog`), so the web view receives no dialog
  capability and no path selected in the dialog is saved until
  `update_settings` accepts it.
- **Window** (constructed in Rust, `src-tauri/src/window.rs`): inner size
  860×620, minimum 560×440, `data_directory` under the resolved data root, and
  `disable_drag_drop_handler()` so HTML5 drops work later.
- **Single instance**: an exclusive share-mode-0 open of
  `<data root>\.instance.lock`; the OS releases it on process exit. A second
  instance on the same data root exits with code `2` before opening a WebView.

## Backend contract (frozen for the UI)

The engine is Tauri-independent; `src-tauri/src/commands.rs` exposes only:

- `list_jobs()` → `EngineSnapshot` (infallible)
- `submit_article_url({ input: string })` → `EngineSnapshot`; rejects with an
  `EngineError` object
- `get_settings()` → `Settings` (infallible)
- `update_settings({ settings: Settings })` → the saved `Settings`; rejects with
  an `EngineError` object
- `pick_download_root()` → selected path string, or `null` when cancelled; opens
  the native folder picker and never saves anything
- event `jobs-changed` → `EngineSnapshot`

`EngineSnapshot = { revision: number, jobs: DownloadJob[] }`; snapshots are
complete, ordered, append-only views. `revision` is process-lifetime monotonic.
Events may coalesce intermediate revisions; callers should subscribe before
`list_jobs` and ignore snapshots with a lower revision.

`Settings = { downloadRoot: string }` (camelCase, exactly one field for now).

All UI-facing failures use `EngineError { code, message, status?, path?,
retryAfterSeconds?, slideIndex? }` with a closed `ErrorCode` enum (snake_case
strings); absent optional details are omitted. See `crates/engine/src/error.rs`.
`DownloadJob.error` uses the same shape; `status` is a stable code
(`queued | resolving | downloading | completed | failed`). Full serialization
examples are locked by `crates/engine/tests/serialization_contract.rs`.

Settings validation failures use `download_root_not_absolute`,
`download_root_not_a_folder` (the path exists but is a file),
`download_root_unavailable` (drive or parent cannot be reached or created) and
`download_root_not_writable` (an existing folder failed the write probe); each
carries the rejected value in `path`. `storage_error` carries the database
`path` where known.

**Completed History** has no IPC command in this ticket. Later tickets read it
through `DownloaderEngine::completed_history()`, ordered by Article id. Each
record has `articleId`, `title`, `sourceUrl`, `outputFolder`, `slideCount` and
`completedAt` (UTC, RFC 3339). There is one record per Article id; a later
completion updates it.

## Persistence and durability

- **Database**: `<data root>\hentaipaw.db` directly under the data root, using
  `rusqlite` 0.44 with bundled SQLite 3.55.0. Startup asserts SQLite is at least
  3.51.3.
- **Connection settings**: foreign keys ON, 5-second busy timeout, and one
  mutex-serialized SQLite connection for every read and write. Database and
  folder-probe work runs on blocking threads (`spawn_blocking`), never on Tokio
  worker threads.
- **Journal mode**: `WAL` when the data root is on a local disk, `DELETE` when
  it is a UNC path or on a mapped network drive (`GetDriveTypeW` reports
  `DRIVE_REMOTE`).
- **Migrations**: schema version is stored in `PRAGMA user_version` (currently
  `1`) and changed only by the ordered, transactional migration list in
  `crates/engine/src/storage.rs`. A database with a newer (or negative/unknown)
  schema version is refused before SQLite opens it for writing, with a clear
  startup error; its bytes are not modified. A version committed only to an
  uncheckpointed WAL is checked through an isolated copy so the original files
  are never recovered or checkpointed before the refusal.
- **Schema v1**:
  - `jobs(seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, article_id
    INTEGER, source_url TEXT, status TEXT, progress_completed INTEGER,
    progress_total INTEGER, metadata_json TEXT, output_folder TEXT, error_json
    TEXT, download_root TEXT)` — `seq` gives list order and never-reused
    `job-{seq}` ids; `download_root` is the root captured when the job was
    created.
  - `settings(id INTEGER PRIMARY KEY CHECK (id = 1), download_root TEXT)` — a
    single row exists only after the user saves Settings; later tickets add
    fields by extending this row and adding a migration.
  - `completed_history(article_id INTEGER PRIMARY KEY, title TEXT, source_url
    TEXT, output_folder TEXT, slide_count INTEGER, completed_at TEXT)` — no
    foreign key to `jobs`; files are never checked.
- **Durable state is committed before the snapshot is published**, so the UI
  never shows a job, setting or completion that a crash could lose. Per-Slide
  progress updates are the deliberate exception: they are memory-only, so an
  interrupted job restarts at zero (ticket #6 owns resumable partial
  downloads); a terminal job keeps the aggregate `progress` committed with its
  final status.
- **Recovery**: jobs that were `queued`, `resolving` or `downloading` on the
  previous run are reset to `queued` with zero progress (metadata and the
  captured output folder are kept) and started automatically. Terminal jobs are
  restored unchanged. Completed and failed jobs never restart.
- **Settings**: saving really uses the folder — a missing folder is created, a
  small probe file is written, synced and removed. A rejected value or a failed
  database write leaves the previous setting untouched.
- **Completed History**: marking a job completed and upserting its history
  record happen in one SQLite transaction; failure rolls both back. A later
  completion replaces that Article's record.

## Current limits

Not implemented yet: viewer-URL/intake normalization and deduplication, the full
multi-chunk Flight decoder, retries / connection budgets / automatic clearance
holds, the interactive verification window (production `ClearanceProvider`
reports `Unavailable`), staging, CRC and full image-format validation (the
walking skeleton only checks the leading signature), `.cbz`, Metadata Sidecars,
naming templates, Listings, pause/cancel/open-folder, and the system tray.

Downloads write directly to `<captured download root>\<articleId>\NNN.ext`; a
failed or interrupted job can leave partial files, and re-submitting the same
Article overwrites that folder. CI on Windows runs the engine + shell tests, the
frontend test suite, the NSIS build, a smoke test of the raw executable, a
silent per-user NSIS install into a temporary directory, the same smoke against
the installed executable, and a silent uninstall.
