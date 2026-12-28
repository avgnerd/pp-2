# HentaiPaw Downloader

Windows desktop downloader for `hentaipaw.com` **Articles** — Rust + Tauri v2,
with a React/TypeScript/Tailwind UI. The engine accepts arbitrary text through
`submit_text`: it extracts every **Article** and **Listing** URL, maps
`/viewer?articleId={id}` to the same Article as `/articles/{id}`, deduplicates
Articles within the submission and against the active queue, recognizes Listing
URLs without fetching them yet, and keeps at most two Download Jobs active at
once. Each Download Job resolves its **Article** metadata and **Slide
Sequence** and saves every **Slide** byte-for-byte into a folder. The
**Download Job** list, user Settings and **Completed History** persist in
SQLite under the data root across restarts.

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
- **시작 오류 표시**: `AlreadyRunning`과 거부된 설정(`Config`)을 제외한 모든
  `StartupError`는 종료 전에 제목 `HentaiPaw Downloader`의 네이티브 오류 메시지
  상자를 띄운다. 저장소 오류는 데이터베이스 파일 경로·원인·잠금 해제 안내를
  보여 주고, 그 밖의 오류는 원인만 보여 준다. 표준 오류 출력과 종료 코드는
  그대로 유지하며, 상자는 Tauri 초기화 전에도 동작하는 `MessageBoxW`로 표시한다.

## Backend contract (frozen for the UI)

The engine is Tauri-independent; `src-tauri/src/commands.rs` exposes only:

- `list_jobs()` → `EngineSnapshot` (infallible)
- `submit_text({ input: string })` → `SubmissionResult`; rejects with an
  `EngineError` object only when the engine itself fails
- `get_settings()` → `Settings` (infallible)
- `update_settings({ settings: Settings })` → the saved `Settings`; rejects with
  an `EngineError` object
- `pick_download_root()` → 선택한 폴더 경로 문자열이며 사용자가 취소했을 때만
  `null`이다. 제목 `저장 폴더 선택`의 네이티브 폴더 선택 창을 열고 아무것도
  저장하지 않는다. 경로 변환 실패·유효하지 않은 Unicode 경로·콜백 유실은
  `EngineError`로 거절한다. rfd 0.18은 네이티브 대화상자 자체의 오류를 `None`으로
  바꾸므로 창을 열지 못한 실패는 취소와 구분할 수 없다.
- event `jobs-changed` → `EngineSnapshot`

`SubmissionResult = { snapshot: EngineSnapshot, added: { jobId, articleId }[],
duplicates: { articleId, reason: 'repeated_in_submission' | 'already_active' }[],
listings: { kind, url }[] }`, where `kind` is one of `artist`, `tag`, `parody`,
`group`, `character`, `category`, `search`, `rank` or `home`.

Text without a usable URL is a normal result with three empty lists, never a
rejection. New Articles become Download Jobs in order of first appearance and
are published in one snapshot. A submission that changes the queue is one
SQLite transaction and one published snapshot: every new Download Job is stored
or none is, and the call rejects with `storage_error` without publishing
anything. Its duplicate check, inserts, slot claims and publication use the
same serialization as job endings, so they cannot interleave with another
submission or a job ending. An Article that already appeared in the same
text is `repeated_in_submission`; one with a queued, resolving or downloading
job is `already_active` (this reason wins, and there is at most one duplicate
entry per Article id). Completed or failed jobs do not block a new job;
Completed History checks belong to #12. Listing URLs are only reported, create
no jobs, are deduplicated by normalized URL in order of appearance, and keep
their query parameters in their original order. A Listing path needs a
non-empty identifier segment (`/artists`, `/tags`, etc. are ignored). `/viewer?articleId={digits}`
(with or without `page`, in any parameter order) and `/articles/{digits}` are
the same Article; both create a job whose `sourceUrl` is the canonical
`/articles/{id}` URL. At most two Download Jobs are active (`resolving` or
`downloading`); further new jobs stay `queued` in submission order and start as
slots free.

`EngineSnapshot = { revision: number, jobs: DownloadJob[] }`; snapshots are
complete, ordered, append-only views. `revision` is process-lifetime monotonic.
Events may coalesce intermediate revisions; callers should subscribe before
`list_jobs` and ignore snapshots with a lower revision.

