# HentaiPaw Downloader

`hentaipaw.com`의 **Article**을 받는 Windows 데스크톱 프로그램이다(Rust, Tauri v2,
React/TypeScript/Tailwind). 엔진은 `submit_text`로 아무 글이나 받아 그 안의
**Article**과 **Listing** URL을 모두 찾는다. `/viewer?articleId={id}`는
`/articles/{id}`와 같은 **Article**로 다루고, 한 번의 제출과 끝나지 않은 작업
안에서 중복된 **Article**을 걸러 낸다. **Listing**은 여러 쪽을 이어서 읽어
받을 작품을 고르게 한다. **Download Job**은 설정한 수(기본 2, 1~5)까지 동시에
진행되며, 작품 정보와 **Slide Sequence**를 확인한 뒤 모든 **Slide**를 받은 바이트
그대로 폴더나 `.cbz`에 저장한다. **Download Job** 목록, 설정, **Completed History**는
데이터 폴더의 SQLite에 남아 다시 시작해도 유지된다.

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

`scripts/fixture-server.mjs`는 원래 smoke 작품 2개(번호 `9000001`, `9000002`)와
수동 앱 확인용 작품 500개(번호 `9000003`..`9000502`)의 문서, viewer Flight 문서,
원본 Slide 바이트, 48×68 PNG 표지를 루프백의 `/covers/<Article id>.png`로
제공한다. 502개 표지 주소는 모두 다르다. `hentaipaw.com`에는 접속하지 않는다.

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

설정 해석은 디렉터리를 만들거나 단일 실행 잠금을 얻기 전에 검증된 `EngineConfig`를 만든다(출처 모양은 여전히 `EngineConfig::new`가 검사한다). 다운로드용 전송과 인증 창은 사이트 주소에 대해 같은 프록시 경로를 쓴다. 저장된 프록시 설정은 엔진을 열 때 적용되어 첫 요청부터 쓰이며, 직접 연결은 시스템 프록시와 환경 변수를 모두 무시하고 인증 창에 `--no-proxy-server`를 넘긴다. HTTP·SOCKS4·SOCKS5 프록시는 인증 창에 `--proxy-server=<방식>://<호스트>:<포트>`를 넘기고, wry 0.58.2의 기본 인자(`--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required`)를 그대로 유지한다. `HENTAIPAW_SITE_BASE_URL`로 만든 loopback 전용 전송은 모든 프록시를 무시하고 인증 창에도 직접 연결 인자를 준다.

인증 창의 WebView2 프로필은 경로마다 `<data root>\clearance\p-<해시>`로 나뉜다. 폴더 이름은 정규화한 경로의 SHA-256 앞 16바이트라 프록시 주소를 드러내지 않고, 같은 경로면 재시작 뒤에도 같은 폴더를 쓴다. 시작할 때 단일 실행 잠금과 저장 설정 적용 뒤 WebView를 열기 전에 현재 경로가 쓰지 않는 프로필 폴더와 이전 버전의 `clearance\EBWebView`를 정리한다. 지울 수 없는 항목은 건너뛰고 앱은 정상으로 시작하며 다음 시작에 다시 시도하고, `clearance` 밖이나 링크·정션이 가리키는 대상의 내용은 지우지 않는다.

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
- **Single instance**: `<data root>\.instance.lock`을 단독 잠금(share mode 0)으로
  열고 프로세스가 끝나면 OS가 잠금을 푼다. 같은 데이터 폴더로 앱을 다시
  실행하면 두 번째 프로세스는 WebView를 열기 전에 먼저 실행 중이던 앱의 창을
  앞에 띄우도록 알린 뒤 종료 코드 `2`로 끝난다.
