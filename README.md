# HentaiPaw Downloader

Windows desktop downloader for `hentaipaw.com` **Articles** — Rust + Tauri v2,
with a React/TypeScript/Tailwind UI. The engine accepts arbitrary text through
`submit_text`: it extracts every **Article** and **Listing** URL, maps
`/viewer?articleId={id}` to the same Article as `/articles/{id}`, deduplicates
Articles within the submission and against the active queue, recognizes Listing
URLs without fetching them yet, and keeps at most two Download Jobs active at
once. Each Download Job resolves its **Article** metadata and **Slide
Sequence** and saves every **Slide** byte-for-byte into a folder.

Domain terms are defined in [`GLOSSARY.md`](GLOSSARY.md); transport governance is
in [`docs/adr/0002-evidence-gated-site-transport.md`](docs/adr/0002-evidence-gated-site-transport.md).

## Layout

| Path | Contents |
|---|---|
| `crates/engine/` | Tauri-independent `DownloaderEngine`, its two ports (`SiteTransport`, `ClearanceProvider`), parsers, reqwest adapter, Seam 1 integration tests |
| `src-tauri/` | Thin Tauri v2 shell: data root, per-root single-instance lock, Rust-built window, IPC commands/events, CSP and capabilities |
| `scripts/` | Local fixture server and launch smoke script |
| `.github/workflows/ci.yml` | Windows CI: frontend tests, Rust tests, NSIS build, launch smoke |
| `src/`, `index.html`, `package.json`, `vite.config.ts`, `tsconfig.json` | React UI (owned by the UI work) |

The frontend on this branch still calls the removed `submit_article_url`
command; it will not work against this backend until the issue #13 UI lands.
The backend contract below is the fixed interface for that UI work.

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
frontend build (`npm run build`) creates it; `npm run tauri build` also runs it
as `beforeBuildCommand`.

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
| `HENTAIPAW_DOWNLOAD_ROOT` | `<Downloads>\HentaiPaw Downloader` | **Smoke/dev only.** Injected download root; must be an absolute path inside the OS temp directory. Values outside temp or relative paths fail startup. |

The overrides cannot redirect the released app to a remote site or an arbitrary
directory; the production default remains `https://hentaipaw.com/` and the
user's Downloads folder. `HENTAIPAW_DOWNLOAD_ROOT` and `HENTAIPAW_SITE_BASE_URL`
are read only at startup.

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
  window permissions are granted.
- **Window** (constructed in Rust, `src-tauri/src/window.rs`): inner size
  860×620, minimum 560×440, `data_directory` under the resolved data root, and
  `disable_drag_drop_handler()`. That builder call is the Rust equivalent of
  `dragDropEnabled: false` (Tauri's window config maps the flag to the same
  builder method). On Windows wry otherwise registers an OLE drop target for
  the HWND and consumes external browser drags, so HTML5 drop events never
  reach the page. With Tauri's handler disabled, Chrome/Edge link and text
  drops arrive as HTML5 drop events for the frontend to handle; native Tauri
  file-drop events are disabled as a consequence.
- **Single instance**: an exclusive share-mode-0 open of
  `<data root>\.instance.lock`; the OS releases it on process exit. A second
  instance on the same data root exits with code `2` before opening a WebView.

## Backend contract (frozen for the UI)

The engine is Tauri-independent; `src-tauri/src/commands.rs` exposes only:

- `list_jobs()` → `EngineSnapshot` (infallible)
- `submit_text({ input: string })` → `SubmissionResult`; rejects with an
  `EngineError` object only when the engine itself fails
- event `jobs-changed` → `EngineSnapshot`

`SubmissionResult = { snapshot: EngineSnapshot, added: { jobId, articleId }[],
duplicates: { articleId, reason: 'repeated_in_submission' | 'already_active' }[],
listings: { kind, url }[] }`, where `kind` is one of `artist`, `tag`, `parody`,
`group`, `character`, `category`, `search`, `rank` or `home`.

Text without a usable URL is a normal result with three empty lists, never a
rejection. New Articles become Download Jobs in order of first appearance and
are published in one snapshot. An Article that already appeared in the same
text is `repeated_in_submission`; one with a queued, resolving or downloading
job is `already_active` (this reason wins, and there is at most one duplicate
entry per Article id). Completed or failed jobs do not block a new job;
Completed History checks belong to #12. Listing URLs are only reported, create
no jobs, are deduplicated by normalized URL in order of appearance, and keep
their query parameters in their original order. `/viewer?articleId={digits}`
(with or without `page`, in any parameter order) and `/articles/{digits}` are
the same Article; both create a job whose `sourceUrl` is the canonical
`/articles/{id}` URL.

`EngineSnapshot = { revision: number, jobs: DownloadJob[] }`; snapshots are
complete, ordered, append-only views. `revision` is process-lifetime monotonic.
Events may coalesce intermediate revisions; callers should subscribe before
`list_jobs` and ignore snapshots with a lower revision.

All UI-facing failures use `EngineError { code, message, status?, path?,
retryAfterSeconds?, slideIndex? }` with a closed `ErrorCode` enum (snake_case
strings); absent optional details are omitted. See `crates/engine/src/error.rs`.
`DownloadJob.error` uses the same shape; `status` is a stable code
(`queued | resolving | downloading | completed | failed`). Full serialization
examples are locked by `crates/engine/tests/serialization_contract.rs`.

## Current limits

Implemented: messy-text extraction and look-alike rejection, viewer-URL
normalization, Article deduplication within a submission and against the active
queue, Listing classification with query preservation, and the fixed
two-active-job scheduler (extra jobs stay `queued` and start in submission
order when a slot frees).

Not implemented yet: persistence/SQLite/Settings, Completed History duplicate
checks (#12), Listing collection, configurable scheduling (#15), the full
multi-chunk Flight decoder, retries / connection budgets / automatic clearance
holds, the interactive verification window (production `ClearanceProvider`
reports `Unavailable`), staging, CRC and full image-format validation (the
walking skeleton only checks the leading signature), `.cbz`, Metadata Sidecars,
naming templates, pause/cancel/open-folder, and the system tray.

Downloads write directly to `<downloadRoot>\<articleId>\NNN.ext`; a failed job
can leave partial files, and re-submitting the same Article overwrites that
folder. CI on Windows runs the engine + shell tests, the frontend test suite,
the NSIS build, a smoke test of the raw executable, a silent per-user NSIS
install into a temporary directory, the same smoke against the installed
executable, and a silent uninstall.