`Settings = { downloadRoot: string, metadataSidecars: boolean, outputTemplate:
string, outputMode: 'folder' | 'cbz' | 'folderAndCbz' }` (camelCase).
`outputMode`의 기본값은 `folder`이며, 설정을 바꿔도 이미 추가한 **Download
Job**에는 추가할 때 캡처한 저장 폴더·이름 규칙·**Metadata Sidecar**·Output
Mode가 재시작·재시도·처음부터 다시 받기 뒤에도 적용된다. 스키마 5 이하의
DB를 열면 기존 설정과 작업·완료 기록은 `folder`로 이어진다.

`DownloadJob`의 `outputFolder`와 `outputArchive`는 완료된 작업이 실제로 만든
결과물의 경로만 담고, 만들지 않았거나 아직 완료되지 않은 작업에서는
`null`이다. `folder`는 `outputFolder`만, `cbz`는 `outputArchive`만,
`folderAndCbz`는 둘 다 같은 기본 이름으로 채운다. `preview_output_path`는
`folder`와 `folderAndCbz`에서 폴더 경로를, `cbz`에서 `<이름>.cbz` 경로를
돌려준다. `.cbz`와 staging의 `.cbz.part` 경로도 UTF-16 절대 경로 240·구간
255 예산 안에서 정한다.

All UI-facing failures use `EngineError { code, message, status?, path?,
retryAfterSeconds?, slideIndex? }` with a closed `ErrorCode` enum (snake_case
strings); absent optional details are omitted. See `crates/engine/src/error.rs`.
`DownloadJob.error` uses the same shape; `status` is a stable code
(`queued | resolving | downloading | completed | failed`). Full serialization
examples are locked by `crates/engine/tests/engine/serialization_contract.rs`.

Settings validation failures use `download_root_not_absolute`,
`download_root_not_a_folder` (the path exists but is a file),
`download_root_unavailable` (drive or parent cannot be reached or created) and
`download_root_not_writable` (an existing folder failed the write probe); each
carries the rejected value in `path`. `storage_error` carries the database
`path` where known.

**Completed History** has no IPC command in this ticket. Later tickets read it
through `DownloaderEngine::completed_history()`, ordered by Article id. Each
record has `articleId`, `title`, `sourceUrl`, `outputFolder`, `outputArchive`,
`slideCount` and `completedAt` (UTC, RFC 3339). `outputFolder`와
`outputArchive`는 그 완료가 실제로 만든 결과물만 담고 나머지는 `null`이다.
There is one record per Article id; a later completion updates it.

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
- **Write serialization and publication order**: 모든 내구성 변경은 단일 SQLite
  연결 뮤텍스를 먼저 잡고 끝까지 유지한다. 두 락을 함께 잡을 때는 항상 SQLite
  연결 뮤텍스가 먼저고 엔진 상태 뮤텍스가 나중이며, 상태 뮤텍스는 계획 단계와
  SQLite가 돌아온 뒤 작업 id별 적용·스냅샷 발행 단계에서만 잡는다. SQLite가
  다른 writer를 기다리는 동안 상태 뮤텍스를 잡고 있지 않으므로 설정 조회와
  진행률 갱신은 막히지 않고, 그동안 들어온 진행률 갱신은 오래된 목록을 통째로
  되돌려 쓰지 않고 작업 id별 적용으로 보존한다. 변동을 커밋한 제출·복구
  클레임·작업 종료는 각각 정확히 하나의 스냅샷을 발행한다. 제출 중복 검사,
  활성 슬롯·Article당 하나 제한 판단은 하나의 클레임 플래너를 쓴다. Per-Slide
  진행률은 상태 메모리만 바꾸며 상태·클레임·활성 슬롯을 바꾸지 않는다.
- **Submission transaction**: one `submit_text` call that changes the queue
  opens one Immediate transaction, moves any already-queued jobs that claim a
  free slot to `resolving`, inserts every new job with its initial `resolving`
  or `queued` status, commits, then publishes one snapshot and starts the
  claimed jobs. If any write fails the whole batch rolls back, the call
  rejects with `storage_error`, and no snapshot or worker is produced.
- **Job endings and slots**: when a job completes or fails, its terminal state
  (plus the Completed History record only for a successful ending) and the
  rows of every waiting job that claims the freed slot are committed in one
  transaction before one snapshot is published. Active jobs never exceed two.
  Claiming also skips a queued job while another active job exists for the
  same Article, so recovering an unpersisted terminal row can never start two
  jobs for one Article together.
- **Durable state is committed before the snapshot is published**, so in the
  normal path the UI never shows a job, setting or completion that a crash
  could lose. Per-Slide progress updates are the deliberate exception: they are
  memory-only, so an interrupted job restarts at zero (ticket #6 owns
  resumable partial downloads); a terminal job keeps the aggregate `progress`
  committed with its final status.