- **창 닫기·트레이·종료**: 진행 중인 **Download Job**(`queued`, `resolving`,
  `downloading`)이 있을 때 메인 창의 `[X]`를 누르면 창만 시스템 트레이로 숨기고
  다운로드를 계속하며, 데이터 폴더마다 처음 숨길 때만 Windows 알림으로 안내한다.
  진행 중인 작업이 없으면 앱을 끝내고, 트레이 아이콘이 없으면 되돌릴 방법 없이
  숨기지 않고 최소화한다. 트레이 아이콘 왼쪽 클릭이나 메뉴의 `열기`로 숨어
  있거나 최소화된 창을 앞에 띄우며, 메뉴의 `종료`나 작업이 없을 때의 `[X]`는
  열려 있는 인증 창을 닫고 이미 시작한 파일·DB 쓰기를 마무리한 뒤 프로세스를
  끝낸다. 메인 창이 활성 창이 아닐 때 다운로드가 완료되면 작품 제목 없이
  개수만 담은 Windows 알림을 띄우고, 첫 알림 뒤로는 30초 간격으로 묶어 알린다.
- **시작 오류 표시**: `AlreadyRunning`과 거부된 설정(`Config`)을 제외한 모든
  `StartupError`는 종료 전에 제목 `HentaiPaw Downloader`의 네이티브 오류 메시지
  상자를 띄운다. 저장소 오류는 데이터베이스 파일 경로·원인·잠금 해제 안내를
  보여 주고, 그 밖의 오류는 원인만 보여 준다. 표준 오류 출력과 종료 코드는
  그대로 유지하며, 상자는 Tauri 초기화 전에도 동작하는 `MessageBoxW`로 표시한다.

## Backend contract (frozen for the UI)

The engine is Tauri-independent; `src-tauri/src/commands.rs` exposes only:

- `list_jobs()` → `EngineSnapshot` (infallible)
- `get_cover({ articleId: number })` → 검증을 통과한 표지의 data URL
  (`data:image/<jpeg|png|gif|webp|avif>;base64,...`). 화면은 작품 번호만 넘기고
  주소나 저장 경로를 정하지 못한다. 저장된 파일이 있으면 네트워크 없이
  돌려주고, 없으면 받아 데이터 루트 아래에 저장한 뒤 돌려준다. 실패는
  `EngineError`로 거부하며 **Download Job**과 대기열 보류를 바꾸지 않는다.
- `get_stored_cover({ articleId: number })` → 저장된 표지가 있으면 `get_cover`와
  같은 data URL, 없거나 작품 정보가 아직 없거나 읽을 수 없으면 `null`.
  네트워크와 표지 요청 자리를 쓰지 않고 받기 실패로 세지 않는다.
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
alreadyDownloaded: DownloadedArticle[], listings: { kind, url }[] }`, where `kind` is one of `artist`, `tag`, `parody`,
`group`, `character`, `category`, `search`, `rank` or `home`.

쓸 수 있는 URL이 없는 글은 거부하지 않고, 목록이 모두 빈 정상 결과로 답한다. 새
**Article**은 글에 처음 나온 순서대로 **Download Job**이 된다. 대기열을 바꾸는
제출 하나는 SQLite 트랜잭션 하나이고 스냅샷도 한 번만 발행한다. 새 작업은 모두
저장되거나 하나도 저장되지 않으며, 저장하지 못하면 아무것도 발행하지 않고
`storage_error`로 거부한다. 중복 확인, 저장, 자리 배정, 발행은 작업의 종료와 같은
순서로 직렬화되어 다른 제출이나 작업의 종료와 섞이지 않는다.

같은 글에 다시 나온 **Article**은 `repeated_in_submission`, 끝나지 않은 작업
(`queued`, `resolving`, `downloading`, `paused`)이 있는 **Article**은
`already_active`이다. 둘 다 해당하면 `already_active`로 알리며, 중복은 **Article**마다
최대 하나다. **Completed History**에 있는 **Article**은 작업을 만들지 않고
`alreadyDownloaded`로 알리며, 사용자가 다시 받겠다고 할 때만 받는다.

`submit_text`는 **Listing**의 작업을 만들지 않고 `listings`로 알리기만 한다. 정규화한
URL로 중복을 없애고 나온 순서와 원래 쿼리의 순서를 지킨다. 식별자가 필요한 경로에
식별자가 없으면(`/artists`, `/tags` 등) 무시한다. 화면은 알려 준 **Listing**을 하나씩
`load_listing`으로 읽어 작품을 고르게 하고, 고른 작품을 `add_listing_selection`으로
추가한다. 읽는 중에 멈추거나 창을 닫으면 `cancel_listing`으로 그만둔다.

`load_listing`은 한 번에 한 쪽을 읽고, 여러 쪽을 이어 읽는 것은 화면이 한다. 쪽 번호가
없거나 1인 주소는 첫 쪽부터 차례로, 한 묶음에 설정한 쪽 수(기본 10, 1~50)까지 읽고
쉰다. 멈추거나 쉬거나 실패한 뒤에는 아직 읽지 않은 첫 쪽부터 이어 읽으며, 이미 읽은
쪽은 다시 요청하지 않는다. 2 이상의 쪽 번호가 붙은 주소는 그 쪽만 읽고, 사용자가
첫 쪽부터나 쪽 범위를 고르면 그때부터 묶음으로 읽는다. 다음 쪽이 없거나, 작품이 없는
쪽이거나, 앞의 어느 한 쪽과 작품이 모두 같은 쪽이면 목록의 끝으로 본다.

화면은 모은 작품을 언어로 거른다. 카드에서 언어를 읽지 못한 작품은 숨기지 않고 따로
세며, 사용자가 원하면 `resolve_language`로 작품마다 **Article** 문서를 읽어 언어를
확인한다. 화면은 작품 번호와 요청 ID만 넘기고, 진행 중이거나 기다리는 확인은
`cancel_resolve_language`로 그만둔다. 문서에 언어가 없으면 실패가 아니라 `missing`이다.
언어 확인 요청은 앱 전체에서 동시에 2개까지다. 이때 읽은 작품 정보는 읽은 때부터 1시간
동안 메모리에 두고, 그 작품을 다시 확인하거나 **Download Job**이 시작할 때 문서를 다시
요청하지 않고 쓴다. `Start over`한 작업은 누르기 전에 읽은 정보를 쓰지 않는다.

`/viewer?articleId={숫자}`(`page`가 있거나 매개변수의 순서가 달라도 같다)와
`/articles/{숫자}`는 같은 **Article**이며, 작업의 `sourceUrl`은 언제나
`/articles/{id}`이다. 동시에 진행되는(`resolving`, `downloading`) **Download Job**은
설정한 수(기본 2, 1~5)까지이며, 나머지는 제출한 순서대로 `queued`에서 기다리다
자리가 나면 시작한다. 한 작업은 설정한 수(기본 4, 1~10)까지 **Slide**를 함께 받고,
앱이 보내는 모든 요청(문서, **Slide**, 표지, **Listing**, 언어 확인, 보안 인증 확인,
연결 확인)은 합쳐 앱 전체 한도(기본 8, 8~12)를 넘지 않는다. 요청 자리가 모자라면 받고
있는 작업들이 번갈아 쓰며, 같은 서버로 가는 **Slide**는 **Slide Sequence** 순서대로
시작한다. 바꾼 설정값은 다시 켜지 않아도 이미 추가했거나 받고 있는 작업에
적용되고, 값을 올리면 기다리던 요청이 바로 시작하며, 내려도 이미 보낸 요청은
끊지 않고 진행 중인 것이 끝나면서 새 한도로 줄어든다.

`EngineSnapshot = { revision: number, jobs: DownloadJob[], hold: QueueHold | null,
rateLimit: RateLimitState | null }`. 스냅샷은 완전하고 순서가 있으며 발행된
순서대로만 쌓이는 뷰다. `revision`은 프로세스 수명 동안 단조 증가한다. 이벤트가
중간 revision을 합쳐 보낼 수 있으므로 호출자는 `list_jobs` 전에 구독하고 더 낮은
revision의 스냅샷은 무시해야 한다.

`RateLimitState = { jobs: { jobId: string, resumeAt: string }[],
listings: { requestId: string, resumeAt: string }[],
resolves: { requestId: string, resumeAt: string }[] }`. `rateLimit`은 서버의 HTTP
`429` 대기 때문에 지금 요청을 시작하지 못하고 기다리는 **Download Job**,
**Listing** 읽기, 언어 확인만 싣는다. 표지 요청은 요청 제한 대기를 기다리지 않고 바로
거부하므로 `rateLimit`에 실리지 않는다. `resumeAt`은 그 요청이 다시 요청을 보낼 수 있는 절대
시각이다(UTC, RFC 3339). 남은 시간이 줄 때마다 갱신을 보내지 않으며, 대기 시작과
종료, 재개 시각이 뒤로 밀림, 기다리던 작업·**Listing**·언어 확인이 일시정지·취소·종료로
사라질 때만 값이 바뀌고 `revision`이 커진다. 보류(`hold`)와 겹치면 화면은
사용자가 할 일이 있는 `hold`를 우선 보여 준다. 보류가 풀릴 때 기다리던 요청이
갈 서버가 이미 `429` 대기 중이면 보류가 풀린 첫 스냅샷에 그 대기가 이미 들어
있다. 대기 중인 목록이 비면 `rateLimit`은 `null`이다.

```json
{
  "revision": 12,
  "jobs": [
    {
      "id": "job-1",
      "articleId": 123456,
      "sourceUrl": "https://hentaipaw.com/articles/123456",
      "status": "resolving",
      "progress": { "completed": 0, "total": null, "bytesPerSecond": null },
      "metadata": null,
      "outputFolder": null,
      "outputArchive": null,
      "error": null,
      "isReplacement": false
    }
  ],
  "hold": null,
  "rateLimit": {
    "jobs": [{ "jobId": "job-1", "resumeAt": "2026-12-30T07:00:40Z" }],
    "listings": [{ "requestId": "listing-1", "resumeAt": "2026-12-30T07:00:45Z" }],
    "resolves": [{ "requestId": "resolve-1", "resumeAt": "2026-12-30T07:00:45Z" }]
  }
}
```

`snapshot()`과 `list_jobs()`는 읽기만 하며 `revision`을 올리거나 이벤트를 보내지
않는다.

문서·**Slide**·표지·**Listing**·언어 확인·보안 인증 확인·연결 확인 요청이 HTTP
`429`를 받으면, 앱은 그 응답을 보낸 서버(스킴·호스트·포트)로 `Retry-After`가 알려 준
시간 동안 새 요청을 보내지 않는다. 60초보다 긴 `Retry-After`도 그대로 따르며,
헤더가 없거나 읽을 수 없으면 약 10·20·40초로 늘려 가며 기다린다. 다른 서버로
가는 요청과 이미 보낸 요청(연결을 기다리기 시작한 요청 포함)은 기다리지 않으며,
연결을 다시 시도할 때는 대기와 보류를 다시 확인한다. 대기한 시간은 연결 수립
예산과 응답 읽기 제한에 들어가지 않는다. 표지 요청을 보내지 않고 그 서버의
`429` 대기를 기다려야 하면(요청 자리를 기다리던 사이 시작된 대기와 리디렉션된
서버의 대기 포함) 기다리지 않고 `status` 없는 `rate_limited`와 남은 시간을
초로 올림한 `retryAfterSeconds`로 바로 거부하며, 받지 못한 표지로 세지 않는다.
요청을 보낸 뒤 응답으로 받은 표지의 `429`는 지금처럼 `status`가 429이고 1분
안에 다시 요청하지 않는다.

`Settings = { downloadRoot: string, metadataSidecars: boolean, outputTemplate:
string, outputMode: 'folder' | 'cbz' | 'folderAndCbz', maxConcurrentJobs: number,
maxConcurrentSlidesPerJob: number, maxConcurrentRequests: number,
listingBatchPages: number }` (camelCase).
`maxConcurrentJobs`는 1~5(기본 2), `maxConcurrentSlidesPerJob`은 1~10(기본 4),
`maxConcurrentRequests`는 8~12(기본 8), `listingBatchPages`는 1~50(기본 10)이며,
범위를 벗어나면 각각
`max_concurrent_jobs_out_of_range`, `max_concurrent_slides_per_job_out_of_range`,
`max_concurrent_requests_out_of_range`, `listing_batch_pages_out_of_range` 오류로
거부하고 이전 설정을 그대로 둔다.
`outputMode`의 기본값은 `folder`이며, 설정을 바꿔도 이미 추가한 **Download
Job**에는 추가할 때 캡처한 저장 폴더·이름 규칙·**Metadata Sidecar**·Output
Mode가 재시작·재시도·처음부터 다시 받기 뒤에도 적용된다. 스키마 5 이하의
DB를 열면 기존 설정과 작업·완료 기록은 `folder`로 이어진다. 세 동시 한도 값은
스키마 7 이하의 DB를 열면 기본값(2·4·8)이 되고, `listingBatchPages`는 스키마 8
이하의 DB를 열면 기본값 10이 된다.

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
(`queued | resolving | downloading | paused | completed | failed | cancelled`).
Full serialization examples are locked by
`crates/engine/tests/engine/serialization_contract.rs`.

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

**모두 일시정지와 모두 재개**는 트레이 메뉴가 쓰는 엔진 동작이며 각각 SQLite
트랜잭션 하나로 처리한다(저장하지 못하면 어느 작업의 상태도 바뀌지 않는다).
`모두 일시정지`는 진행 중인 **Download Job**(`queued`, `resolving`,
`downloading`)을 모두 일시정지하며, 그 과정에서 기다리던 작업이 새로 시작되지
않고 이미 결과물을 옮기기 시작한 작업은 개별 일시정지와 같이 끝까지 마친다.
`모두 재개`는 `모두 일시정지`로 멈춘 작업만 원래 대기 순서로 되돌리고 사용자가
하나씩 일시정지한 작업은 그대로 두며, 이 구분은 앱을 다시 시작한 뒤에도
유지된다.

## Persistence and durability

- **Database**: `<data root>\hentaipaw.db` directly under the data root, using
  `rusqlite` 0.44 with bundled SQLite 3.55.0. Startup asserts SQLite is at least
  3.51.3.
- **Covers**: 표지는 `<data root>\covers\<Article id>`에 임시 파일로 다 쓴 뒤
  `sync`하고 이름을 바꾸는 원자적 쓰기로 저장한다. 저장 파일을 먼저 읽고 없을 때만
  받으며, 받지 못한 표지는 1분 안에 다시 요청하지 않는다. 요청은 앱 전체에서
  동시에 2개를 넘지 않고 같은 표지의 진행 중 요청은 하나로 합쳐지며, 표지
  전용 연결 조정자는 Slide와 연결 차례·재시도 예산을 나누지 않는다. 표지
  요청 실패는 Download Job·보류·인증 흐름을 바꾸지 않는다.
- **Connection settings**: foreign keys ON, 5-second busy timeout, and one
  mutex-serialized SQLite connection for every read and write. Database and
  folder-probe work runs on blocking threads (`spawn_blocking`), never on Tokio
  worker threads.
- **Journal mode**: `WAL` when the data root is on a local disk, `DELETE` when
  it is a UNC path or on a mapped network drive (`GetDriveTypeW` reports
  `DRIVE_REMOTE`).
- **Migrations**: 스키마 버전은 `PRAGMA user_version`에 저장하며(현재 `11`)
  `crates/engine/src/storage.rs`의 순서 있는 트랜잭션 마이그레이션 목록으로만
  바꾼다. 더 새 버전(또는 음수·알 수 없는 버전)의 데이터베이스는 SQLite가
  쓰기용으로 열기 전에 분명한 시작 오류로 거부하고 바이트를 수정하지 않는다.
  checkpoint되지 않은 WAL에만 커밋된 버전은 격리된 복사본으로 확인해 원본
  파일을 복구하거나 checkpoint하지 않는다.
- **Schema v11**: 현재 스키마의 테이블·열·제약은
  `crates/engine/src/storage.rs`의 `MIGRATION_*`와 `CURRENT_SCHEMA_VERSION`을
  기준으로 한다. 스키마 1의 `jobs`·`settings`·`completed_history`는
  마이그레이션 2–11에서 staging·검증 기록·**Metadata Sidecar** 설정·이름
  규칙·Output Mode·`outputArchive`·`job_slides`·**Force Re-download** 교체
  작업과 백업 기록(`pending_cleanup` 포함)·동시 처리 한도 세 설정·한 묶음의
  **Listing** 쪽 수 설정·프록시 설정·모두 일시정지로 멈췄는지 구분을 더한다.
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
- **Job endings and slots**: 작업이 완료되거나 실패하면 그 종료 상태(성공한
  종료에만 Completed History 기록도 포함)와 비워진 슬롯을 차지하는 모든 대기
  작업의 행을 하나의 트랜잭션으로 커밋한 뒤 스냅샷을 하나 발행한다. 동시에
  받는 작업 수는 설정값(기본 2, 1~5)이고, 한도를 내려도 이미 받고 있는 작업은
  멈추지 않으므로 그동안은 한도보다 많을 수 있다. 슬롯을 차지할 때는 같은
  Article에 다른 활성 작업이 있으면 대기 작업을 건너뛰므로, 영속화되지 않은
  종료 행을 복구해도 한 Article의 작업 두 개가 함께 시작되지 않는다.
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
  `queued`인 revision 0일 수도 있고 앞쪽 최대 `maxConcurrentJobs`개 작업이
  `resolving`/`downloading`인 더 뒤의 스냅샷일 수도 있다. 어느 경우에도 활성
  작업은 최대 `maxConcurrentJobs`개이며, 복구 패스는 제출 순서대로 빈 슬롯과
  Article당 하나 제한을 지키는 작업만 클레임한다. 모든 미완료 복구 작업은 `already_active`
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

구현한 것: 글에서 URL 찾기와 비슷하지만 다른 주소의 거부, 뷰어 URL 정규화, 한 번의
제출과 끝나지 않은 작업 안의 중복 제거, **Completed History** 중복 확인과 다시 받기,
**Listing**의 여러 쪽이나 쪽 범위를 모아 작품을 골라 추가하기, 언어로 거르기와 모르는
언어 확인, 설정한 수까지 **Download Job**과 **Slide**를 함께 받고 앱 전체 요청 수를
제한하는 스케줄링, SQLite 저장, 설정, **Completed History**, 위의 복구·종료
규칙을 따르는 제출과 종료의 트랜잭션, 시스템 트레이(닫기 보호·모두 일시정지·모두
재개)와 완료 알림.

아직 구현하지 않은 것: 클립보드 감시(#66).

작업은 `<캡처한 저장 폴더>\.hentaipaw-staging\<무작위 이름>`에 **Slide**를
`.part`로 써서 검증한 뒤 이름을 바꾸고, 완료되면 캡처한 Output Mode에 따라
`<캡처한 저장 폴더>\<이름>` 폴더나 `<이름>.cbz`로 덮어쓰지 않는 이름 바꾸기로
공개한다. 이미 있는 폴더·`.cbz`는 건드리지 않고 접미사 규칙으로 다음 이름을
쓰며, 실패하거나 취소된 작업의 staging 파일은 재시도·정리를 위해 남을 수
있다. CI on Windows runs the engine + shell tests, the
frontend test suite, the NSIS build, a smoke test of the raw executable, a
silent per-user NSIS install into a temporary directory, the same smoke against
the installed executable, and a silent uninstall.