- **When a final database write fails**: a rejected Completed + History write
  becomes a persisted `failed` job (`storage_error`), and its slot is still
  freed and claimed. If only a claim row is rejected, the terminal state is
  committed on its own and the claim continues from memory. If even the
  terminal row cannot be written, the engine publishes the terminal state and
  the next claims from memory so the queue never stalls; SQLite keeps the last
  committed nonterminal row, which is recovered on the next start.
- **Recovery**: 이전 실행에서 `queued`, `resolving`, `downloading`으로 남은
  미완료 행은 한 트랜잭션에서 Article마다 가장 최신 행만 `queued`로 되돌리고
  진행률을 0으로 맞춘다(메타데이터와 캡처한 output folder는 유지). 같은
  Article에 더 새로운 행이 있으면 그보다 오래된 미완료 행은
  `failed(storage_error)`로 확정하며 다시 실행하지 않는다. 따라서 오래된
  시도가 새 Completed History나 output folder를 덮어쓰지 않는다. terminal 행은
  그대로 복원되며 다시 시작하지 않는다. `open`은 복구된 상태로 revision 0
  스냅샷을 만들고 자동 복구 패스를 한 번 예약한다. 그 패스가 호출자의 첫
  조회보다 먼저 클레임 스냅샷을 발행할 수 있으므로, 첫 스냅샷이 모두
  `queued`인 revision 0일 수도 있고 앞쪽 최대 두 작업이
  `resolving`/`downloading`인 더 뒤의 스냅샷일 수도 있다. 어느 경우에도 활성
  작업은 최대 두 개이며, 복구 패스는 제출 순서대로 빈 슬롯과 Article당 하나
  제한을 지키는 작업만 클레임한다. 모든 미완료 복구 작업은 `already_active`
  판단에서 활성으로 세고, completed/failed 작업은 같은 Article의 새 제출을
  막지 않는다. 저장된 Download Job이나 Settings의 download root가 빈
  문자열이거나 절대 경로가 아니면 작업을 시작하기 전에 `storage_error`로
  거부하며, 드라이브가 연결되어 있지 않은 유효한 절대 경로는 시작을 막지 않는다.
- **Shutdown**: stops accepting submissions and Settings changes. The request
  is signalled before waiting for in-flight work, so a job ending that is
  still in flight may commit its terminal state but does not launch waiting
  jobs (any claim it made before the request is left unfinished for the next
  start); in-flight submissions finish creating and registering their workers.
  After those lifecycle readers finish, active workers are aborted and
  blocking database work drains. Every unfinished job remains nonterminal in
  SQLite and is recoverable on the next start.
- **Settings**: 저장은 실제로 폴더를 사용한다 — 없는 폴더는 만들고, 그 안에
  고유한 이름의 하위 폴더를 만든 다음 그 안의 파일을 쓰기·sync·삭제하고 하위
  폴더를 지운다. 그래서 파일만 만들 수 있고 Article 하위 폴더는 만들 수 없는
  폴더도 거부된다. 거부된 값이나 데이터베이스 쓰기 실패는 이전 설정을 바꾸지
  않는다.
- **Completed History**: marking a job completed and upserting its history
  record happen in one SQLite transaction; failure rolls both back. A later
  completion replaces that Article's record.

## Current limits

Implemented: messy-text extraction and look-alike rejection, viewer-URL
normalization, Article deduplication within a submission and against the active
queue, Listing classification with query preservation, the fixed two-active-job
scheduler, SQLite persistence, Settings, Completed History, and atomic
submission/ending transactions with the recovery and shutdown rules above.

Not implemented yet: Completed History duplicate checks (#12), Listing
collection, configurable scheduling (#15), the full multi-chunk Flight
decoder, retries / connection budgets / automatic clearance holds, the
interactive verification window (production `ClearanceProvider` reports
`Unavailable`), staging, CRC and full image-format validation (the walking
skeleton only checks the leading signature), `.cbz`, Metadata Sidecars, naming
templates, pause/cancel/open-folder, and the system tray.

Downloads write directly to `<captured download root>\<articleId>\NNN.ext`; a
failed or interrupted job can leave partial files, and re-submitting the same
Article overwrites that folder. CI on Windows runs the engine + shell tests, the
frontend test suite, the NSIS build, a smoke test of the raw executable, a
silent per-user NSIS install into a temporary directory, the same smoke against
the installed executable, and a silent uninstall.
