# Main window UX specification

- **대상 티켓:** Issue #3 (Walking Skeleton), **Issue #7 (작업별 일시정지·재개·취소·재시도·처음부터 다시 받기)**, **Issue #8 (보안 인증·네트워크 차단 때 대기열 보류)**, **Issue #11 (저장 형식과 완료 작업의 저장 위치 표시)**, **Issue #46 (서버 요청 제한 대기 표시)**, **Issue #20 (트레이와 종료 보호)**
- **Parent spec:** Issue #1
- **Platform:** Windows 10 and Windows 11 desktop (Tauri v2, React, TypeScript, Tailwind CSS)
- **화면 문구 규칙:** 한국어(`<html lang="ko">`)를 쓴다. 상태와 결과 설명은 `합니다체`(`-습니다`, `-입니다`)로 쓰고, 사용자가 할 일을 안내할 때는 `~해 주세요`를 쓴다. `~할 수 있습니다`는 실제 가능 여부나 선택 사항을 말할 때만 쓴다. 그 밖의 `해요체`(`-해요`, `-하세요`)와 `-하십시오`는 쓰지 않는다. 버튼·제목·상태는 짧은 명사형으로 쓰고, 치환 값 뒤에는 받침에 따라 달라지는 조사(`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`)를 붙이지 않는다. 오류 문구는 원인을 확신할 수 없으면 단정하지 않으며, 엔진 오류 문구와 오류 코드는 영어 그대로 둔다. 제목 표시줄과 헤더의 앱 이름 `HentaiPaw Downloader`는 번역하지 않는다.
- **Domain vocabulary:** Code and this document use the English canonical terms from `GLOSSARY.md` (**Article**, **Slide**, **Slide Sequence**, **Listing**, **Listing Candidate**, **Download Job**, **Completed History**, **Clearance Session**, **Output Mode**, **Metadata Sidecar**). All on-screen Korean text follows the Glossary-to-Korean display term table below.

This document is the shared baseline for the main window (originally built for Issue #3 and extended in Issue #7 for per-job controls, `paused`·`cancelled` states, and `article_changed`). Companion specifications extend or supersede specific regions:
- [settings.md](./settings.md) — **Issue #4**, **Issue #9**, **Issue #10**, **Issue #11**, **Issue #15**, **Issue #17**, **Issue #19** (헤더 `설정` 버튼, 설정 모달, `저장 폴더`, `저장 경로 이름 규칙`·경로 미리보기, `저장 형식`, `메타데이터 파일 저장`, `동시 다운로드`, `목록`, `프록시`, `storage_error` 처리).
- [clearance.md](./clearance.md) — **Issue #5**, **Issue #8** (헤더 `보안 인증` 배지, 상태 팝오버, 인증 창 규격, 대기열 보류 배너와의 역할 분담 및 자동 재개 문구·알림 조율).
- [url-intake.md](./url-intake.md) — **Issue #13** (multi-line `<textarea>` intake, `submit_text` summaries, removal of `invalid_article_url`, and browser drag-and-drop).
- [redownload.md](./redownload.md) — **Issue #12** (중복 확인 모달, 다시 받기 안내와 `다시 받기` 배지, 목록 정리, 설정 `완료 기록` 초기화, 완료 행 로컬 파일 삭제 — 확정(#12, 2026-12-28)).
- [queue.md](./queue.md) — **Issue #14** (상태 탭, 로컬 검색, 다운로드 속도, 폴더·파일 열기, URL 복사 — 확정(#14, 2026-12-29)), **Issue #41** (작업 행 표지 이미지 — 확정(#41, 2026-12-30)).
- [listing.md](./listing.md) — **Issue #16** (**Listing** 단일 페이지 선택 창, 작품 선택·다시 받기, 보류·오류 처리, 여러 목록 제출, 통합 제출 요약 — 확정(#16, 2026-12-30)).

Part 2 at the end tracks remaining future layout slots that are not yet designed.

---

## Korean display terminology (Glossary mapping)

**Status:** Approved by the user on 2026-12-25. Treat this table as fixed for Issue #3 and all later tickets.

Map every glossary term that appears on screen to one consistent Korean display term across Part 1 and Part 2. Do not edit `GLOSSARY.md`; English names remain the terms in code and engineering documents.

| Glossary term | Korean display term | Appears in | Reason |
| --- | --- | --- | --- |
| **Article** | `작품` | Part 1, Part 2 | Immediately understood by Korean comic and illustration downloader users; avoids forum connotations (`게시물`) and news jargon (`아티클`). |
| **Slide** | `이미지` | Part 1, Part 2 | Natural term for downloaded image files (counted with invariant unit `장`, such as `이미지 32장`); avoids PowerPoint connotations (`슬라이드`). |
| **Slide Sequence** | `이미지 구성` | Part 1, Part 2 | Conveys ordered images and revision identity without colliding with `목록` (**Listing**). |
| **Listing** | `목록` | Part 2 | Standard Korean desktop term for a browsable collection (artist, tag, search, or ranking view). |
| **Listing Candidate** | `작품` | Part 2 | Shares `작품` with **Article** because `선택 항목` reads as items already checked; phrase selection counts around it, such as `작품 40개 중 12개 선택`. |
| **Download Job** | `다운로드 작업` | Part 1, Part 2 | Standard Windows downloader label that separates queue entries from persistent **Completed History**. |
| **Completed History** | `완료 기록` | Part 2 | Clearly separates permanent duplicate tracking from the visible `다운로드 작업` list. |
| **Clearance Session** | `보안 인증` | Part 2 | Literal `클리어런스 세션` is opaque; `보안 인증` signals Cloudflare anti-bot verification without implying account login (`로그인`). |
| **Output Mode** | `저장 형식` | Part 2 | Familiar Windows save terminology covering folder and `.cbz` outputs without implying lossy image conversion (`변환 형식`). |
| **Metadata Sidecar** | `메타데이터 파일` | Part 2 | Literal `사이드카` is unfamiliar to desktop users; `메타데이터 파일` directly explains companion `ComicInfo.xml` and `info.json` files. |

---

## Part 1: Build now (Issue #3)

사용자가 **Article** URL이나 텍스트를 입력해 **Download Job**을 추가하고, 진행 상황 확인·작업별 제어(3-1절)·저장 위치 확인을 수행한다. 작업 행 표지 이미지는 [queue.md 10절](./queue.md#10-작업-행-표지-이미지)에서, 작업 제거와 **Completed History** 제어는 [redownload.md](./redownload.md)에서 확장한다.

### 1. Window geometry and regions

#### Window chrome and dimensions

- **Chrome:** Use the native Windows title bar (`decorations: true`) with window title `HentaiPaw Downloader`. Native chrome provides Windows Snap Layouts, system DPI scaling, standard minimize and close controls, and `Alt+Space` keyboard access without custom title-bar defects.
- **Default size:** `860 x 620` logical pixels (DIPs). This fits inside a `1920 x 1080` display at 150% DPI scaling (`1280 x 680` usable area) while showing long CJK titles, metadata, progress, and saved folder paths without cramping.
- **Minimum size:** `560 x 440` logical pixels. This fits inside a half-screen Snap Layout on a `1280`-wide logical display while keeping the input bar and **Download Job** rows readable.

#### Layout structure

Lock the document root (`html, body, #root`) to `height: 100vh` with `overflow: hidden` so the entire window never scrolls as one block. Stack three vertical regions (plus the conditional hold banner between Input bar and Main queue region) inside a flex column:

1. **Header bar (fixed height `44px`, non-scrolling).**
   - Background: `--bg-card`. Bottom border: `1px solid var(--border-subtle)`. Reserve the same `scrollbar-gutter: stable` space as the Main queue region so right edges stay aligned.
   - Left side: `<h1>` with text `HentaiPaw Downloader` (`text-title`).
   - Right side: Right-aligned flex container (`margin-left: auto`) holding the `보안 인증` badge button ([clearance.md](./clearance.md), Issue #5) and the `설정` button ([settings.md](./settings.md), Issue #4), with space between them reserved for the Part 2 clipboard toggle (#66).
2. **Input bar (auto height, non-scrolling).**
   - Background: `--bg-window`. Padding: `12px 16px`. Bottom border: `1px solid var(--border-subtle)`. Reserve `scrollbar-gutter: stable` to align with the Main queue region.
   - Contains the **Article** URL `<form>` with visible label `작품·목록 URL`, an auto-growing multi-line `<textarea>` (`flex: 1`, `min-width: 0`, `36px` to `116px` / 1–5 lines; see [url-intake.md](./url-intake.md)), a primary `다운로드` button (`height: 36px`, `min-width: 108px`, `white-space: nowrap`), and one inline helper, summary, or error slot directly beneath the input.
3. **대기열 보류 · 요청 제한 대기 배너 (조건부, 비스크롤, Issue #8 · #46).**
   - Input bar와 Main queue region 사이의 비스크롤 형제 영역(`shrink-0`, `scrollbar-gutter: stable`). 대기·진행 중인 **Download Job**이 1건 이상이고 대기열 보류(`EngineSnapshot.hold !== null`) 또는 최소 대기 시간을 넘는 요청 제한 대기가 있을 때 단일 배너 1개만 표시한다(3-2절 참조). 보류와 대기가 없거나 기다리는 작업이 없으면 DOM에서 생략한다.
4. **Main queue region (`flex: 1`, `min-height: 0`, vertically scrollable).**
   - Background: `--bg-window`. Scroll settings: `overflow-y: auto` and `scrollbar-gutter: stable`. Padding: `16px`.
   - Renders exactly one of four window states: initial loading, startup error, empty queue, or the **Download Job** list.

#### Resize and long-list behavior

- **Wide windows (`> 1152px` viewport width):** Keep backgrounds full-bleed and keep the vertical scrollbar at the right edge of the Main queue region. Center the inner column of the Header bar, Input bar, and Main queue region at `max-width: 1152px` (`1120px` content width plus `16px` horizontal padding on each side, `margin-inline: auto`). Centering prevents titles on the left and status badges on the right from drifting too far apart to scan on ultrawide monitors.
- **Narrow windows (`560px` to `680px`):** Keep the URL input and `다운로드` button on one horizontal line. Shrink the URL input (`min-width: 0`) while keeping the button at `108px` minimum width (`white-space: nowrap`). Inside each **Download Job** row, wrap the metadata line naturally (`flex-wrap: wrap`) and let the progress readout stack cleanly below the bar if needed, with zero horizontal overflow (`min-width: 0` on every flex child).
- **Long lists and ordering:** Keep the Header bar and Input bar pinned at the top while only the Main queue region scrolls. `EngineSnapshot.jobs` is guaranteed to be in submission order (oldest first, append-only, with no removal). Display it reversed (`[...snapshot.jobs].reverse()`) so the newest **Download Job** always appears at the top. Do not sort by `job.id`, because string IDs such as `job-10` sort out of numeric order.
- **Scroll preservation:** When a submission adds one or more new **Download Jobs**, scroll the Main queue region to `scrollTop = 0` so the newest job is immediately visible. When a submission adds zero jobs or background snapshot events update existing rows, never reset scroll position so inspecting older rows remains stable.

---

### 2. Submit interaction

> **Extended in Issue #13 ([url-intake.md](./url-intake.md)):** `submit_text({ input })` replaces `submit_article_url`, `<textarea id="article-url-input">` replaces the single-line `<input>`, `invalid_article_url` is removed, and window-level browser drag-and-drop uses the same intake path. See [url-intake.md](./url-intake.md) for auto-grow sizing, `Enter` / `Shift+Enter` / `Ctrl+Enter` and Korean IME rules, all 8 outcome summary sentences, input-retention rules, and drag-and-drop behavior.

Core shared rules that remain in force:

- **No client-side URL validation:** Do not validate hostnames or URL shapes in the frontend. Only check emptiness after `trim()` to disable `다운로드` and ignore empty submits.
- **No auto-submit on paste:** Pasting into `#article-url-input` inserts text without submitting automatically.
- **Snapshot isolation:** Incoming background snapshot events update the **Download Job** list only. They never overwrite `#article-url-input` or dismiss an active inline summary or error.
- **Pending submission state:** While `submit_text` is unresolved, keep `#article-url-input` `readOnly` (never `disabled`), disable `다운로드` (`추가 중...` with `12px` spinner, `min-width: 108px`, `white-space: nowrap`), set `aria-busy="true"` on the form, and ignore duplicate submissions.
- **Backend / IPC failure (when `submit_text` rejects):** Render the inline error block beneath the input with `role="alert"` and `id="article-url-error"` on the Korean message `<p>` only (`--status-failed-text`), keeping the secondary English technical line (`{code} · {message}` or raw IPC detail, `lang="en"`, `text-tech`, `--text-muted`) outside the alert. Fall back to `error.submit.unknown` for unrecognized `ErrorCode` values and `error.ipc.unavailable` for frontend IPC transport failures.

---

### 3. Window states and Download Job row states

#### Window-level states

Every startup and runtime window state is mutually exclusive inside the Main queue region:

| Window state | When active | What is shown | What the user can do next |
| --- | --- | --- | --- |
| **Initial loading** (`booting`) | App mounted and initial list command is pending. | Header bar is visible. Input bar is disabled (`#article-url-input` and `다운로드` both disabled). Main queue region shows a centered muted status line: `다운로드 작업을 불러오는 중...` (`aria-busy="true"`). | Wait for the initial list response to resolve. |
| **Backend unreachable at start** (`startup_error`) | Initial `list_jobs` IPC call fails or rejects (frontend-side transport failure, not an `ErrorCode`). | Header bar is visible. Input bar stays disabled. Main queue region shows a centered card (`max-width: 440px`, `--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`, `padding: 24px`, `role="alert"`) with heading `다운로더에 연결할 수 없습니다`, body `시작할 때 백그라운드 서비스가 응답하지 않았습니다.`, optional secondary technical detail block (`--bg-subtle`, `text-tech`, `--text-muted`, `lang="en"`) showing the raw IPC error message when present, and primary button `다시 연결` (`min-width: 112px`, `white-space: nowrap`, changes to `연결 중...` and disables while retrying). | Click `다시 연결` (or press `Enter`) to re-attempt startup load, or close the window. |
| **빈 대기열** (`empty`) | 초기 불러오기가 끝났고 `EngineSnapshot.jobs`에 **Download Job**이 0건일 때. | Header bar와 활성화된 초점 상태의 Input bar. Main queue 영역 가운데에 카드(`max-width: 440px`, `--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`, `padding: 24px`)를 두고 제목 `다운로드 작업이 없습니다`, 본문 `위 입력란에 작품이나 목록 URL, 또는 글을 붙여넣고 '다운로드'를 누르거나, 브라우저 링크를 창에 끌어다 놓으면 이미지가 저장됩니다.` *(Issue #11에서 갱신)* 를 표시한다. 기본 저장 폴더 경로는 여기에 표시하지 않는다(9절 참조). | **Article** URL이나 글을 붙여넣고 `Enter`·`다운로드`를 누르거나, 브라우저 링크를 창에 끌어다 놓기. |
| **Populated queue** (`populated`) | `EngineSnapshot.jobs`에 **Download Job**이 1개 이상 있을 때. | Header bar와 활성화된 Input bar(보류 중이면 사이에 보류 배너 표시). Main queue 영역 안에는 상단 요약 줄을 둔다(*Issue #14에서 상태 탭·검색·`완료 항목 비우기` 도구 모음으로 대체 — [queue.md](./queue.md) 참조*). 바로 아래 둥근 카드 컨테이너(`--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`) 안에 `1px solid var(--border-subtle)`로 구분된 `<ul role="list">`를 두고 `job.id` 키, 최신순으로 표시한다. | 진행률 확인, 탭·검색 필터링, 작업별 일시정지·재개·취소·재시도·처음부터 다시 받기, 폴더·파일 열기·URL 복사, 보류 해제 대기·인증 창 열기, 목록 스크롤, 새 **Article** URL 추가. |

#### Download Job row layout and metadata selection

각 **Download Job**은 `<li role="listitem" tabIndex={-1}>`(React key: `job.id`, `padding: 12px 16px`, 가로 플렉스 컨테이너 — 왼쪽에 `48 × 68px` 표지 썸네일과 `12px` 간격이 붙음, [queue.md 10절](./queue.md#10-작업-행-표지-이미지))로 렌더링하며, 내부 텍스트 열(`flex: 1; min-width: 0`)은 세 줄과 선택적 인라인 보조 영역으로 구성한다.

1. **Row 1 (제목과 상태 배지 — 동작 버튼을 넣지 않음):** 왼쪽은 **Article** 제목(`text-row-title`, `flex: 1`, `min-width: 0`, `cancelled`일 때만 `--text-secondary`로 차분하게 구분). 제목 우선순위는 (1) `metadata.title`이 비어 있지 않으면 사이트 원문 그대로, (2) `작품 #{articleId}`(`row.articleIdFallback`, `title` 툴팁에 `sourceUrl`). 오른쪽은 명시적 한국어 상태 배지(`text-badge`, `flex-shrink: 0`, `white-space: nowrap`)만 둔다. 동작 버튼을 Row 1에 넣지 않아 최소 창 너비(`560px`)와 #41 표지 썸네일(`48px`)이 함께 놓여도 제목과 배지가 절대 밀리지 않는다.
2. **Row 2 (보조 메타데이터 + 행 동작 자리):** 가로 줄바꿈 플렉스(`display: flex; flex-wrap: wrap; align-items: center; gap: 6px 12px; margin-top: 4px;`).
   - **왼쪽 메타데이터(`flex: 1 1 auto; min-width: 0`, `text-meta`):** `metadata`가 있으면 작가(`metadata.artists`, 없으면 `metadata.groups`의 `TagRef.name` 원문), 가운뎃점(`·`, `aria-hidden="true"`), 언어 배지(`mapped`, `unrecognized`, `missing`), 작품 번호(`#{articleId}`, 고정폭 숫자)를 `flex-wrap: wrap`으로 표시한다. `metadata`가 없으면 `queued`는 `작품 정보 확인 대기 중`, `resolving`은 `작품 정보와 이미지 구성을 확인하는 중...`, `paused`·`failed`·`cancelled`는 `sourceUrl`을 고정폭(`--text-muted`, `word-break: break-all`)으로 표시한다.
   - **표시·생략 규칙:** `title`, `artists`(없으면 `groups`), `language`만 텍스트로 표시하고(표지 이미지는 왼쪽 썸네일로 표시 — [queue.md 10절](./queue.md#10-작업-행-표지-이미지)), `parodies`, `characters`, `tags`, `category`, 원시 `coverUrl` 문자열, `groups`(`artists`가 있을 때)는 생략한다.
   - **오른쪽 행 동작 슬롯(`margin-left: auto; display: flex; flex-wrap: wrap; align-items: center; gap: 6px; flex-shrink: 0;`):** 상태에 맞는 동작 버튼이 있을 때만 렌더링한다(3-1절 참조). 기본 창(`860px`)에서는 메타데이터 오른쪽 빈 공간에 같은 줄로 놓여 행 높이가 늘어나지 않고, 폭이 좁은 창(`560px`)에서 메타데이터나 동작 버튼이 길어지면 자연스럽게 다음 줄 오른쪽 정렬로 내려가 가로 넘침을 막는다.
3. **Row 3 (진행률 또는 결과):** 작업 상태에 맞춘 전체 너비 줄(`margin-top: 8px`).
4. **Row 4 (선택적 인라인 확인·오류 자리, 평소에는 렌더링하지 않음):** 받아 둔 이미지가 있는 작업의 취소 확인 막대(`.confirm-bar`)나 작업 제어 명령 거부 오류 상자(`.callout`)가 열렸을 때만 Row 3 바로 아래(`margin-top: 8px`)에 표시한다.

#### 전체 일곱 가지 Download Job 행 상태

*(대기열 보류 배너가 보일 때 `resolving`·`downloading` 행과 수량 있음·`completed > 0` `queued` 행의 비활성 보류 표시는 3-2절을 따른다.)*

| 상태 | 상태 배지 (색상) | Row 1 (제목) | Row 2 (메타데이터 · 오른쪽 동작) | Row 3 (진행률 또는 결과) | 다음 행동 |
| --- | --- | --- | --- | --- | --- |
| **`queued`** | `대기 중` (`--status-queued-bg` / `--status-queued-text`) | `metadata.title` 원문 또는 `작품 #{articleId}`. | `metadata`가 있으면 메타데이터, 없으면 `작품 정보 확인 대기 중` (`--text-muted`). 동작: `일시정지`, `취소`. | 전체 수량 있음(`total > 0`)이고 `completed > 0`이면 `downloading`과 같은 `4px` 확정 진행 막대(`width: {percent}%`, `--progress-fill`) + 오른쪽 `이미지 {completed} / {total} · {percent}%` (`--text-secondary`, 대기 상태는 배지로 구분). 그 밖의 `queued`는 빈 `4px` 진행 막대(`--progress-track`, 0% 채움) + 오른쪽 `대기 중` (`--text-muted`). | 차례를 기다리거나 `일시정지`·`취소`. |
| **`resolving`** | `확인 중` (`--status-active-bg` / `--status-active-text`) | `metadata.title` 원문 또는 `작품 #{articleId}`. | `metadata`가 있으면 메타데이터, 없으면 `작품 정보와 이미지 구성을 확인하는 중...` (`--text-secondary`). 동작: `일시정지`, `취소`. | `4px` 미확정 진행 막대(흐르는 `--progress-fill`, 모션 감소 시 정지 대각선 줄무늬) + 오른쪽 `작품 확인 중...`. | 확인 완료를 기다리거나 `일시정지`·`취소`. |
| **`downloading` (전체 수량 미정)** | `다운로드 중` (`--status-active-bg` / `--status-active-text`) | `metadata.title` 원문 또는 `작품 #{articleId}`. | 작가, 언어 배지, `#{articleId}`. 동작: `일시정지`, `취소`. | `progress.total`이 `null` 또는 `<= 0`일 때. `4px` 미확정 진행 막대 + 오른쪽 고정폭 숫자 문구: `completed === 0`이면 `다운로드 시작 중...`, `>= 1`이면 `이미지 {completed}장 다운로드됨`. `0 / 0`, `0%`, `NaN%` 금지. | 진행 확인 또는 `일시정지`·`취소`. |
| **`downloading` (전체 수량 있음)** | `다운로드 중` (`--status-active-bg` / `--status-active-text`) | `metadata.title` 원문 또는 `작품 #{articleId}`. | 작가, 언어 배지, `#{articleId}`. 동작: `일시정지`, `취소`. | `progress.total > 0`일 때. `4px` 확정 진행 막대(`width: {percent}%`, `--progress-fill`) + 오른쪽 고정폭 숫자(`min-width: 164px`, `white-space: nowrap`): `이미지 {completed} / {total} · {percent}%`. `completed`를 `[0, total]`로 제한하고 `Math.floor((completed / total) * 100)`으로 계산. `.cbz`를 만들고 검증하는 동안에도 별도 상태나 진행률을 두지 않고 이미지 수가 모두 찬 `다운로드 중`으로 유지한다(계약 범위). | 진행 확인 또는 `일시정지`·`취소`. |
| **`paused`** | `일시정지` (`--status-warn-bg` / `--status-warn-text`) | `metadata.title` 원문 또는 `작품 #{articleId}`. | `metadata`가 있으면 메타데이터, 없으면 `sourceUrl`(고정폭, `--text-muted`, `word-break: break-all`). 동작: `재개`, `취소`. | **움직이지 않는 정지 상태** `4px` 진행 막대(채움 색 `--status-warn-border`, 고대비 `ButtonText`).<br>• **전체 수량 있음(`total > 0`):** `{percent}%` 확정 채움 + 오른쪽 `이미지 {completed} / {total} · {percent}%` (`--text-secondary`).<br>• **전체 수량 미정 + `completed > 0`:** 정지된 `45deg` 대각선 줄무늬(`--status-warn-border` / `--progress-track`, 애니메이션 없음) + 오른쪽 `이미지 {completed}장 다운로드됨` (`--text-secondary`).<br>• **전체 수량 미정 + `completed === 0`:** 빈 `0%` 트랙 + 오른쪽 `일시정지됨` (`--text-muted`).<br>앱을 다시 켜도 `paused` 상태와 받아 둔 이미지 수가 그대로 유지된다. | `재개`로 이어받거나 `취소`. |
| **`completed`** | `완료` (`--status-done-bg` / `--status-done-text`) | `metadata.title` 원문 또는 `작품 #{articleId}`. | 작가, 언어 배지, `#{articleId}`. 동작: 없음(#7·#11 범위). | 진행 막대 제거. 왼쪽(`flex: 1; min-width: 0`)에는 만든 결과물의 저장 위치를 표시한다(Issue #11):<br>• **`outputFolder`만 있음:** `저장 위치:` + `<code dir="ltr" class="path">{outputFolder}</code>`<br>• **`outputArchive`만 있음:** `저장 위치:` + `<code dir="ltr" class="path">{outputArchive}</code>`<br>• **둘 다 있음:** 폴더와 `.cbz` 파일은 같은 위치에서 항상 같은 이름을 쓰므로 행이 길어지지 않게 `저장 위치:` + `<code dir="ltr" class="path">{outputFolder}</code>` 뒤에 인라인 `(+ .cbz)`(`completed.bothSuffix`, `--text-secondary`, `whitespace-nowrap`, `margin-left: 4px`, `title={outputArchive}`, 시각 표시는 `aria-hidden="true"`로 두고 `.sr-only`에 `같은 위치에 같은 이름의 .cbz 파일 함께 저장됨` 제공)를 붙인다.<br>• **둘 다 `null`:** `저장 위치 없음` (`completed.noLocation`, `--text-muted`, [redownload.md](./redownload.md#5-로컬-파일-삭제-완료된-작업마다) 참고).<br>오른쪽(`flex-shrink: 0`): `이미지 {count}장` (`--text-secondary`). | 경로를 클릭해 `Ctrl+C`로 복사(둘 다 있을 때 `(+ .cbz)`에 마우스를 올리면 `.cbz` 전체 경로 확인). |
| **`failed`** | `실패` (`--status-failed-bg` / `--status-failed-text`) | `metadata.title` 원문 또는 `작품 #{articleId}`. | `metadata`가 있으면 메타데이터, 없으면 `sourceUrl`(고정폭, `--text-muted`, `word-break: break-all`). 동작: `error?.code === 'article_changed'`이면 **`처음부터 다시 받기`**, 그 외에는 **`재시도`**. | 인라인 오류 상자(`.callout`, `--status-failed-bg`, 왼쪽 직선 `3px` `--status-failed-border`): (1) 7절 표에서 `error.code`로 찾은 한국어 문구(`--status-failed-text`, weight `500`), (2) 선택적 한국어 맥락 줄(`--text-secondary`): `error.slideIndex`가 있으면 `오류 위치: 이미지 #{slideIndex}`, `progress.completed > 0`이면 ` · `로 이어 부분 진행(`이미지 {total}장 중 {completed}장 저장 후 중단됨` 또는 `이미지 {completed}장 저장 후 중단됨`), `progress.completed > 0`이고 `outputFolder` 또는 `outputArchive`가 있으면 `completed`와 같은 규칙으로 저장 위치 표시(단, 현재 엔진 계약상 공개 전에 실패한 작업—`.cbz` 생성·검증 실패와 `article_changed` 포함—은 `outputFolder === null`이고 `outputArchive === null`이므로 저장 위치가 나오지 않는다), `error.path`가 있으면 `문제 경로:` 줄, (3) 보조 영문 기술 상세(`text-tech`, `--font-mono`, `--text-muted`, `lang="en"`): `{code} · {message}`. | 오류를 확인한 뒤 `재시도`(이어받기) 또는 `article_changed`일 때 `처음부터 다시 받기`. |
| **`cancelled`** | `취소` (`--bg-subtle` / `--text-muted`, `1px solid var(--border-subtle)`) | `metadata.title` 원문 또는 `작품 #{articleId}` (`--text-secondary`). | `metadata`가 있으면 메타데이터, 없으면 `sourceUrl`(고정폭, `--text-muted`, `word-break: break-all`). 동작: 없음(#7 범위). | 진행 막대와 받은 이미지 수를 표시하지 않는다(임시 파일이 삭제됨). 차분한 1줄 안내(`--text-muted`): `취소한 작업입니다. 다시 받으려면 작품 URL을 추가해 주세요.` | 필요하면 상단 입력란에 같은 작품 URL을 다시 추가. |

### 3-1. 작업별 제어 동작 (Issue #7)

이슈 #7은 개별 **Download Job**의 `일시정지`, `재개`, `취소`, `재시도`, `처음부터 다시 받기`만 제공한다. 모두 일시정지(#20), 대기열 보류(#8), 목록에서 제거(#12), 폴더·파일 열기·URL 복사(#14, [queue.md](./queue.md)), 다중 선택, 순서 바꾸기는 이 티켓 범위가 아니므로 넣지 않는다.

#### 행 동작의 상태별 표시와 순서

| `job.status` (조건) | 표시 동작 (왼쪽 → 오른쪽) | Tauri 명령 | 비고 |
| --- | --- | --- | --- |
| `queued`, `resolving`, `downloading` | `일시정지`, `취소` | `pause_job`, `cancel_job` | 제어 동작을 왼쪽, 중단 동작(`취소`)을 오른쪽에 둔다. |
| `paused` | `재개`, `취소` | `resume_job`, `cancel_job` | `일시정지` 자리가 그대로 `재개`로 바뀐다. |
| `failed` (`error?.code !== 'article_changed'`) | `재시도` | `retry_job` | 검증된 **Slide**는 유지하고 누락분만 이어받는다. `취소`는 표시하지 않는다. |
| `failed` (`error?.code === 'article_changed'`) | `처음부터 다시 받기` | `start_over_job` | `재시도` 대신 표시한다. 저장된 진행과 임시 파일을 버리고 새로 받는다. |
| `completed`, `cancelled` | 없음 | — | #7에서는 동작 슬롯을 렌더링하지 않는다. |

- **버튼 모양과 크기:** 모든 기본 행 동작 버튼은 `height: 28px`, `padding: 0 10px`, `text-meta` (`12px`, `font-weight: 500`), `--radius-md` (`6px`), `white-space: nowrap`의 보조 버튼 스타일(`--bg-card`, `--text-primary`, `1px solid var(--border-control)`, 호버 `--bg-hover`, 비활성 `--disabled-bg`·`--disabled-text`·`--border-subtle`)을 쓴다. 아이콘 전용 대신 명시적 한국어 글자를 써서 `취소`와 #12 `목록에서 제거`, `재시도`와 `처음부터 다시 받기`가 시각적으로 혼동되지 않게 하고, 목록 안에서 강한 파란색·빨간색 채움이 과도하게 반복되지 않게 한다.
- **최소 창 너비(`560 × 440`)와 #14·#41 확장 여지 검증:**
  - `560px` 창에서 스크롤바 여백(`~17px`), 외부 패딩(`32px`), 카드 테두리(`2px`), 행 패딩(`32px`)을 뺀 행 전체 내부 폭은 **`477px`**이다(#41의 왼쪽 `48px` 표지 썸네일과 `12px` 간격을 빼면 **`417px`**).
  - Row 1에는 제목과 상태 배지(`최대 ~76px`)만 두므로, 제목은 `560px` 창에서 `~389px`(썸네일 포함 시 `~329px`)을 온전히 쓰고 배지가 밀리지 않는다.
  - Row 2의 버튼 묶음 폭은 `일시정지` + `취소` 약 `116px`, `재개` + `취소` 약 `94px`, `재시도` 약 `56px`, `처음부터 다시 받기` 약 `122px`이다. 기본 창(`860px`, 행 폭 `~777px`)에서는 메타데이터 오른쪽 같은 줄에 여유 있게 들어가며, `560px` 창에서 메타데이터가 길거나 125% 확대 시에는 Row 2의 `flex-wrap: wrap`과 동작 그룹의 `margin-left: auto`로 다음 줄 오른쪽 정렬로 자연스럽게 내려간다.
  - **#12·#14 확장 규칙:** 후속 #12(`파일 삭제`·`목록에서 제거`, [redownload.md](./redownload.md))와 #14(`폴더 열기`/`파일 열기`·`URL 복사`, [queue.md 4절](./queue.md#4-행-동작-배치와-최소-창-폭-검증))의 최종 버튼 순서와 `560px` 폭 검증은 [queue.md](./queue.md)를 따른다.

#### 취소 확인 (`progress.completed > 0`)

- **확인 방식 선택 이유:** 받아 둔 이미지가 있는 작업을 취소하면 임시 파일이 지워지고 되돌릴 수 없지만, 별도 모달 대화상자나 OS `confirm()`을 띄우면 다른 작업의 실시간 진행이 가려지거나 이벤트 루프가 멈추고 설정 모달과 중첩 문제가 생긴다. 따라서 [settings.md](./settings.md#unsaved-changes-when-closing)의 `confirmingDiscard`와 같은 **행 내부 인라인 경고 확인 막대(`.confirm-bar`)**를 쓴다. 창을 잠그지 않고 해당 작업의 제목·실시간 진행률 바로 아래에서 맥락을 보며 한 번 더 확인받을 수 있는 가장 가벼운 방식이다.
- **분기 조건:**
  - **`job.progress.completed === 0`:** 확인 없이 즉시 `cancel_job({ jobId })`를 호출한다.
  - **`job.progress.completed > 0`:** 즉시 취소하지 않고 해당 행의 `confirmingCancel` 상태를 연다(작업을 임의로 일시정지하지 않는다). 화면 전체에서 `confirmingCancel`은 한 번에 최대 한 행만 연다(다른 행의 `취소`를 누르면 이전 행의 확인 막대는 닫힌다).
- **모양과 배치:** 해당 행의 Row 3 바로 아래(`margin-top: 8px`)에 인라인 경고 막대(`.confirm-bar`, `background: var(--status-warn-bg)`, `border: 1px solid var(--status-warn-border)`, `border-radius: var(--radius-sm)`, `padding: 8px 10px`, `display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 12px`)를 표시한다.
  - **왼쪽 경고 문구:** `<p role="alert" class="text-meta font-medium text-warn-text">취소하면 지금까지 받은 이미지를 지웁니다. 되돌릴 수 없습니다.</p>`
    - 진행 중인 작업은 확인 막대가 열린 동안에도 초당 여러 번 `progress.completed`가 증가한다. 경고 문구에 실시간 수치를 넣으면 매 틱마다 `role="alert"`가 반복 낭독되므로 수치를 넣지 않는다(정확한 실시간 이미지 수는 바로 위 Row 3에서 보인다).
  - **오른쪽 버튼 묶음(`display: flex; gap: 8px; flex-shrink: 0; margin-left: auto;`):**
    1. 보조 버튼 **`작업 유지`** (`height: 28px`, `padding: 0 10px`, `--bg-card`, `--text-primary`, `1px solid var(--border-control)`) — 확인 막대가 열리면 즉시 이 버튼으로 초점을 옮긴다(안전 기본값).
    2. 위험 버튼 **`이미지 지우고 취소`** (`height: 28px`, `padding: 0 10px`, `--status-failed-bg`, `--status-failed-text`, `1px solid var(--status-failed-border)`, 호버 `--danger-hover-bg`, `text-meta`, `font-weight: 500`).
  - **좁은 `560px` 창:** 문구와 두 버튼(합계 약 `204px`)이 한 줄에 안 들어가면 문구가 1줄, 오른쪽 정렬된 두 버튼이 2줄로 깔끔하게 접힌다.
- **확인 막대 닫힘 조건:**
  1. `작업 유지` 클릭 또는 `Escape`(대기 중이 아니고 IME 비조합, 설정·보안 인증 팝오버 닫힘) → 닫는다. 초점이 확인 막대 안에 있었으면 그 행의 `취소` 버튼으로 되돌린다.
  2. 해당 행의 `취소` 버튼(`aria-expanded="true"`)을 다시 클릭 → 닫고 초점을 `취소` 버튼에 유지한다.
  3. 해당 행에서 `일시정지` 또는 `재개`를 실행하거나, 다른 행의 취소 확인을 열거나, 설정 모달을 열거나, `Ctrl+L`을 누를 때 → 닫는다.
  4. **확인하는 동안 작업 상태가 `completed`, `failed`, `cancelled`로 바뀐 경우:** 실시간 스냅샷은 확인 중에도 계속 반영된다. `cancel_job`이 더 이상 통하지 않는 상태(`completed`, `failed`, `cancelled`)가 도착하는 즉시 확인 막대를 자동으로 닫는다. 이때 초점이 확인 막대 안에 있었으면 `failed`는 새 동작 버튼(`재시도` 또는 `처음부터 다시 받기`)으로, `completed`·`cancelled`는 해당 행의 `<li tabIndex={-1}>`로 옮겨 초점이 `<body>`로 떨어지지 않게 한다(초점이 다른 곳에 있었으면 뺏지 않는다). 화면 낭독기에는 기존 `완료`/`실패` 알림이 자연스럽게 읽히므로 확인 닫힘을 따로 중복 알림하지 않는다.
  5. **`이미지 지우고 취소`를 누른 순간 완료와 경합한 경우(계약 10):** `cancel_job` 응답 스냅샷의 최종 상태를 진실로 따른다. 최종 상태가 `completed`이면 취소 알림을 내지 않고 완료 결과를 그대로 표시한다.

#### 응답 대기 중 버튼 상태와 동작 실패 처리

- **행별 독립 대기 상태 (`pendingAction`):** 명령 응답 대기 상태는 전체 목록이 아니라 **`job.id` 단위**로 관리한다. 한 행의 명령이 진행 중이어도 다른 행의 버튼, 입력란, 헤더 버튼은 그대로 쓸 수 있다.
  - **누른 버튼:** `12px` `.spinner`(`aria-hidden="true"`, 모션 감소 시 정지)와 대기 문구(`일시정지 중...`, `재개 중...`, `취소 중...`, `재시도 중...`, `다시 시작 중...`)로 바꾸고, HTML `disabled` 대신 **`aria-disabled="true"`와 `aria-busy="true"`**를 설정해 초점이 유실되지 않게 하며 중복 클릭·키 입력을 무시한다.
  - **같은 행의 나머지 버튼:** `일시정지` 대기 중 `취소` 버튼, 또는 확인 막대에서 `이미지 지우고 취소` 대기 중 `작업 유지`·Row 2 버튼들은 HTML `disabled`로 비활성화해 같은 작업에 상충하는 명령이 겹치지 않게 한다. 확인 막대에서 `cancel_job` 응답을 기다리는 동안에는 `Escape`도 무시한다.
- **명령 거부 시(`storage_error`, 알 수 없는 `ErrorCode`, 프런트엔드 IPC 오류):**
  - 작업은 원래 상태로 남는다(계약 4). 해당 행의 맨 아래(Row 3 또는 `Failure` 상자 아래, `margin-top: 8px`)에 표준 `.callout` 인라인 오류 상자를 표시한다.
  - **내부 구성:** 오른쪽 위에 닫기 아이콘 버튼(`×`, `width: 24px`, `height: 24px`, `aria-label="오류 닫기: {title}"`, `title="오류 닫기"`)을 둔다.
    - 한국어 문구 `<p key={actionErrorId} role="alert" class="font-medium text-failed-text">` — 거부될 때마다 `key`를 증가시켜 같은 오류가 반복돼도 다시 읽히게 한다. 단, 설정 모달이 열려 메인 창이 `inert`인 동안 도착한 거부는 `role="alert"`를 생략하고 공유 `role="status"` 지연 큐에 `sr.jobActionFailed`를 넣는다.
      - `storage_error` → `작업 상태를 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` (`error.jobAction.storage`)
      - 알 수 없는 미래 `ErrorCode` → `알 수 없는 오류로 요청을 처리하지 못했습니다.` (`error.jobAction.unknown`)
      - 프런트엔드 IPC 오류(`EngineError` 아님) → `다운로더 서비스가 응답하지 않습니다.` (`error.ipc.unavailable`)
    - `role="alert"` 바깥: `error.path`가 있으면 `문제 경로:`(`failed.pathLabel`) + `<code class="path">`, 그리고 영문 기술 상세 `{code} · {message}`(또는 원시 IPC 메시지, `lang="en"`, `text-tech`, `--text-muted`).
  - **초점 처리:** 확인 막대에서 `cancel_job`이 거부되면 확인 막대를 닫고 오류 상자를 띄운 뒤 해당 행의 `취소` 버튼으로 초점을 되돌린다. 그 밖의 버튼은 상태가 그대로 남아 있으므로 눌렀던 버튼에 초점을 유지한다.
  - **오류 해제 시점:** (1) `오류 닫기`(`×`) 클릭(초점을 해당 행의 첫 동작 버튼으로, 없으면 `<li tabIndex={-1}>`로 이동), (2) 해당 행에서 새 동작 실행, (3) 이후 스냅샷에서 해당 작업의 `status`가 바뀔 때. 같은 상태 안의 진행률 숫자 갱신만으로는 오류를 지우지 않는다.

---

### 3-2. 대기열 보류 배너와 보류 중인 작업 표시 (Issue #8)

보안 인증이 필요하거나 서버 연결 수립이 계속 실패하면 엔진은 **Download Job**을 실패시키지 않고 대기열 전체에 단일 보류(`EngineSnapshot.hold`)를 건다. 보류가 풀리면 기다리던 작업이 사용자 조작 없이 이어진다.

#### 표시 조건과 단일 보류 원칙

- **한 번에 최대 하나:** `EngineSnapshot.hold`는 `null`, `{ kind: 'clearanceRequired', rejected: boolean }`, `{ kind: 'networkBlocked' }` 중 하나다.
- **활성 작업이 없으면 표시하지 않음:** `hasActiveJobs = jobs.some((job) => job.status === 'queued' || job.status === 'resolving' || job.status === 'downloading')`일 때만 보류를 화면에 노출한다(`visibleHold = phase === 'ready' && hasActiveJobs ? snapshot.hold : null`). 빈 대기열이거나 모든 작업이 `paused`·`completed`·`failed`·`cancelled` 상태이면 `snapshot.hold`와 관계없이 배너를 숨긴다.

#### 배치, 크기, `560 × 440` 최소 창 보장

- **위치:** `<main>` 안에서 입력 영역(`<section aria-label="작품·목록 URL 입력">`) 바로 아래, 작업 목록 영역(`<section aria-labelledby="queue-heading">`) 바로 위의 비스크롤 형제 요소(`<section id="queue-hold-banner" role="region" aria-labelledby="queue-hold-title">`, `flex-shrink: 0`)로 둔다.
- **외곽과 정렬:** 전체 폭 배경(`--status-warn-bg`, `--status-failed-bg`, `--status-active-bg` 중 하나)과 하단 경계선(`1px solid` 대응 테두리 색), 그리고 `[scrollbar-gutter:stable]`을 설정해 오른쪽 끝을 Header bar·Input bar·Main queue와 맞춘다. 내부 컨테이너는 다른 영역과 같은 `max-width: 1152px; margin-inline: auto; padding: 8px 16px;`를 쓴다.
- **내부 구성:**
  - **주 행:** `display: flex; flex-wrap: wrap; align-items: center; gap: 8px 12px;`.
    - **왼쪽 안내 묶음 (`display: flex; align-items: flex-start; gap: 8px; flex: 1 1 260px; min-width: 0;`):** 상태별 고유 아이콘(`14 × 14px` SVG 또는 `12 × 12px` `.spinner`, 모두 `aria-hidden="true"`, `flex-shrink: 0`, `margin-top: 2px`) + 텍스트 열(`min-width: 0; flex: 1;`): 제목(`<h2 id="queue-hold-title" class="text-meta font-semibold">` — `12px / 18px`)과 1–2줄 짧은 안내 문단(`text-meta`, `12px / 19px`, `--text-secondary`).
    - **오른쪽 동작 자리 (`margin-left: auto; flex-shrink: 0;`):** `clearanceRequired` 보류에서만 단일 `compactPrimaryButton`(`height: 32px`, `padding: 0 12px`, `text-meta`, `font-weight: 500`, `white-space: nowrap`)을 둔다. `networkBlocked` 보류에서는 동작 자리를 렌더링하지 않는다(바로 다시 확인하는 버튼 금지).
  - **선택적 오류 행 (`open_clearance_window` 거부 시에만 표시):** 배너의 동작 버튼을 눌러 거부되었을 때만 주 행 바로 아래(`margin-top: 8px`)에 표준 `.callout` 인라인 오류 상자를 표시한다(아래 거부 처리 규칙 참조).
- **`560 × 440` 최소 창 검증:**
  - `560px` 너비에서 스크롤바 여백(`~17px`)과 좌우 패딩(`32px`)을 뺀 배너 내부 가용 폭은 **`511px`**이다.
  - `networkBlocked`(버튼 없음): 텍스트 열이 `487px`를 써서 제목 1줄 + 본문 2줄 + 상하 패딩 `16px` = 약 **`72px`**.
  - `clearanceRequired`(버튼 포함): `인증 창 열기`·`인증 창 다시 열기`(약 `100–124px`) 옆에서 텍스트 열이 `351–375px`를 써서 제목 1줄 + 본문 2줄 = 약 **`72px`**(가장 긴 `인증 창 앞으로 가져오기` 약 `148px`가 줄바꿈돼도 약 `104px` 이내).
  - 최소 창 높이 `440px`에서 헤더(`44px`) + 1줄 입력 영역(`~110px`) + 보류 배너(`~72px`)를 빼도 작업 목록 스크롤 영역에 약 **`214px`**(요약 줄과 패딩 제외 약 `150px`, 작업 행 1.5–2개)가 남아 스크롤과 행 제어가 충분히 가능하다.

#### 세 가지 보류 상태와 `ClearanceStatus` 연계 표시

색만으로 구분하지 않고 **고유 아이콘 + 명시적 제목 + 본문 + 버튼 유무**를 함께 조합한다. 새 색 토큰은 추가하지 않는다.

| 보류 · `ClearanceStatus` 조합 | 아이콘 (`aria-hidden="true"`) | 배경 / 제목 색 / 하단 테두리 | 제목 (`#queue-hold-title`) | 본문 안내 (`--text-secondary`) | 오른쪽 버튼 (`compactPrimaryButton`) |
| --- | --- | --- | --- | --- | --- |
| **`clearanceRequired` (`rejected: false`)** + 창 미열림 (`idle`·`required`·`ready`) | `14×14` 느낌표 삼각형 (`--status-warn-text`) | `--status-warn-bg` / `--status-warn-text` / `--status-warn-border` | `보안 인증 필요` | `사이트에서 보안 인증을 요청해 다운로드를 보류했습니다. 인증을 마치면 자동으로 이어집니다.` | `인증 창 열기` (`clearance.action.open`) |
| **`clearanceRequired` (`rejected: false` 또는 `true`)** + **`verifying`** (창 이미 열림) | `14×14` 외부 창 아이콘 (`--status-active-text`) | `--status-active-bg` / `--status-active-text` / `--accent` | `보안 인증 진행 중` | `열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 다운로드가 자동으로 이어집니다.` | `인증 창 앞으로 가져오기` (`clearance.action.focus`) |
| **`clearanceRequired` (`rejected: false` 또는 `true`)** + **`checking`** (결과 확인 중) | `12×12` `.spinner` (`--status-active-text`, 모션 감소 시 정지) | `--status-active-bg` / `--status-active-text` / `--accent` | `보안 인증 확인 중` | `보안 인증 결과를 확인하는 중입니다. 통과하면 다운로드가 자동으로 이어집니다.` | `확인 중...` (`clearance.action.checking`, `12px` `.spinner`, `aria-disabled="true"`, `aria-busy="true"`, 클릭 무시) |
| **`clearanceRequired` (`rejected: false`)** + **`failed`** (확인 실패로 보류 유지) | `14×14` `×` 원 아이콘 (`--status-failed-text`) | `--status-failed-bg` / `--status-failed-text` / `--status-failed-border` | `보안 인증 실패` | `보안 인증을 확인하지 못했습니다. 인증 창을 다시 열어 주세요. 원인은 오른쪽 위 '보안 인증 실패'에서 확인할 수 있습니다.` | `인증 창 다시 열기` (`clearance.action.reopen`) |
| **`clearanceRequired` (`rejected: true`)** + 창 미열림 (`idle`·`required`·`failed`·`ready`) | `14×14` `×` 원 아이콘 (`--status-failed-text`) | `--status-failed-bg` / `--status-failed-text` / `--status-failed-border` | `보안 인증 다시 필요` | `보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 다운로드가 자동으로 이어집니다.` | `인증 창 다시 열기` (`clearance.action.reopen`) |
| **`networkBlocked`** | `14×14` 끊어진 연결 아이콘 (`--status-warn-text`) | `--status-warn-bg` / `--status-warn-text` / `--status-warn-border` | `서버에 연결할 수 없음` | `서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.` | 없음 (자동 재확인; 수동 재확인 버튼 금지) |

> **네트워크 보류 문구 규칙:** 차단 원인을 단정하지 않고, 확인 한 번이 1분 넘게 걸릴 수 있어 재확인 간격도 화면에 적지 않는다. 앱에 프록시 설정(#19, [settings.md](./settings.md))이 추가된 뒤에도 프록시를 쓰지 않는 사용자의 단순 연결 실패까지 포괄하고 배너 길이를 유지하기 위해 문구는 그대로 둔다. 연결이 계속 실패했다는 사실과 VPN·프록시 연결 확인, 연결 시 자동 재개만 간결하게 안내한다(보류 중 설정에서 프록시 경로를 바꾸어 저장하면 기다리지 않고 바로 다시 시도한다).

#### 헤더 배지·팝오버와의 역할 분담과 `open_clearance_window` 거부 처리

- **역할 분담 (중복 방지):**
  - **보류 배너:** 대기·진행 중인 작업이 왜 기다리는지와 지금 바로 누를 단일 동작(`인증 창 열기`·`인증 창 앞으로 가져오기`·`인증 창 다시 열기`)을 목록 바로 위에 짧게 보여 준다.
  - **헤더 `보안 인증` 배지·팝오버 ([clearance.md](./clearance.md)):** 작업이 없거나 모두 멈춘 상태에서도 항상 보이는 **Clearance Session** 상시 진입점이며, `ClearanceStatus.state === 'failed'`의 오류 코드별 상세 사유·`문제 경로:`·영문 기술 상세(`{code} · {message}`)는 팝오버에만 둔다. 배너에 확인 실패의 영문 기술 상세를 중복 표시하지 않는다.
  - **팝오버 자동 열림 억제:** `clearanceRequired` 보류 배너가 활성 상태이거나 방금 해제된 경우에는 `verifying`·`checking` → `ready`·`failed` 전환에서 헤더 팝오버를 자동으로 열지 않는다(입력란·`다운로드` 버튼·배너 버튼을 가리지 않기 위함). 사용자가 배지를 직접 클릭해 팝오버를 열면 배너를 숨기지 않고 함께 보이며, 두 곳의 버튼은 같은 `opening`·`checking` 상태를 공유한다.
- **버튼 대기 상태 (`opening`):** 배너 버튼을 눌러 `open_clearance_window()` 응답을 기다리는 동안 해당 버튼은 `창 여는 중...`(`clearance.action.opening`)과 `12px` `.spinner`로 바꾸고 HTML `disabled` 대신 `aria-disabled="true"`·`aria-busy="true"`를 설정해 초점을 유지하며 중복 클릭을 무시한다.
- **`open_clearance_window` 거부 시 (호출 지점 한 곳에만 표시):**
  - **배너 버튼에서 호출해 거부됐고 배너가 여전히 보이며 설정이 닫혀 있을 때:** 헤더 팝오버를 열지 않고, 배너 주 행 바로 아래에 표준 `.callout` 오류 상자(`id="queue-hold-open-error"`)를 표시한다. 오른쪽 위에 닫기 아이콘 버튼(`×`, `width: 24px`, `height: 24px`, `aria-label="오류 닫기"`, `title="오류 닫기"`, `action.errorDismissAria`)을 두고, 한국어 문구(`<p key={openFailureId} role="alert">`, [clearance.md 6절](./clearance.md#인증-창-열기open_clearance_window-거부-전용-오류-문구-clearanceopenerrortext) `clearanceOpenErrorText` 재사용)와 `role="alert"` 바깥의 선택 `문제 경로:`·영문 기술 상세(`{code} · {message}` 또는 원시 IPC 메시지, `lang="en"`, `text-tech`, `--text-muted`)를 표시한다. 초점은 배너의 동작 버튼에 유지한다.
  - **팝오버 버튼에서 호출해 거부됐을 때:** [clearance.md](./clearance.md#open_clearance_window-거부-시-표시-위치와-문구)대로 팝오버 안에만 표시하고 배너에는 중복 표시하지 않는다.
  - **호출 지점 소멸 또는 설정 열림 시:** 배너에서 호출한 뒤 응답 전에 배너가 사라졌으면 설정 닫힘 시 팝오버를 초점 뺏지 않고 열어 표시한다. 설정 대화상자가 열린 상태면 어느 쪽에서 호출했든 모달 뒤에 팝오버를 열지 않고 공유 `role="status"` 지연 큐에 `sr.clearanceOpenFailed`를 넣는다.
  - **배너 거부 오류 해제 시점:** (1) 배너의 `오류 닫기`(`×`) 클릭(초점을 배너 동작 버튼으로 이동), (2) 배너 또는 팝오버에서 `open_clearance_window` 다시 실행, (3) `clearance-changed`로 `verifying`·`checking`·`ready` 도착, (4) `visibleHold`가 `null` 또는 `networkBlocked`로 바뀔 때.

#### 보류 중 작업 행 표시 (`resolving`·`downloading` 최소 표시)

`visibleHold !== null`인 동안 엔진의 `job.status`는 `resolving`·`downloading` 그대로지만 실제 요청은 기다리고 있다. 받은 **Slide**와 진행률은 그대로 유지하면서, 진행 중처럼 보이지 않도록 아래 최소 표시를 적용한다.

1. **대기열 상단 요약 줄:** `진행 중 {count}건` 대신 **`보류 중 {count}건`**(`queue.summaryHeld`, `queued`·`resolving`·`downloading` 합산)을 표시한다. `일시정지`, `완료`, `실패`, `취소` 건수는 그대로 둔다. *(Issue #14에서 상단 요약 줄이 상태 탭·검색 도구 모음으로 대체되면 보류 배너와 행의 `보류 중` 배지만 유지한다 — [queue.md](./queue.md) 참조.)*
2. **Row 1 상태 배지 (`resolving`·`downloading` 행):** 파란색 `확인 중`·`다운로드 중` 배지 대신 중립 회색 **`보류 중`**(`status.held`, `--status-queued-bg` / `--status-queued-text`) 배지를 표시한다. 활성 진행 중(파랑)과 사용자가 직접 멈춘 `일시정지`(주황) 모두와 색·글자로 구분된다.
3. **Row 2 메타데이터와 동작:**
   - `resolving`이면서 `metadata === null`이면 진행형 문구(`작품 정보와 이미지 구성을 확인하는 중...`) 대신 대기 문구 **`작품 정보 확인 대기 중`**(`row.queuedMeta`, `--text-muted`)을 표시한다.
   - Row 2 오른쪽 동작 **`일시정지`, `취소`는 평소와 똑같이 활성화되어 바로 통한다.**
4. **Row 3 진행 막대와 진행 문구:**
   - 모든 슬라이딩 애니메이션(`.indeterminate`)을 멈추고, 진행 막대에 `.progress.held`(`--progress-fill: var(--text-muted)`, `--progress-track` 대비 밝음 `4.78:1` / 어두움 `4.10:1`, 고대비 `ButtonText`)를 적용한다. 수량 있음·`completed > 0`인 `queued` 행의 확정 막대에도 `.progress.held`를 적용해 보류 중 목록에 활성 파란 막대가 남지 않게 한다.
   - **`resolving`:** 정지된 `45deg` 대각선 줄무늬(`.striped`) + 오른쪽 **`보류 중`**(`progress.held`, `--text-muted`), `aria-valuetext="보류 중"`.
   - **`downloading` (전체 수량 있음 `total > 0`):** 정지된 `{percent}%` 확정 채움 + 오른쪽 **`이미지 {completed} / {total} · {percent}%`**(`--text-secondary`), `aria-valuetext="보류 중, 이미지 {total}장 중 {completed}장 완료, {percent}%"` (`progress.ariaHeldKnown`).
   - **`downloading` (전체 수량 미정, `completed > 0`):** 정지된 `.striped` + 오른쪽 **`이미지 {completed}장 다운로드됨`**(`--text-secondary`), `aria-valuetext="보류 중, 이미지 {completed}장 다운로드됨, 전체 수량 미정"` (`progress.ariaHeldUnknown`).
   - **`downloading` (전체 수량 미정, `completed === 0`):** 빈 `0%` 트랙 + 오른쪽 **`보류 중`**(`progress.held`, `--text-muted`), `aria-valuetext="보류 중"`.
5. **보류에 영향받지 않는 행:** `paused`(주황색 `일시정지`, 주황 정지 막대, `재개`·`취소`), `completed`, `failed`, `cancelled` 행은 보류 중에도 모양과 동작이 전혀 바뀌지 않는다. `queued` 행도 `대기 중` 배지와 `일시정지`·`취소`를 그대로 유지한다.

#### 요청 제한 대기 배너와 보류 우선순위 (Issue #46)

서버가 요청을 제한하면 엔진은 해당 서버로 새 요청을 보내지 않고 기다렸다가 사용자 조작 없이 이어 간다. 이때 작업은 실패하지 않으며 받은 **Slide**와 진행률을 잃지 않는다.

- **위치와 모양 (기존 보류 배너 슬롯 재사용):**
  - Input bar와 Main queue 사이의 기존 보류 배너 자리(`#queue-hold-banner`, `role="region"`, `aria-labelledby="queue-hold-title"`)와 레이아웃·높이 구조를 그대로 재사용한다. 두 배너를 겹쳐 띄우지 않고 항상 최대 하나만 표시한다.
  - **색 톤:** 경고 톤(`--status-warn-bg`, 제목 `--status-warn-text`, 하단 테두리 `--status-warn-border`, 본문 `--text-secondary`)을 재사용한다. 새 색 토큰은 추가하지 않는다.
  - **아이콘:** `14 × 14px` 정적 시계 아이콘(`--status-warn-text`, `aria-hidden="true"`, 기존 `ClearanceIcon`과 같은 선형 스타일). 느낌표 삼각형(`clearanceRequired`), `×` 원(`rejected`·`failed`), 끊어진 연결(`networkBlocked`)과 고대비 환경에서도 즉시 구분된다.
  - **제목 (`#queue-hold-title`):** `서버 요청 제한으로 대기 중` (`hold.rateLimit.title`).
  - **본문 (`--text-secondary`):**
    - 남은 시간이 `0`보다 클 때: `약 {remaining} 후 다운로드가 자동으로 이어집니다.` (`hold.rateLimit.body`)
    - 남은 시간이 `0`이 되었지만 아직 이어지지 않은 짧은 순간: `곧 다운로드가 자동으로 이어집니다.` (`hold.rateLimit.bodySoon`)
  - **오른쪽 동작 버튼 없음:** `networkBlocked` 배너와 마찬가지로 동작 자리를 렌더링하지 않으며 `Tab` 정류장을 만들지 않는다(바로 다시 시도 버튼 금지).
  - **`560 × 440` 최소 창 보장:** 버튼이 없는 경고 톤 배너이므로 `networkBlocked` 배너와 같은 내부 가용 폭(`487px`)과 높이(`53–72px`)를 유지한다. 배너가 표시 중일 때는 짧은 창(`max-height: 540px`)에서 [queue.md 1절](./queue.md#도구-모음-고정과-860--620--560--440-배치높이-계산)의 도구 모음 고정 해제 규칙을 함께 적용한다.
- **표시 조건과 최소 대기 시간 (`3초`):**
  - 메인 창이 `ready`이고, **요청 제한으로 기다리고 있는 활성 Download Job 요청이 있을 때**만 표시한다. 표지 요청만 제한을 받아 작업이 멈춘 것이 아니거나, 대기열이 비어 있거나, 사용자가 마지막 활성 작업을 일시정지·취소해 기다리는 작업 요청이 없어지면 표시하지 않으며 즉시 숨긴다.
  - **깜빡임 방지 문턱값 (`3초`):** 배너가 아직 보이지 않은 상태에서 요청 제한 대기가 시작(또는 연장)되었을 때 **남은 시간이 `3초`를 넘을 때(`remainingMs > 3_000`, 표기 `4초` 이상)**만 배너를 표시한다. `3초` 이내에 끝나는 짧은 대기는 배너를 띄우지 않는다.
  - **표시 유지:** 한 번 배너가 나타났으면 남은 시간이 `3초` 이하(`3초`, `2초`, `1초`, `곧 ...`)로 내려가도 대기가 끝나거나 기다리는 요청이 없어질 때까지 계속 유지한다.
- **남은 시간 표기와 갱신 간격:**
  - `totalSeconds = Math.ceil(remainingMs / 1000)`으로 올림 계산해 `0.x초` 남았을 때 `0초`로 먼저 떨어지지 않게 한다. 전역 `font-variant-numeric: tabular-nums`로 숫자 폭 흔들림을 막는다.

| 남은 시간 구간 | 표기 규칙 | 예시 | 화면 갱신 간격 |
| --- | --- | --- | --- |
| **`remainingMs <= 0`** *(0초 도달, 재개 직전)* | 전용 문구 (`곧 ...`) | `곧 다운로드가 자동으로 이어집니다.` | 대기가 끝나 배너가 사라질 때까지 유지 |
| **1분 미만** (`1 <= totalSeconds < 60`) | `{seconds}초` | `45초`, `9초`, `1초` | **`1초`**마다 갱신 |
| **1분 이상 ~ 1시간 미만** (`60 <= totalSeconds < 3600`) | 초가 `0`보다 크면 `{minutes}분 {seconds}초`, 초가 `0`이면 `{minutes}분` | `2분 15초`, `2분` | **`1초`**마다 갱신 |
| **1시간 이상** (`totalSeconds >= 3600`) | `totalMinutes = Math.ceil(totalSeconds / 60)` 기준, 분이 `0`보다 크면 `{hours}시간 {minutes}분`, 분이 `0`이면 `{hours}시간` | `1시간 5분`, `2시간` | **분이 바뀔 때마다** 갱신 *(표시 문자열이 바뀔 때만 리렌더; 1시간 경계 아래로 내려갈 때 `59분 59초`로 즉시 이어짐)* |

  - 비정상적으로 큰 대기 시간이 오더라도 `Number.isFinite`로 방어하고, JavaScript 타이머(`setTimeout`·`setInterval`)는 항상 짧은 간격(최대 `15초` 또는 `1초` 폴링)을 써서 32비트 타이머 오버플로로 멈추거나 즉시 반복되지 않게 한다.
- **대기열 보류와 겹칠 때 우선순위 (계약 11):**
  - 메인 창 배너의 우선순위는 **`clearanceRequired` > `networkBlocked` > `요청 제한 대기`**다.
  - 사용자가 할 일이 있는 `clearanceRequired`나 `networkBlocked` 보류가 걸려 있으면 요청 제한 대기가 겹치더라도 기존 대기열 보류 배너를 보여 준다.
  - 대기열 보류가 풀린 시점에 요청 제한 대기가 아직 남아 있고 남은 시간이 `3초`를 넘으면 곧바로 요청 제한 대기 배너로 전환해 남은 시간을 보여 준다(`3초` 이하면 깜빡임 방지를 위해 띄우지 않는다).
  - 반대로 요청 제한 대기 배너가 보이다가 `clearanceRequired`나 `networkBlocked` 보류가 걸리면 즉시 해당 보류 배너로 바뀐다.
- **작업 행(`JobRow`) 표시는 바꾸지 않음:**
  - 요청 제한은 서버별로 걸려 다른 서버 요청이나 이미 보낸 요청은 계속 진행될 수 있고(계약 1·3), `일시정지`·`취소`도 평소와 똑같이 통한다(계약 8). 상단 배너가 이유와 남은 시간을 이미 명확히 보여 주므로, 대기열 보류(`clearanceRequired`·`networkBlocked`)가 아닌 요청 제한 대기만 있을 때는 작업 행의 배지·메타데이터·진행 막대·동작 버튼을 바꾸지 않는다(진행률 바이트가 멈추면 속도만 자연스럽게 숨겨진다).

---

### 4. Content edge cases and CJK handling

- **Site-provided text shown verbatim:** Render all site-provided **Article** text (`title`, `artists`, `groups`, `parodies`, `characters`, `tags`, `category`) exactly as received from the backend. Never translate, re-case, or alter site strings; localize only UI labels, overflow suffixes, empty fallbacks, and BCP 47 language names.
- **Long titles:** Cap visible title lines to 2 (`display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden`) with `dir="auto"`. Put the complete unmodified title string in the HTML `title` attribute for hover inspection; screen readers still read the complete DOM text. Two lines keep bracketed CJK anthology prefixes from hiding the actual title while bounding row height.
- **Word-boundary line breaks for Korean vs Japanese and Chinese:**
  - Set `word-break: keep-all; overflow-wrap: break-word;` on `:root` (`<html lang="ko">`) so all Korean interface text (helper copy, empty state, startup error, inline validation errors, failure descriptions) breaks strictly at Korean word boundaries (어절) rather than splitting syllables mid-word, while still breaking overlong unbroken tokens safely.
  - On **Article** titles and artist names, inherit `word-break: keep-all; overflow-wrap: anywhere;` so Korean titles wrap at word boundaries without overflowing on unbroken strings, and apply `word-break: normal; overflow-wrap: anywhere;` on `:lang(ja), :lang(zh)` title elements so space-free Japanese and Chinese titles wrap cleanly at character boundaries.
  - On file paths (`.saved-path`) and raw URL fallbacks, use `word-break: break-all; overflow-wrap: anywhere;` so long paths never cause horizontal scrolling.
- **Missing or many artists:** Read `.name` from each `TagRef` entry in `metadata.artists` and `metadata.groups`, following the spec hierarchy (`Artists` to `Groups` to `Unknown`) while keeping site names verbatim:
  1. Extract each entry's `name` and filter empty or whitespace-only values.
  2. If `artists` has 1 or 2 names, join with `, `.
  3. If `artists` has more than 2 names, show the first 2 joined by `, ` followed by ` 외 {remaining}명` (for example, `Artist A, Artist B 외 3명`, matching Issue #1 US 21), and place the full comma-separated list in the `title` attribute.
  4. If `artists` is empty and `groups` is non-empty, display `groups` using the same rule, with `title="그룹: <full list>"`.
  5. If both `artists` and `groups` are empty, display `작가 미상` in `--text-muted`.
- **Tagged `Language` display (`mapped`, `unrecognized`, `missing`):** `metadata.language` is a tagged union with `kind`:
  1. **`kind: "mapped"` (`{ name, code }`):** Normalize `code` case-insensitively and map the 12 core BCP 47 codes from Issue #1 directly (`ja` to `일본어`, `en` to `영어`, `zh` to `중국어`, `ko` to `한국어`, `es` to `스페인어`, `ru` to `러시아어`, `pt` to `포르투갈어`, `fr` to `프랑스어`, `th` to `태국어`, `vi` to `베트남어`, `it` to `이탈리아어`, `de` to `독일어`). For any other BCP 47 `code`, resolve with `new Intl.DisplayNames(["ko"], { type: "language" }).of(code)` inside a `try` block, falling back to `name` verbatim if resolution fails. Render the label inside the neutral language pill (`--bg-subtle`, `1px solid var(--border-subtle)`, `--text-secondary`).
  2. **`kind: "unrecognized"` (`{ name }`):** Show the site-provided `name` verbatim inside the neutral language pill (`max-width: 140px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;`), with the full `name` in `title` and `aria-label="언어: {name}"`. Do not discard a meaningful site-provided language name. If `name.trim()` is empty defensively, render using the `missing` rule below.
  3. **`kind: "missing"`:** Display `알 수 없음` (`row.languageMissing`) inside the neutral language pill with `aria-label="언어: 알 수 없음"`.
- **Locale-appropriate CJK font selection:** Set `lang={language.code}` on the title element only when `language.kind === "mapped"`. Combine this with the `:lang(ja)` and `:lang(zh)` font overrides in Section 6 so Windows DirectWrite renders Japanese Kanji in `Yu Gothic UI`, Simplified Chinese Hanzi in `Microsoft YaHei UI`, Traditional Chinese Hanzi in `Microsoft JhengHei UI`, and Korean Hangul in `Malgun Gothic`, and screen readers switch pronunciation tables accurately. For `unrecognized` and `missing`, omit `lang` on the title element so it inherits the default font stack.
- **Bidirectional safety:** Set `dir="auto"` on the title and artist elements so stray bidirectional characters in site metadata cannot reorder adjacent status badges or **Slide** counts.

---

### 5. Accessibility (WCAG 2.1 AA)

#### Semantic structure and focus order

- Set `<html lang="ko">`. Use one `<header>` (`<h1>`), one `<main>`, one `<section aria-label="작품·목록 URL 입력">` containing the submission `<form>`, and one `<section aria-labelledby="queue-heading">` (`<h2 id="queue-heading">`). When the window is in `booting`, `startup_error`, or `empty` states, keep `<h2 id="queue-heading" class="sr-only">다운로드 작업</h2>` in the DOM so heading levels never skip from `h1` to `h3`.
- **`empty`·`populated` 상태의 `Tab` 순서 (설정·팝오버 닫힘):**
  1. 헤더 `보안 인증` 배지 버튼 ([clearance.md](./clearance.md), 비활성일 때 건너뜀; 비모달 팝오버가 열리면 팝오버 컨트롤이 바로 이어짐)
  2. 헤더 `설정` 버튼 ([settings.md](./settings.md), 비활성일 때 건너뜀)
  3. `#article-url-input` (보이는 `<label htmlFor="article-url-input">작품·목록 URL</label>` 연결; 앱 준비 시 초기 초점 유지 — 보류 배너가 나타나도 초점을 뺏지 않음)
  4. `다운로드` 버튼 (비활성일 때 자동 건너뜀)
  5. 제출 요약 `결과 닫기` (`×`) 버튼 (요약이 보일 때만; [url-intake.md](./url-intake.md))
  6. **대기열 보류 배너 컨트롤 (`#queue-hold-banner`, `visibleHold !== null`이고 버튼이 있을 때만):** `clearanceRequired` 보류의 동작 버튼(`인증 창 열기`·`인증 창 앞으로 가져오기`·`인증 창 다시 열기`·`확인 중...`·`창 여는 중...` — `aria-disabled="true"`를 쓰므로 확인 중·창 여는 중에도 초점 유지) → 배너 안 거부 오류 `오류 닫기`(`×`) 버튼(오류가 보일 때만). `networkBlocked` 배너에는 버튼이 없으므로 `Tab` 정류장을 만들지 않는다.
  7. 메인 작업 목록 스크롤 영역 (`role="group"`, `tabIndex={0}`, `aria-label="다운로드 작업 영역"`, `populated` 상태에서만 존재)
  8. **작업 행 안의 동작 버튼들 (최신순, DOM 순):** 각 행마다 Row 2 동작 버튼(왼쪽 → 오른쪽: `일시정지` → `취소`, `재개` → `취소`, `재시도`, `처음부터 다시 받기`) → 열린 취소 확인 막대(`작업 유지` → `이미지 지우고 취소`) → 열린 행 동작 오류(`오류 닫기`). 동작이 없는 `completed`·`cancelled` 행과 `<li tabIndex={-1}>`는 `Tab` 순서에 정류장을 만들지 않는다.
- **Tab sequence in `startup_error` state:**
  1. `다시 연결` button
- **Focus indicator:** Never suppress focus outlines. Apply `:focus-visible { outline: 2px solid var(--focus-ring); outline-offset: 2px; }` on inputs and buttons. On the full-bleed Main queue scroll container and programmatically focused `<li tabIndex={-1}>` job rows, draw the focus ring inside the box (`outline-offset: -2px`) so all four edges stay visible inside the viewport and card border.
- **버튼이 사라질 때의 초점 복구 (Issue #7):** 상태 전환으로 행 안의 버튼이나 확인 막대가 DOM에서 사라질 때 **초점이 그 행 안에 있었으면** 아래 순서로 초점을 옮겨 `<body>`로 떨어지지 않게 한다(초점이 입력란이나 다른 행 등 **바깥에 있었으면 절대 뺏지 않는다**):
  1. `일시정지` → `paused`: 같은 행의 `재개` 버튼.
  2. `재개`·`재시도`·`처음부터 다시 받기` → `queued`·`resolving`·`downloading`: 같은 행의 `일시정지` 버튼.
  3. `failed`로 바뀜(확인 중·실행 중 실패 포함): 같은 행의 `재시도` 또는 `처음부터 다시 받기` 버튼.
  4. `cancelled` 또는 `completed`로 바뀜(행에 남은 동작 버튼이 없음): 같은 행의 `<li tabIndex={-1}>`. 이 상태에서 `Tab`을 누르면 다음 행의 첫 동작 버튼으로, `Shift+Tab`을 누르면 이전 행의 마지막 동작 버튼으로 자연스럽게 이어진다.
  5. 취소 확인 막대 열림 → `작업 유지`; `작업 유지` 또는 확인 막대 안에서 `Escape` → 그 행의 `취소` 버튼.
  6. 행 동작 오류 `오류 닫기`(`×`) 클릭 → 그 행의 첫 동작 버튼(없으면 `<li tabIndex={-1}>`).
- **보류 배너가 사라질 때의 초점 복구 (Issue #8):**
  - 보류 배너(`#queue-hold-banner`)가 새로 나타나거나 상태가 바뀔 때, 배너 바깥(예: `#article-url-input`, 헤더 버튼, 작업 행)에 있는 초점은 **절대 뺏지 않는다.**
  - 배너 버튼은 `opening`·`checking` 동안 `aria-disabled="true"`를 유지하므로, `인증 창 열기` → `창 여는 중...` → `인증 창 앞으로 가져오기` → `확인 중...` 전 과정에서 초점이 떨어지지 않는다.
  - 보류가 풀려 배너가 DOM에서 사라지거나, 버튼이 있는 `clearanceRequired`에서 버튼이 없는 `networkBlocked` 또는 요청 제한 대기 배너로 바뀔 때, **설정 모달이 닫혀 있고 초점이 `#queue-hold-banner` 안에 있었으면** 바로 아래 형제인 **메인 작업 목록 스크롤 영역**(`role="group"`, `tabIndex={0}`, `aria-label="다운로드 작업 영역"`)으로 초점을 옮긴다(목록이 `populated`가 아닌 예외 폴백은 `#article-url-input`).
  - 배너 안 거부 오류의 `오류 닫기`(`×`) 클릭 시에는 같은 배너의 동작 버튼으로 초점을 되돌린다.
  - 보류 배너는 엔진의 활성 보류 상태를 표시하므로 `Escape`로 닫히지 않는다.
- **최소 키보드 규칙 (Issue #7):**
  - 모든 행 동작 버튼은 기본 `Enter`·`Space`로 실행한다.
  - **`Escape`** (설정·보안 인증 팝오버 닫힘, 한국어 IME 비조합, 취소 명령 대기 중이 아닐 때): 열린 취소 확인 막대를 닫는다. 초점이 확인 막대 안에 있었으면 그 행의 `취소` 버튼으로 되돌리고, 바깥에 있었으면 현재 초점을 유지한다.
  - **`Ctrl+L`** (기존 유지, 설정 닫힘): 열린 취소 확인 막대가 있으면 닫고 `#article-url-input`으로 초점을 옮겨 전체 선택한다.
  - **전역 단일 키 행 단축키(`P`, `R`, `Delete` 등)는 넣지 않는다:** 행 선택 모델이 없으므로 전역 단축키 대상이 모호하고, 입력 및 검색(#14)·향후 선택 기능과 충돌할 위험이 있다.

#### ARIA labels and live announcements

- Link `#article-url-input` via `aria-describedby` to the helper caption id when valid, or to `#article-url-error` (the Korean message `<p role="alert">` alone, excluding the English detail line) when invalid, toggling `aria-invalid="true"` on rejection.
- **행 동작 버튼의 접근 가능한 이름(WCAG 2.5.3):** 목록에 같은 이름의 버튼이 여러 행에 반복되므로 모든 행 동작 버튼·취소 확인 버튼·오류 닫기 버튼에 `aria-label="{화면 버튼 문구}: {title}"` (`action.ariaLabel`, 대기 중에는 대기 문구 사용, 예: `일시정지: 작품 #123`, `일시정지 중...: 작품 #123`, `오류 닫기: 작품 #123`)을 설정한다. 화면 글자를 앞에 두어 음성 제어 기준(Label in Name)을 지키고, 콜론을 써서 제목 뒤 조사를 피한다. 취소 확인 막대가 열린 행의 `취소` 버튼에는 `aria-expanded="true"`를 설정한다(`progress.completed > 0`으로 확인 막대를 여는 버튼일 때 닫힘은 `aria-expanded="false"`, 즉시 취소하는 `completed === 0`일 때는 `aria-expanded`를 생략).
- 모든 진행 막대(`queued`, `resolving`, `downloading`, `paused`)에 `role="progressbar"`와 `aria-label="다운로드 진행률: <title or fallback>"`을 설정한다:
  - **확정 (`queued`, 전체 수량 있음 `downloading`, 전체 수량 있음 `paused`, 전체 수량 미정 + `completed === 0` `paused`, 그리고 보류 중이면서 전체 수량 미정 + `completed === 0` `downloading`):** `aria-valuemin="0"`, `aria-valuemax={total || 100}`, `aria-valuenow={clampedCompleted}`, `aria-valuetext`(`queued`이면서 전체 수량 있음 + `completed > 0`: 보류 중이면 `보류 중, 이미지 {total}장 중 {completed}장 완료, {percent}%` 아니면 `이미지 {total}장 중 {completed}장 완료, {percent}%`, 그 밖의 `queued`: `대기 중`, `downloading` 평시: `이미지 {total}장 중 {completed}장 완료, {percent}%`, `downloading` 보류 중 수량 있음: `보류 중, 이미지 {total}장 중 {completed}장 완료, {percent}%`, `downloading` 보류 중 수량 미정 `0`장: `보류 중`, `paused` 수량 있음: `일시정지됨, 이미지 {total}장 중 {completed}장 완료, {percent}%`, `paused` 수량 미정 `0`장: `일시정지됨`).
  - **미확정 (`resolving`, 전체 수량 미정 `downloading`(보류 중 `completed === 0` 제외), 전체 수량 미정 + `completed > 0` `paused`):** `aria-valuenow`, `aria-valuemin`, `aria-valuemax`를 생략하고 `aria-valuetext`만 설정한다(`resolving` 평시: `작품 확인 중`, `resolving` 보류 중: `보류 중`, `downloading` 평시: `이미지 {completed}장 다운로드됨, 전체 수량 미정`, `downloading` 보류 중 `completed > 0`: `보류 중, 이미지 {completed}장 다운로드됨, 전체 수량 미정`, `paused`: `일시정지됨, 이미지 {completed}장 다운로드됨, 전체 수량 미정`).
- **완료된 작업의 저장 위치 화면 낭독 (Issue #11):**
  - `folder`만 있거나 `cbz`만 있으면 기존처럼 `저장 위치:`와 경로 원문(`<code>`)을 그대로 읽는다.
  - 둘 다 있을 때는 시각적 기호 `(+ .cbz)`에 `aria-hidden="true"`를 붙이고 바로 뒤에 `.sr-only`로 `같은 위치에 같은 이름의 .cbz 파일 함께 저장됨`(`completed.bothSuffixSr`)을 두어 화면 낭독기가 기호(`플러스 점 씨비지`) 대신 자연스러운 한국어로 읽게 한다.
  - 공유 `role="status"` 완료 알림(`sr.completedCount`: `다운로드 완료: {title}, 이미지 {count}장 저장됨.`, `sr.completedNoCount`: `다운로드 완료: {title}.`)은 폴더를 전제하지 않으므로 그대로 유지한다.
- **단일 공유 알림 영역과 사용자 동작 vs 자동 변화 구분:** 작업 목록이나 진행 숫자에는 절대 `aria-live`를 붙이지 않는다. `inert` 메인 창 바깥의 **단일 숨김 polite 영역**(`<div role="status" aria-live="polite" aria-atomic="true" class="sr-only">`) 하나만 유지하며 [settings.md](./settings.md#4-accessibility-focus-keyboard-and-live-announcements), [clearance.md](./clearance.md#4-키보드-초점-화면-읽기-wcag-21-aa), [url-intake.md](./url-intake.md#4-accessibility-keyboard-path-and-shared-live-region)와 공유한다.
  1. **사용자가 직접 누른 동작의 결과 (즉시 발화, `3초` 진행률 정숙 구간 `QUIET_WINDOW` 활성화):**
     - 제출 요약·빈 드롭 안내([url-intake.md](./url-intake.md)), 설정 닫힘 뒤 지연된 제출·보안 인증·작업 제어 오류(`sr.submitFailed`, `sr.clearanceOpenFailed`, `sr.jobActionFailed`), 설정 저장(`sr.settingsSaved`), 그리고 아래 **5개 작업 제어 성공 결과**:
       - `pause_job` 성공(기대 상태 `paused`) → `sr.jobPaused` (`일시정지됨: {title}.`)
       - `resume_job` 성공(기대 상태 `queued`·`resolving`·`downloading`) → `sr.jobResumed` (`재개됨: {title}.`)
       - `cancel_job` 성공(기대 상태 `cancelled`) → `sr.jobCancelled` (`취소됨: {title}.`)
       - `retry_job` 성공(기대 상태 `queued`·`resolving`·`downloading`) → `sr.jobRetried` (`재시도 시작: {title}.`)
       - `start_over_job` 성공(기대 상태 `queued`·`resolving`·`downloading`) → `sr.jobStartedOver` (`처음부터 다시 시작: {title}.`)
     - **판정과 경합·중복 방지 규칙:** 명령 응답 스냅샷과 이미 받은 `jobs-changed` 스냅샷 중 **`revision`이 더 새로운 쪽에서 해당 작업이 위 기대 상태이면** 동작 알림을 읽는다. 버튼은 맞는 상태에서만 표시되므로 누르기 전 상태는 비교하지 않는다. 예를 들어 `재시도` 명령 응답이 도착하기 전에 작업이 이미 실패로 끝난 더 새로운 `revision` 스냅샷을 받았다면 `재시도 시작`을 읽지 않아 `다운로드 실패` 뒤에 `재시도 시작`이 겹쳐 읽히지 않는다. 일시정지·취소가 완료와 경합해 `completed`가 되었거나 재개가 즉시 `completed`·`failed`로 끝난 경우에도 위 기대 상태가 아니므로 동작 알림을 생략해 기존 `다운로드 완료`·`다운로드 실패` 알림과 겹치지 않게 한다.
  2. **저절로 바뀐 상태 (`announceChanges` 및 대기열 보류 전환):**
     - 기존대로 **작업 완료**(`sr.completedCount` / `sr.completedNoCount`), **작업 실패**(`sr.failed`, 한국어 오류 문구만 낭독 — `article_changed` 문구 포함, 영문 기술 상세 제외), 그리고 **억제된 `downloading` 진행률**(수량 있음: `25%`/`50%`/`75%` 통과 + 직전 발화 후 `>= 10초`; 수량 미정: `completed` 증가 + `>= 15초`; 사용자 동작·보류 알림 뒤 `3초` 억제)을 읽는다.
     - `announceChanges`는 `paused`, `cancelled`, `queued`, `resolving` 전환을 읽지 않으므로 사용자 동작 알림과 겹치지 않는다.
     - 작업이 `paused`, `cancelled`, `completed`, `failed`에 들어가거나 `start_over_job`으로 진행이 `0`으로 초기화되면 해당 작업의 진행률 기록(`progressLog`)을 비워, 재개·처음부터 다시 받기 뒤 `25%`/`50%`/`75%` 알림이 정상 발화되게 한다.
     - **대기열 보류 · 요청 제한 대기 걸림·풀림 알림 (Issue #8 · #46, 화면에 실제로 보이는 단일 배너 기준):** 보류 배너 본체(`#queue-hold-banner`)와 남은 시간 문단에는 `role="status"`, `aria-live`, `role="alert"`를 절대 붙이지 않는다(남은 시간이 1초마다 줄거나 `곧 ...`으로 바뀌어도 화면 낭독기가 반복해서 읽지 않는다). 아래 전환만 단일 공유 `role="status"`로 1회 알리며 `3초` 진행률 정숙 구간(`QUIET_WINDOW`)을 활성화한다:
       - `null` · `networkBlocked` · `rateLimit` → `clearanceRequired (rejected: false)`: `sr.holdClearance` (`보안 인증이 필요해 다운로드를 보류했습니다. 인증을 마치면 자동으로 이어집니다.`)
       - 그 밖의 상태 → `clearanceRequired (rejected: true)`: `sr.holdClearanceRejected` (`보안 인증을 마쳤지만 사이트에서 다시 인증을 요청해 다운로드를 보류했습니다. 인증 창을 다시 열어 주세요.`)
       - `null` · `clearanceRequired` · `rateLimit` → `networkBlocked`: `sr.holdNetworkBlocked` (`서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.`)
       - `null` · `clearanceRequired` · `networkBlocked` → `rateLimit` (최소 대기 시간 `3초` 초과로 배너가 새로 나타날 때): `sr.holdRateLimit` (`서버 요청 제한으로 대기 중입니다. 약 {remaining} 후 다운로드가 자동으로 이어집니다.`) — 시작 시점의 남은 시간을 1회만 읽어 주고, 이후 시간이 줄거나 대기가 늘어나도 다시 읽지 않는다. `3초` 이하로 배너가 표시되지 않은 짧은 대기는 읽지 않는다.
       - `clearanceRequired` → `null` (**실제 보류 해제**: 보류·대기 모두 없고 `hasActiveJobs`가 참): `sr.holdClearanceCleared` (`보안 인증이 완료되어 다운로드를 이어갑니다.`)
       - `networkBlocked` → `null` (**실제 보류 해제**: 보류·대기 모두 없고 `hasActiveJobs`가 참): `sr.holdNetworkCleared` (`서버에 다시 연결되어 다운로드를 이어갑니다.`)
       - `rateLimit` → `null` (**실제 대기 해제**: 보류·대기 모두 없고, 기다리던 작업이 하나라도 아직 활성일 때): `sr.holdRateLimitCleared` (`서버 요청 제한이 풀려 다운로드를 이어갑니다.`) — 기다리던 작업을 모두 일시정지·취소해 배너가 사라졌으면 다른 활성 작업이 남아 있어도 읽지 않는다.
       - **보류와 겹칠 때의 알림 규칙:** 우선순위가 높은 보류(`clearanceRequired`·`networkBlocked`)가 화면을 차지하는 동안 요청 제한 대기가 생기거나 먼저 끝나도 배너가 바뀌지 않으므로 요청 제한 알림을 내지 않는다. `rateLimit` → `clearanceRequired`/`networkBlocked` 전환에서는 새 보류 알림만 1회 읽고 `sr.holdRateLimitCleared`는 생략한다. 반대로 `clearanceRequired`/`networkBlocked` → `rateLimit` 전환에서는 아직 다운로드가 이어지지 못하므로 이전 보류 해제 알림을 생략하고 `sr.holdRateLimit`만 1회 읽는다.
       - **활성 작업이 0건이 되어 배너가 사라진 경우(`!hasActiveJobs`):** 이어갈 작업이 없으므로 해제 알림(`sr.holdClearanceCleared`·`sr.holdNetworkCleared`·`sr.holdRateLimitCleared`)을 읽지 않는다(사용자의 일시정지·취소 알림이나 작업 완료 알림으로 충분하다).
     - **기존 보안 인증 알림(`clearance.md`)과의 중복 낭독 방지 규칙:**
       1. **보류 시작 시:** `clearance-changed`의 `idle`·`ready`·`failed` → `required`와 `*` → `verifying`은 읽지 않으므로 `sr.holdClearance` / `sr.holdClearanceRejected`만 1회 읽힌다.
       2. **보류 유지 중 창 닫기·확인 실패:** `visibleHold`가 변하지 않으므로 보류 알림은 나가지 않고 `clearance.md`의 `sr.clearanceIncomplete` / `sr.clearanceFailed`만 1회 읽힌다.
       3. **보류 해제 시 (`clearance-changed(ready)`와 `jobs-changed(hold: null)` 경합 차단):** 두 이벤트는 어느 순서로 도착해도 `sr.holdClearanceCleared`만 1회 읽고 `sr.clearanceReady`는 억제한다.
          - `clearance-changed(ready)`가 먼저 도착하면: `visibleHold?.kind === 'clearanceRequired'`가 아직 참이므로 `sr.clearanceReady`를 생략하고, 뒤따르는 `jobs-changed(hold: null)`가 `sr.holdClearanceCleared`를 읽는다.
          - `jobs-changed(hold: null)`가 먼저 도착하면: `sr.holdClearanceCleared`를 읽고 `suppressNextClearanceReady` 플래그를 세운다. 이어 도착하는 `clearance-changed(ready)`는 플래그를 소비하며 `sr.clearanceReady`를 생략한다. 이후 `idle`·`required`·`verifying`·`failed`로 진입하면 플래그를 지워 다음 수동 인증의 `sr.clearanceReady`는 정상 낭독되게 한다.
          - 보류 배너가 없던 상태에서 수동으로 인증을 마친 경우에만 `sr.clearanceReady`가 1회 읽힌다.
  3. **초기 기준선과 설정 모달 지연:** 앱 시작 시 초기 `list_jobs`에 이미 있던 `completed`, `failed`, `paused`, `cancelled` 작업과 초기 `hold`는 시작 시점이나 이후 상태가 변하지 않는 스냅샷에서 읽지 않는다. 설정 모달이 열린 동안에는 진행률 틱을 버리고, 완료·실패·대기 중이던 작업 제어 결과·거부 알림을 지연 큐에 모은다. 보류 상태는 설정을 열기 직전의 `visibleHold`와 닫을 때의 `visibleHold`(`after.hold`·`hasActiveJobs` 포함)를 비교해 변화가 남아 있을 때만 최신 보류 알림 1건을 생성하며(설정 안에서 보류가 걸렸다가 그대로 풀려 원상태로 돌아온 일시적 변화는 생략), [clearance.md](./clearance.md#4-키보드-초점-화면-읽기-wcag-21-aa) 순서(`설정이 저장되었습니다.` → 지연된 보안 인증 알림 → 지연된 보류 알림 → 지연된 작업 알림)대로 `' '`로 이어 한 번에 읽는다.
- **`role="alert"` 전용 대상(공유 `role="status"`와 중복 발화 금지):** 제출 백엔드/IPC 오류, 시작 연결 실패 카드, 설정 불러오기·저장·폴더 선택 오류와 미저장 확인 막대, **취소 확인 경고 문구(`.confirm-bar`)**, **행 동작 거부 오류(`.callout`, 설정 닫힘 시)**, **보류 배너 안 `open_clearance_window` 거부 오류(`#queue-hold-open-error`, 설정 닫힘 시)**.

#### High contrast and reduced motion

- **색 외 구분 수단:** 모든 7개 상태는 명시적 한국어 배지(`대기 중`, `확인 중`, `다운로드 중`, `일시정지`, `완료`, `실패`, `취소`)를 쓰고, 보류 중인 `resolving`·`downloading` 행은 `보류 중` 배지와 정지된 진행 막대로 구분한다. 대기열 보류·요청 제한 대기 배너는 서로 다른 아이콘(느낌표 삼각형·`×` 원·끊어진 연결 아이콘·시계 아이콘 / 진행 중 외부 창·스피너), 명시적 제목, 버튼 유무로 구분한다. `failed`는 왼쪽 `3px` 강조선과 오류 상자, `completed`는 저장 위치 문구, `cancelled`는 취소 안내 문구를 함께 둔다.
- **Windows 고대비 (`@media (forced-colors: active)`):**
  - 입력란, 버튼, 배지(`.pill`), 진행 막대 트랙(`.progress`)에 `1px solid ButtonText`를 유지하고 `:focus-visible` 외곽선과 진행 중 채움(`downloading`·`resolving`)은 `Highlight`로 그린다.
  - **`paused`·보류 중(`.progress.held`) 진행 막대:** 채움을 `ButtonText`(`forced-color-adjust: none`, 트랙 `Canvas`)로 그려 활성 `Highlight` 채움과 구분하고, 미확정 정지 막대(`.striped`)는 `ButtonText`와 `Canvas`의 정지된 `45deg` 대각선 줄무늬를 쓴다.
  - **대기열 보류 배너(`#queue-hold-banner`):** `border-bottom: 2px solid CanvasText; background: Canvas; color: CanvasText;`로 경계를 분명히 나눈다.
  - **취소 확인 막대(`.confirm-bar`):** `border: 2px solid CanvasText; background: Canvas; color: CanvasText;`.
  - **대기·비활성 버튼(`button:disabled`, `button[aria-disabled='true']`):** `border-color: GrayText; color: GrayText;`로 비활성 상태를 뚜렷하게 구분한다.
  - **초점 받은 작업 행(`<li tabIndex={-1}>:focus-visible`):** `outline: 2px solid Highlight; outline-offset: -2px;`.
- **모션 감소 (`@media (prefers-reduced-motion: reduce)`):**
  - `--duration-fast: 0ms`, `--duration-normal: 0ms`.
  - `추가 중...`, 행 동작 대기 버튼, 보류 배너의 `checking`·`opening` `.spinner` 회전을 멈춘다(문구는 그대로 표시).
  - 미확정 진행 막대 애니메이션을 정지된 `45deg` 대각선 줄무늬로 바꾼다(`paused`와 보류 중 막대는 평소에도 애니메이션이 없다). 요청 제한 대기 배너의 남은 시간 숫자 갱신은 상태 정보이므로 모션 감소 설정에서도 정상 갱신한다.

---

### 6. Visual direction and design tokens

Follow the Windows system light or dark preference automatically with `color-scheme: light dark` on `:root` and `@media (prefers-color-scheme: dark)` overrides. Do not add a manual theme toggle in Part 1. Aim for a calm, dense, native Windows 11 utility with restrained blue accents and zero decorative imagery.

#### Windows CJK typography tokens

Use native Windows 10 and 11 system fonts with zero external font downloads:

- **Default UI and Korean stack (`--font-sans`):** `"Segoe UI Variable Text", "Segoe UI", "Malgun Gothic", "Yu Gothic UI", "Microsoft YaHei UI", sans-serif` (renders crisp Windows 11 Latin text and tabular numerals with `Segoe UI Variable Text`, falling straight to `Malgun Gothic` for Korean Hangul).
- **Japanese title override (`:lang(ja)`):** `"Segoe UI Variable Text", "Segoe UI", "Yu Gothic UI", "Meiryo", "Malgun Gothic", sans-serif` (renders Japanese Kanji and Kana with native Japanese glyph forms instead of Korean Hanja metrics).
- **Simplified Chinese title override (`:lang(zh)`, `:lang(zh-Hans)`):** `"Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI", "Malgun Gothic", sans-serif`.
- **Traditional Chinese title override (`:lang(zh-Hant)`, `:lang(zh-TW)`, `:lang(zh-HK)`):** `"Segoe UI Variable Text", "Segoe UI", "Microsoft JhengHei UI", "Microsoft YaHei UI", sans-serif`.
- **Monospace stack (`--font-mono`):** `"Cascadia Mono", "Consolas", "Malgun Gothic", "Yu Gothic UI", "Microsoft YaHei UI", monospace` (for saved folder paths, URL fallbacks, and secondary English technical error details).

#### Type scale (calibrated for Korean Hangul at 100% to 150% Windows DPI)

Keep Korean text at `>= 12px` with line heights between `1.47` and `1.58` so Hangul bottom consonants (받침) and tall Kanji glyphs remain sharp at 100% DPI and never clip inside 2-line clamps. Reserve `11px` exclusively for secondary English monospace technical error details.

| Token | Size | Line height | Weight | Extra | Usage |
| --- | --- | --- | --- | --- | --- |
| `text-title` | `15px` (`0.9375rem`) | `22px` (`1.47`) | `600` | `letter-spacing: -0.02em` | Header app title (`<h1>`) |
| `text-row-title` | `14px` (`0.875rem`) | `22px` (`1.57`) | `600` | `-webkit-line-clamp: 2` | **Article** title in row; card headings |
| `text-body` | `13px` (`0.8125rem`) | `20px` (`1.54`) | `400` (`500` on buttons) | `font-family: var(--font-sans)` | URL input, buttons, empty and error body |
| `text-meta` | `12px` (`0.75rem`) | `19px` (`1.58`) | `400` (`500` on errors) | `font-variant-numeric: tabular-nums` | Labels, helper text, artist, counts, saved path, Korean error text |
| `text-badge` | `12px` (`0.75rem`) | `18px` (`1.50`) | `600` | `white-space: nowrap` | Korean status badges (`대기 중`, `확인 중`, `다운로드 중`, `완료`, `실패`), language pills |
| `text-tech` | `11px` (`0.6875rem`) | `16px` (`1.45`) | `400` | `font-family: var(--font-mono)` | Secondary English error code and backend diagnostic message |

#### Control sizing, spacing, radius, and motion tokens

- **Button and column widths for Korean labels:** `다운로드` / `추가 중...` button `min-width: 108px`; `다시 연결` / `연결 중...` button `min-width: 112px`; known-total progress readout (`이미지 1200 / 1200 · 100%`) `min-width: 164px`; apply `white-space: nowrap` on all buttons, status badges, and language pills so Korean labels never break across lines.
- **Spacing (4px grid):** `--space-1: 4px`, `--space-2: 8px`, `--space-3: 12px`, `--space-4: 16px`, `--space-6: 24px`, `--space-8: 32px`.
- **Radius:** `--radius-sm: 4px` (badges, language pills, progress track, saved-path pill, failed-row error callout), `--radius-md: 6px` (input, buttons), `--radius-lg: 8px` (queue card container, centered state cards).
- **Motion:** `--duration-fast: 100ms` (hover and focus transitions), `--duration-normal: 160ms` (determinate progress width and color transitions), `--easing-standard: cubic-bezier(0.2, 0, 0, 1)` (finite transitions), and `--duration-indeterminate: 1400ms` with `ease-in-out` (sliding indeterminate bar). Under `prefers-reduced-motion: reduce`, set fast and normal durations to `0ms` and disable the indeterminate keyframe animation.

#### Color tokens and WCAG 2.1 AA contrast ratios

Every normal text pair meets `>= 4.5:1` and every UI boundary, focus ring, and progress fill meets `>= 3.0:1` in both themes.

| CSS custom property | Light hex | Dark hex | Verified WCAG contrast ratios (Light / Dark) | Role |
| --- | --- | --- | --- | --- |
| `--bg-window` | `#F3F4F6` | `#181A1F` | Base background | Window canvas, input bar |
| `--bg-card` | `#FFFFFF` | `#20232A` | Primary container | Header bar, input field, queue card, state cards |
| `--bg-subtle` | `#F8F9FB` | `#262A33` | Subtle inset | Language pills, saved-path pill, startup error detail |
| `--bg-hover` | `#EEF1F5` | `#2C313C` | Interactive hover | Secondary hover backgrounds |
| `--text-primary` | `#111827` | `#F3F4F6` | On `--bg-card`: `17.74:1` / `14.29:1`; on `--bg-window`: `16.12:1` / `15.82:1` | Headings, **Article** titles, input value, saved path |
| `--text-secondary` | `#4B5563` | `#B8C0CC` | On `--bg-card`: `7.56:1` / `8.57:1`; on `--bg-window`: `6.87:1` / `9.49:1`; on `--status-failed-bg`: `6.62:1` / `8.41:1` | Artists, language pill text, helper text, counts, partial failure note |
| `--text-muted` | `#596370` | `#939DAB` | On `--bg-card`: `6.10:1` / `5.73:1`; on `--bg-window`: `5.54:1` / `6.34:1`; on `--status-failed-bg`: `5.34:1` / `5.62:1` | Placeholder text, `작가 미상`, `#id`, secondary English error detail |
| `--border-subtle` | `#E2E6EC` | `#313744` | Structural divider (decorative) | Row dividers, header divider, card outlines |
| `--border-control` | `#858E9B` | `#6B7485` | On `--bg-card`: `3.31:1` / `3.34:1`; on `--bg-window`: `3.01:1` / `3.70:1` | Text input border (meets WCAG 1.4.11 non-text `>= 3.0:1`) |
| `--accent` | `#005FB8` | `#60A5FA` | With `--accent-text`: `6.31:1` / `7.36:1` | Primary `다운로드` and `다시 연결` buttons |
| `--accent-hover` | `#004E98` | `#7CB7FF` | With `--accent-text`: `8.26:1` / `8.98:1` | Primary button hover state |
| `--accent-text` | `#FFFFFF` | `#0B1220` | On `--accent`: `6.31:1` / `7.36:1` | Text inside filled primary buttons |
| `--focus-ring` | `#005FB8` | `#7CB7FF` | On `--bg-card`: `6.31:1` / `7.54:1`; on `--bg-window`: `5.73:1` / `8.35:1` | `2px` `:focus-visible` outline |
| `--progress-track` | `#DFE4EC` | `#343B48` | Track background | Progress bar background track |
| `--progress-fill` | `#005FB8` | `#60A5FA` | On `--progress-track`: `4.94:1` / `4.43:1`; on `--bg-card`: `6.31:1` / `6.19:1` | Active determinate and indeterminate progress fill |
| `--status-queued-bg` | `#ECEFF3` | `#2D323D` | Badge background | `대기 중` badge fill |
| `--status-queued-text` | `#374151` | `#D1D5DB` | On `--status-queued-bg`: `8.94:1` / `8.72:1` | `대기 중` badge text |
| `--status-active-bg` | `#E8F2FC` | `#1A2B42` | Badge background | `확인 중` and `다운로드 중` badge fill |
| `--status-active-text` | `#004B91` | `#93C5FD` | On `--status-active-bg`: `7.68:1` / `7.93:1` | `확인 중` and `다운로드 중` badge text |
| `--status-done-bg` | `#E6F4EA` | `#163024` | Badge background | `완료` badge fill |
| `--status-done-text` | `#136535` | `#6EE7A8` | On `--status-done-bg`: `6.29:1` / `9.21:1` | `완료` badge text |
| `--status-failed-bg` | `#FDECEC` | `#3B1B1E` | Badge and callout background | `실패` badge and row error callout background |
| `--status-failed-text` | `#B42318` | `#FCA5A5` | On `--status-failed-bg`: `5.76:1` / `8.13:1`; on `--bg-window`: `5.97:1` / `9.17:1` | `실패` badge, inline submit error, primary Korean failure text |
| `--status-failed-border` | `#D92D20` | `#F87171` | On `--bg-card`: `4.83:1` / `5.69:1`; on `--status-failed-bg`: `4.23:1` / `5.58:1` | Invalid input border and `3px` failed-row callout accent |
| `--disabled-bg` | `#E5E7EB` | `#2B303A` | Disabled button fill | Disabled primary button background |
| `--disabled-text` | `#5B6472` | `#949EAE` | On `--disabled-bg`: `4.83:1` / `4.89:1` | Disabled primary button label |

*(Warning tokens used by [settings.md](./settings.md#5-visual-tokens-delta-from-main-windowmd), [url-intake.md](./url-intake.md#4-accessibility-keyboard-path-and-shared-live-region), and future Part 2 hold banners: `--status-warn-bg` `#FEF4E2` / `#382914`, `--status-warn-text` `#8A4B00` / `#FCD34D`, `--status-warn-border` `#B56200` / `#F59E0B`, and `--danger-hover-bg` `#FAD8D8` / `#4C2226`.)*

**이슈 #7 상태·확인 막대 색 재사용과 검증된 WCAG 대비율 (새 색 토큰 추가 없음):**
- `일시정지` 배지 (`--status-warn-text` / `--status-warn-bg`): 밝음 `6.24:1` / 어두움 `9.74:1`
- `일시정지` 진행 막대 채움 (`--status-warn-border` / `--progress-track`): 밝음 `3.49:1` / 어두움 `5.24:1` (`--bg-card` 대비 `4.46:1` / `7.32:1`)
- `취소` 배지 (`--text-muted` / `--bg-subtle` + `1px solid var(--border-subtle)`): 밝음 `5.79:1` / 어두움 `5.24:1`
- `취소` 행 제목 (`--text-secondary` / `--bg-card`): 밝음 `7.56:1` / 어두움 `8.57:1`
- 취소 확인 막대(`.confirm-bar`: `--status-warn-bg`, `--status-warn-text`, `--status-warn-border`)와 `이미지 지우고 취소` 호버(`--status-failed-text` / `--danger-hover-bg`): 밝음 `4.97:1` / 어두움 `7.07:1`

**이슈 #8 보류 배너·보류 행 색 재사용과 검증된 WCAG 대비율 (새 색 토큰 추가 없음):**
- 경고 톤 배너(`clearanceRequired` 초기·`networkBlocked`): 제목 `--status-warn-text` / `--status-warn-bg` (`6.24:1` / `9.74:1`), 본문 `--text-secondary` / `--status-warn-bg` (`6.93:1` / `7.66:1`), 하단 테두리 `--status-warn-border` / `--bg-window` (`4.05:1` / `8.11:1`), `compactPrimaryButton` `--accent` 및 `:focus-visible` `--focus-ring` / `--status-warn-bg` (`3.05:1` / `13.04:1` · `14.54:1`)
- 실패 톤 배너(`clearanceRequired` `rejected: true`·`failed`): 제목 `--status-failed-text` / `--status-failed-bg` (`5.76:1` / `8.13:1`), 본문 `--text-secondary` / `--status-failed-bg` (`6.62:1` / `8.41:1`), 하단 테두리 `--status-failed-border` / `--bg-window` (`4.39:1` / `6.29:1`), `--accent` 및 `--focus-ring` / `--status-failed-bg` (`3.06:1` / `13.52:1` · `15.08:1`)
- 활성 톤 배너(`verifying`·`checking`): 제목 `--status-active-text` / `--status-active-bg` (`7.68:1` / `7.93:1`), 본문 `--text-secondary` / `--status-active-bg` (`6.67:1` / `7.80:1`), 하단 테두리 `--accent` / `--bg-window` (`5.73:1` / `6.85:1`), `--accent` 및 `--focus-ring` / `--status-active-bg` (`3.26:1` / `9.50:1` · `10.60:1`)
- 보류 행 `보류 중` 배지(`--status-queued-text` / `--status-queued-bg`): 밝음 `8.94:1` / 어두움 `8.72:1`
- 보류 행 정지 진행 막대 채움(`.progress.held`: `--text-muted` / `--progress-track`): 밝음 `4.78:1` / 어두움 `4.10:1` (`--bg-card` 대비 `6.10:1` / `5.73:1`)

---

### 7. Centralized interface wording table

Keep every user-visible and screen-reader Korean string in one TypeScript module keyed by these stable identifiers so wording edits and future localization touch only one file. Every interpolated template avoids batchim-dependent Korean particles (`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`) after variable text by using colon labels or invariant counter units (`장`, `건`, `명`).

#### Core interface strings

| Key | Korean text | English gloss |
| --- | --- | --- |
| `app.title` | `HentaiPaw Downloader` | Application name in title bar and header |
| `input.sectionAriaLabel` | `작품·목록 URL 입력` | Accessible label for URL submission section |
| `input.label` | `작품·목록 URL` *(Issue #16에서 갱신 — [listing.md 9절](./listing.md#기존-문구-변경--제거))* | Visible label above URL input |
| `input.placeholder` | `https://hentaipaw.com/articles/123456` | Example Article URL placeholder |
| `input.helper` | *(Updated in [url-intake.md](./url-intake.md#5-centralized-interface-wording-table))* | Helper caption below `<textarea>` when idle |
| `input.submit` | `다운로드` | Primary submit button (idle) |
| `input.submitting` | `추가 중...` | Primary submit button (pending submit) |
| `boot.loading` | `다운로드 작업을 불러오는 중...` | Initial startup loading message |
| `boot.error.title` | `다운로더에 연결할 수 없습니다` | Startup error card heading |
| `boot.error.body` | `시작할 때 백그라운드 서비스가 응답하지 않았습니다.` | Startup error card body |
| `boot.error.retry` | `다시 연결` | Startup error recovery button (idle) |
| `boot.error.retrying` | `연결 중...` | Startup error recovery button (pending) |
| `empty.title` | `다운로드 작업이 없습니다` | Empty state card heading |
| `empty.body` *(Issue #11에서 갱신, Issue #16에서 목록 URL을 포함하도록 갱신 — [listing.md 9절](./listing.md#기존-문구-변경--제거))* | `위 입력란에 작품이나 목록 URL, 또는 글을 붙여넣고 '다운로드'를 누르거나, 브라우저 링크를 창에 끌어다 놓으면 이미지가 저장됩니다.` | 빈 목록 안내 본문(폴더만 가정하지 않도록 갱신) |
| `queue.heading` | `다운로드 작업` | Queue section `<h2>` heading |
| `queue.summaryActive` | `진행 중 {count}건` | Queue header summary segment when active > 0 |
| `queue.summaryCompleted` | `완료 {count}건` | Queue header summary segment when completed > 0 |
| `queue.summaryFailed` | `실패 {count}건` | Queue header summary segment when failed > 0 |
| `queue.listAriaLabel` | `다운로드 작업 영역` | Scrollable queue list `aria-label` |
| `status.queued` | `대기 중` | Status badge: queued |
| `status.resolving` | `확인 중` | Status badge: resolving |
| `status.downloading` | `다운로드 중` | Status badge: downloading |
| `status.completed` | `완료` | Status badge: completed |
| `status.failed` | `실패` | Status badge: failed |
| `row.articleIdFallback` | `작품 #{articleId}` | Row 1 title before metadata resolves (or when title is blank) |
| `row.queuedMeta` | `작품 정보 확인 대기 중` | Row 2 text when `queued` before metadata resolves |
| `row.resolvingMeta` | `작품 정보와 이미지 구성을 확인하는 중...` | Row 2 text when `resolving` before metadata resolves |
| `row.artistUnknown` | `작가 미상` | Row 2 artist when both `artists` and `groups` are empty |
| `row.artistOverflow` | `{first}, {second} 외 {remaining}명` | Row 2 artist format when more than 2 names exist |
| `row.groupTooltip` | `그룹: {groups}` | `title` tooltip when falling back to `groups` |
| `row.languageMissing` | `알 수 없음` | Row 2 language pill when `language.kind === "missing"` |
| `row.languageMissingAria` | `언어: 알 수 없음` | `aria-label` for `missing` language pill |
| `row.languageUnrecognizedAria` | `언어: {name}` | `aria-label` for `unrecognized` language pill |
| `progress.ariaLabel` | `다운로드 진행률: {title}` | Progress bar `aria-label` |
| `progress.queued` | `대기 중` | 전체 수량이 없거나 `completed === 0`인 `queued` 행의 Row 3 문구와 `aria-valuetext` |
| `progress.resolving` | `작품 확인 중...` | Row 3 text when `resolving` |
| `progress.ariaResolving` | `작품 확인 중` | Progress bar `aria-valuetext` when `resolving` |
| `progress.starting` | `다운로드 시작 중...` | Row 3 text when `downloading`, total unknown, 0 Slides |
| `progress.unknownCount` | `이미지 {completed}장 다운로드됨` | Row 3 text when `downloading`, total unknown, >= 1 Slide |
| `progress.knownCount` | `이미지 {completed} / {total} · {percent}%` | 전체 수량 있음인 `downloading`·`paused` 행, 그리고 전체 수량 있음 + `completed > 0`인 `queued` 행의 Row 3 문구 |
| `progress.ariaKnown` | `이미지 {total}장 중 {completed}장 완료, {percent}%` | 전체 수량 있음인 `downloading` 행과 전체 수량 있음 + `completed > 0`인 `queued` 행의 진행 막대 `aria-valuetext` |
| `progress.ariaUnknown` | `이미지 {completed}장 다운로드됨, 전체 수량 미정` | Progress bar `aria-valuetext` when total unknown |
| `completed.savedLabel` | `저장 위치:` | `completed` 행(`outputFolder` 또는 `outputArchive`가 있을 때)과 `failed` 행(`progress.completed > 0`이고 둘 중 하나가 있을 때)의 Row 3 앞표지 |
| `completed.slideCount` | `이미지 {count}장` | Row 3 Slide count on `completed` row |
| `failed.slideContext` | `오류 위치: 이미지 #{slideIndex}` | Row 3 context label when `error.slideIndex` is present |
| `failed.pathLabel` | `문제 경로:` | Row 3 context prefix when `error.path` is present (`io_error`, `storage_error`, or Settings errors) |
| `failed.stoppedKnown` | `이미지 {total}장 중 {completed}장 저장 후 중단됨` | Row 3 partial count on `failed` row when completed > 0 and total known |
| `failed.stoppedUnknown` | `이미지 {completed}장 저장 후 중단됨` | Row 3 partial count on `failed` row when completed > 0 and total unknown |
| `sr.progressKnown` | `진행 상황: {title}, 이미지 {total}장 중 {completed}장 완료, {percent}%.` | Polite live announcement on throttled known-total milestone |
| `sr.progressUnknown` | `진행 상황: {title}, 이미지 {completed}장 다운로드됨.` | Polite live announcement on throttled unknown-total interval |
| `sr.completedCount` | `다운로드 완료: {title}, 이미지 {count}장 저장됨.` | Polite live announcement on completion when count > 0 |
| `sr.completedNoCount` | `다운로드 완료: {title}.` | Polite live announcement on completion when count is 0 or unknown |
| `sr.failed` | `다운로드 실패: {title}. {message}` | Polite live announcement on failure (Korean message only) |
| `sr.submitFailed` | `URL 추가 실패: {message}` | Polite live announcement when an in-flight `submit_text` rejects while a modal covers the `inert` main window |
| `lang.ja` | `일본어` | Core BCP 47 language label (`ja`) |
| `lang.en` | `영어` | Core BCP 47 language label (`en`) |
| `lang.zh` | `중국어` | Core BCP 47 language label (`zh`) |
| `lang.ko` | `한국어` | Core BCP 47 language label (`ko`) |
| `lang.es` | `스페인어` | Core BCP 47 language label (`es`) |
| `lang.ru` | `러시아어` | Core BCP 47 language label (`ru`) |
| `lang.pt` | `포르투갈어` | Core BCP 47 language label (`pt`) |
| `lang.fr` | `프랑스어` | Core BCP 47 language label (`fr`) |
| `lang.th` | `태국어` | Core BCP 47 language label (`th`) |
| `lang.vi` | `베트남어` | Core BCP 47 language label (`vi`) |
| `lang.it` | `이탈리아어` | Core BCP 47 language label (`it`) |
| `lang.de` | `독일어` | Core BCP 47 language label (`de`) |

#### 작업별 제어 문구 (Issue #7, 2026-12-27 확정)

| Key | Korean text | 나오는 때 |
| --- | --- | --- |
| `queue.summaryPaused` | `일시정지 {count}건` | 대기열 요약 줄(`paused > 0`일 때) |
| `queue.summaryCancelled` | `취소 {count}건` | 대기열 요약 줄(`cancelled > 0`일 때) |
| `status.paused` | `일시정지` | `paused` 상태 배지 |
| `status.cancelled` | `취소` | `cancelled` 상태 배지 |
| `progress.paused` | `일시정지됨` | `paused`이면서 전체 수량 미정·`completed === 0`일 때 Row 3 문구와 `aria-valuetext` |
| `progress.ariaPausedKnown` | `일시정지됨, 이미지 {total}장 중 {completed}장 완료, {percent}%` | `paused`이면서 전체 수량 있음일 때 진행 막대 `aria-valuetext` |
| `progress.ariaPausedUnknown` | `일시정지됨, 이미지 {completed}장 다운로드됨, 전체 수량 미정` | `paused`이면서 전체 수량 미정·`completed > 0`일 때 진행 막대 `aria-valuetext` |
| `cancelled.note` | `취소한 작업입니다. 다시 받으려면 작품 URL을 추가해 주세요.` | `cancelled` 행 Row 3 안내 문구 |
| `action.ariaLabel` | `{label}: {title}` | 모든 행 동작 버튼·취소 확인 버튼·오류 닫기 버튼의 `aria-label` (대기 중에도 현재 버튼 문구로 조합) |
| `action.pause` | `일시정지` | `queued`·`resolving`·`downloading` 행의 일시정지 버튼 |
| `action.pausing` | `일시정지 중...` | `pause_job` 응답 대기 중 버튼 |
| `action.resume` | `재개` | `paused` 행의 재개 버튼 |
| `action.resuming` | `재개 중...` | `resume_job` 응답 대기 중 버튼 |
| `action.cancel` | `취소` | `queued`·`resolving`·`downloading`·`paused` 행의 취소 버튼 |
| `action.cancelling` | `취소 중...` | `cancel_job` 응답 대기 중 버튼(즉시 취소 및 확인 막대 확인 버튼 공통) |
| `action.retry` | `재시도` | 일반 `failed` 행의 재시도 버튼 |
| `action.retrying` | `재시도 중...` | `retry_job` 응답 대기 중 버튼 |
| `action.startOver` | `처음부터 다시 받기` | `article_changed` `failed` 행의 처음부터 다시 받기 버튼 |
| `action.startingOver` | `다시 시작 중...` | `start_over_job` 응답 대기 중 버튼 |
| `action.cancelConfirm.prompt` | `취소하면 지금까지 받은 이미지를 지웁니다. 되돌릴 수 없습니다.` | `progress.completed > 0`인 작업에서 `취소`를 눌렀을 때 인라인 확인 막대 경고 문구 (`role="alert"`) |
| `action.cancelConfirm.keep` | `작업 유지` | 취소 확인 막대의 안전 기본 버튼(초점 받음) |
| `action.cancelConfirm.confirm` | `이미지 지우고 취소` | 취소 확인 막대의 파괴적 확인 버튼 |
| `action.errorDismissAria` | `오류 닫기` | 행 동작 거부 오류 상자의 `×` 버튼 `title` 및 `action.ariaLabel`의 `{label}` |
| `sr.jobPaused` | `일시정지됨: {title}.` | `pause_job`으로 `paused`가 되었을 때 공유 `role="status"` |
| `sr.jobResumed` | `재개됨: {title}.` | `resume_job`으로 `queued`·`resolving`·`downloading`이 되었을 때 공유 `role="status"` |
| `sr.jobCancelled` | `취소됨: {title}.` | `cancel_job`으로 `cancelled`가 되었을 때 공유 `role="status"` |
| `sr.jobRetried` | `재시도 시작: {title}.` | `retry_job`으로 `queued`·`resolving`·`downloading`이 되었을 때 공유 `role="status"` |
| `sr.jobStartedOver` | `처음부터 다시 시작: {title}.` | `start_over_job`으로 `queued`·`resolving`·`downloading`이 되었을 때 공유 `role="status"` |
| `sr.jobActionFailed` | `작업 제어 실패: {title}. {message}` | 설정 모달이 열려 메인 창이 `inert`인 동안 행 동작 명령이 거부되었을 때 공유 `role="status"` 지연 알림 |
| `error.jobAction.storage` | `작업 상태를 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` | 행 동작 명령이 `storage_error`로 거부되었을 때 행 하단 `.callout` |
| `error.jobAction.unknown` | `알 수 없는 오류로 요청을 처리하지 못했습니다.` | 행 동작 명령이 알 수 없는 미래 `ErrorCode`로 거부되었을 때 행 하단 `.callout` |

#### 대기열 보류 문구 (Issue #8, 2026-12-28 확정)

*(인증 배너 버튼 문구는 [clearance.md 6절](./clearance.md#6-확정-한국어-문구-표-srctextts-반영-기준)의 `clearance.action.*` 5종을, 배너 안 거부 오류 닫기는 `action.errorDismissAria`(`오류 닫기`)를, 거부 사유는 `clearanceOpenErrorText`를 재사용한다.)*

| Key | Korean text | 나오는 때 |
| --- | --- | --- |
| `queue.summaryHeld` | `보류 중 {count}건` | 대기열 보류 배너가 보일 때 대기열 요약 줄(`진행 중 {count}건` 대체) |
| `status.held` | `보류 중` | 보류 중인 `resolving`·`downloading` 행 Row 1 상태 배지 |
| `progress.held` | `보류 중` | 보류 중인 `resolving` 행과 수량 미정·`completed === 0` `downloading` 행의 Row 3 문구와 `aria-valuetext` |
| `progress.ariaHeldKnown` | `보류 중, 이미지 {total}장 중 {completed}장 완료, {percent}%` | 보류 중인 수량 있음 `downloading` 행(및 수량 있음·`completed > 0` `queued` 행)의 진행 막대 `aria-valuetext` |
| `progress.ariaHeldUnknown` | `보류 중, 이미지 {completed}장 다운로드됨, 전체 수량 미정` | 보류 중인 수량 미정·`completed > 0` `downloading` 행의 진행 막대 `aria-valuetext` |
| `hold.clearance.title` | `보안 인증 필요` | 보안 인증 보류 배너 제목(`clearanceRequired`, `rejected: false`, 창 미열림·확인 실패 아님) |
| `hold.clearance.body` | `사이트에서 보안 인증을 요청해 다운로드를 보류했습니다. 인증을 마치면 자동으로 이어집니다.` | 보안 인증 보류 배너 본문(`clearanceRequired`, `rejected: false`, 창 미열림·확인 실패 아님) |
| `hold.clearanceVerifying.title` | `보안 인증 진행 중` | 보안 인증 보류 배너 제목(`clearanceRequired` + `verifying`) |
| `hold.clearanceVerifying.body` | `열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 다운로드가 자동으로 이어집니다.` | 보안 인증 보류 배너 본문(`clearanceRequired` + `verifying`) |
| `hold.clearanceChecking.title` | `보안 인증 확인 중` | 보안 인증 보류 배너 제목(`clearanceRequired` + `checking`) |
| `hold.clearanceChecking.body` | `보안 인증 결과를 확인하는 중입니다. 통과하면 다운로드가 자동으로 이어집니다.` | 보안 인증 보류 배너 본문(`clearanceRequired` + `checking`) |
| `hold.clearanceFailed.title` | `보안 인증 실패` | 보안 인증 보류 배너 제목(`clearanceRequired`, `rejected: false`, `ClearanceStatus.state === 'failed'`) |
| `hold.clearanceFailed.body` | `보안 인증을 확인하지 못했습니다. 인증 창을 다시 열어 주세요. 원인은 오른쪽 위 '보안 인증 실패'에서 확인할 수 있습니다.` | 보안 인증 보류 배너 본문(`clearanceRequired`, `rejected: false`, `ClearanceStatus.state === 'failed'`) |
| `hold.clearanceRejected.title` | `보안 인증 다시 필요` | 보안 인증 재요청 보류 배너 제목(`clearanceRequired`, `rejected: true`, `verifying`·`checking` 아님) |
| `hold.clearanceRejected.body` | `보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 다운로드가 자동으로 이어집니다.` | 보안 인증 재요청 보류 배너 본문(`clearanceRequired`, `rejected: true`, `verifying`·`checking` 아님) |
| `hold.network.title` | `서버에 연결할 수 없음` | 네트워크 보류 배너 제목(`networkBlocked`) |
| `hold.network.body` | `서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.` | 네트워크 보류 배너 본문(`networkBlocked`) |
| `sr.holdClearance` | `보안 인증이 필요해 다운로드를 보류했습니다. 인증을 마치면 자동으로 이어집니다.` | 공유 `role="status"` (`clearanceRequired`, `rejected: false` 보류 시작) |
| `sr.holdClearanceRejected` | `보안 인증을 마쳤지만 사이트에서 다시 인증을 요청해 다운로드를 보류했습니다. 인증 창을 다시 열어 주세요.` | 공유 `role="status"` (`clearanceRequired`, `rejected: true` 보류 시작) |
| `sr.holdNetworkBlocked` | `서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.` | 공유 `role="status"` (`networkBlocked` 보류 시작) |
| `sr.holdClearanceCleared` | `보안 인증이 완료되어 다운로드를 이어갑니다.` | 공유 `role="status"` (`clearanceRequired` 보류가 풀리고 활성 작업이 남아 있을 때) |
| `sr.holdNetworkCleared` | `서버에 다시 연결되어 다운로드를 이어갑니다.` | 공유 `role="status"` (`networkBlocked` 보류가 풀리고 활성 작업이 남아 있을 때) |

#### 요청 제한 대기 문구 (Issue #46)

*(대기 시간 조각 `{remaining}`·`{duration}`은 3-2절 규칙대로 1분 미만 `{seconds}초`, 1분 이상 1시간 미만 `{minutes}분 {seconds}초`(초 0이면 `{minutes}분`), 1시간 이상 `{hours}시간 {minutes}분`(분 0이면 `{hours}시간`)을 쓴다.)*

| Key | Korean text | 나오는 때 |
| --- | --- | --- |
| `hold.rateLimit.title` | `서버 요청 제한으로 대기 중` | 메인 창 요청 제한 대기 배너 및 목록 선택 창 요청 제한 대기 상자 제목 |
| `hold.rateLimit.body` | `약 {remaining} 후 다운로드가 자동으로 이어집니다.` | 메인 창 요청 제한 대기 배너 본문(남은 시간 `> 0`) |
| `hold.rateLimit.bodySoon` | `곧 다운로드가 자동으로 이어집니다.` | 메인 창 요청 제한 대기 배너 본문(`0초` 도달 후 아직 이어지지 않은 짧은 순간) |
| `duration.seconds` | `{seconds}초` | 남은 시간 · `retryAfterSeconds` 표기(1분 미만) |
| `duration.minutes` | `{minutes}분` | 남은 시간 · `retryAfterSeconds` 표기(1분 이상 1시간 미만, 초 `0`) |
| `duration.minutesSeconds` | `{minutes}분 {seconds}초` | 남은 시간 · `retryAfterSeconds` 표기(1분 이상 1시간 미만, 초 `> 0`) |
| `duration.hours` | `{hours}시간` | 남은 시간 · `retryAfterSeconds` 표기(1시간 이상, 분 `0`) |
| `duration.hoursMinutes` | `{hours}시간 {minutes}분` | 남은 시간 · `retryAfterSeconds` 표기(1시간 이상, 분 `> 0`) |
| `sr.holdRateLimit` | `서버 요청 제한으로 대기 중입니다. 약 {remaining} 후 다운로드가 자동으로 이어집니다.` | 공유 `role="status"` (메인 창 요청 제한 대기 배너가 새로 표시될 때 1회) |
| `sr.holdRateLimitCleared` | `서버 요청 제한이 풀려 다운로드를 이어갑니다.` | 공유 `role="status"` (메인 창 요청 제한 대기가 풀리고 기다리던 작업이 하나라도 아직 활성일 때 1회) |

#### 저장 형식·완료 저장 위치 문구 (Issue #11, 2026-12-28 확정)

*(기존 `sr.completedCount`, `sr.completedNoCount`, `io_error`, `failed.stoppedKnown`·`failed.stoppedUnknown`은 폴더만 가정하지 않으므로 검토 후 그대로 유지한다. 설정 모달의 `저장 형식` 문구와 `settings.metadataSidecars.help`, `output_template_invalid_path` 갱신은 [settings.md 6절](./settings.md#6-centralized-interface-wording-table)에 둔다.)*

| Key | Korean text | 나오는 때 |
| --- | --- | --- |
| `empty.body` *(갱신)* | `위 입력란에 작품이나 목록 URL, 또는 글을 붙여넣고 '다운로드'를 누르거나, 브라우저 링크를 창에 끌어다 놓으면 이미지가 저장됩니다.` | 빈 대기열 카드 본문(`이미지가 폴더에 저장됩니다`를 형식 중립 문구로 갱신) |
| `completed.bothSuffix` *(추가)* | `(+ .cbz)` | 완료 행에서 `outputFolder`와 `outputArchive`가 모두 있을 때 폴더 경로 뒤에 붙는 시각 표시(`aria-hidden="true"`, `title={outputArchive}`) |
| `completed.bothSuffixSr` *(추가)* | `같은 위치에 같은 이름의 .cbz 파일 함께 저장됨` | `completed.bothSuffix` 바로 뒤 `.sr-only` 화면 낭독 문구 |

#### Backend `ErrorCode` strings (shared job codes plus unknown fallbacks)

Translate exclusively from `EngineError.code` (serialized `snake_case`), never by parsing `EngineError.message`. Show `{code} · {message}` only as secondary technical detail (`text-tech`, `--text-muted`, `lang="en"`). Settings-specific download-root error codes (`download_root_*`) and Settings overrides for `storage_error` live in [settings.md Section 6](./settings.md#6-centralized-interface-wording-table). `invalid_article_url` was removed in Issue #13.

| `ErrorCode` or fallback key | Korean text | English gloss |
| --- | --- | --- |
| `not_found` | `작품이나 이미지를 찾을 수 없습니다. 삭제되었거나 잘못된 주소일 수 있습니다.` | Article or Slide not found (HTTP 404) |
| `access_denied` | `사이트에서 접근을 거부했습니다.` | Site denied access (HTTP 403 without challenge) |
| `rate_limited` (without `retryAfterSeconds` or `0`) | `서버 요청 제한으로 다운로드하지 못했습니다. 잠시 후 다시 시도해 주세요.` | Server rate limit reached; try again later |
| `rate_limited` (with `retryAfterSeconds > 0`) *(Issue #46에서 60초 이상 표기 일반화)* | `서버 요청 제한으로 다운로드하지 못했습니다. 약 {duration} 후 다시 시도해 주세요.` | Server rate limit reached; try again after formatted duration (1분 미만은 기존 `약 {seconds}초 후`와 동일) |
| `http_error` (without `status`) | `서버가 오류로 응답했습니다.` | Server returned an error HTTP response |
| `http_error` (with `status`) | `서버가 오류로 응답했습니다. (HTTP {status})` | Server returned HTTP error response with status code |
| `network_error` | `네트워크 연결 문제나 시간 초과로 서버와 통신하지 못했습니다.` | Request failed before HTTP status (connection, timeout, body read) |
| `challenge_required` | `사이트와 다른 서버(예: 이미지 서버)에서 보안 인증을 요청해 인증 창으로 처리할 수 없습니다. 잠시 후 '재시도'를 눌러 주세요.` | 사이트와 다른 출처 서버가 보안 인증을 요청해 인증 창으로 처리할 수 없음 (`재시도` 안내) |
| `clearance_rejected` | `보안 인증이 취소되어 다운로드를 진행할 수 없습니다.` | Clearance verification was dismissed by the user |
| `clearance_unavailable` | `보안 인증이 필요합니다. 오른쪽 위 '보안 인증' 버튼에서 인증을 마친 뒤 '재시도'를 눌러 주세요.` | 사이트가 보안 인증을 요청해 중단됨. 헤더 '보안 인증' 버튼에서 인증을 마친 뒤 `재시도` 안내 |
| `connection_reset_exhausted` | `서버 연결이 계속 끊어져 접속하지 못했습니다. 잠시 후 '재시도'를 눌러 주세요.` | 연결 수립 재시도가 소진됨 (`재시도` 안내) |
| `unexpected_content` | `서버에서 예상과 다른 형식의 응답을 받았습니다. 손상되었거나 차단된 응답일 수 있습니다.` | Response body was not usable content (such as non-UTF-8 document) |
| `site_layout_changed` | `작품 정보나 이미지 구성을 읽을 수 없습니다. 사이트 구조가 바뀌었을 수 있습니다.` | Site HTML or Flight layout did not match expected structure |
| `article_changed` | `사이트에서 이 작품의 이미지가 바뀌어 이어받을 수 없습니다. '처음부터 다시 받기'를 누르면 받아 둔 이미지를 지우고 새로 받습니다.` | 이어받기 전 비교에서 **Slide Sequence**가 달라져 중단됨 (`처음부터 다시 받기` 안내) |
| `io_error` | `파일을 저장하지 못했습니다. 저장 폴더의 권한이나 디스크 공간을 확인해 주세요.` | File-system write or access failure |
| `storage_error` | `앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` | SQLite / app data persistence failure on a **Download Job** |
| `configuration_error` | `앱의 사이트 주소 설정이 올바르지 않아 사이트에 접속할 수 없습니다.` | Engine could not build a request URL from configured site base URL |
| `internal_error` | `앱 내부 오류로 다운로드 작업을 완료하지 못했습니다.` | Internal engine failure before worker execution |
| `error.submit.unknown` | `알 수 없는 오류로 URL을 추가하지 못했습니다.` | Fallback when `submit_text` returns an unrecognized `ErrorCode` |
| `error.job.unknown` | `알 수 없는 오류로 다운로드에 실패했습니다.` | Fallback when `DownloadJob.error` has an unrecognized `ErrorCode` |

#### Displaying optional `EngineError` fields

- **`retryAfterSeconds` (`rate_limited`):** `retryAfterSeconds > 0`일 때 3-2절의 대기 시간 표기 규칙(`{duration}`: 1분 미만 `{seconds}초`, 몇 분 `{minutes}분 {seconds}초`/`{minutes}분`, 1시간 이상 `{hours}시간 {minutes}분`/`{hours}시간`)으로 바꿔 주 한국어 문구에 넣는다. 없거나 `0`이면 생략한다. (이슈 #46 계약 5·7에 따라 작업·목록·보안 인증 확인 실패의 `rate_limited` 본뜻은 그대로 유지하며, 60초를 넘는 값도 읽기 쉽게 같은 표기 규칙을 적용한다.)
- **`status` (`http_error`, `not_found`, `access_denied`, `rate_limited`):** Append `(HTTP {status})` to the primary Korean message on `http_error` so the specific status code is visible. On `not_found`, `access_denied`, and `rate_limited`, do not repeat the status number in the primary Korean text; it already appears in the secondary `{code} · {message}` line.
- **`slideIndex` (1-based position in the **Slide Sequence**):** Render `오류 위치: 이미지 #{slideIndex}` (`failed.slideContext`) in `--text-secondary` below the primary Korean message. When `progress.completed > 0`, join them on one line with ` · ` (for example, `오류 위치: 이미지 #13 · 이미지 45장 중 12장 저장 후 중단됨`).
- **`path` (`io_error`, `storage_error`, `download_root_*`):** Render a separate context line below the primary message with `문제 경로:` (`failed.pathLabel`, `--text-secondary`) followed by `<code>` (`--font-mono`, `user-select: all`, `word-break: break-all`, `overflow-wrap: anywhere`) containing `error.path` verbatim.

#### Frontend-side IPC transport failure (not an `ErrorCode`)

When invoking a Tauri command fails to reach the backend and throws before returning an `EngineError`, use these frontend-only keys:

| Key | Korean text | English gloss |
| --- | --- | --- |
| `boot.error.title` / `boot.error.body` | `다운로더에 연결할 수 없습니다` / `시작할 때 백그라운드 서비스가 응답하지 않았습니다.` | Initial `list_jobs` IPC failure at startup |
| `error.ipc.unavailable` | `다운로더 서비스가 응답하지 않습니다.` | `submit_text`, `get_settings`, `update_settings`, `get_clearance_status`, `open_clearance_window`, 또는 작업 제어 명령(`pause_job`·`resume_job`·`cancel_job`·`retry_job`·`start_over_job`)의 IPC 실패 |

#### 트레이와 Windows 알림 문구 (Issue #20, 2027-01-02 확정)

| 항목 | 문구 | 나오는 때 |
| --- | --- | --- |
| 아이콘 설명 | `HentaiPaw Downloader` | 시스템 트레이 아이콘에 마우스를 올렸을 때의 설명 문구 |
| 트레이 메뉴 | `열기` | 트레이 아이콘 오른쪽 클릭 메뉴. 숨어 있거나 최소화된 메인 창을 앞에 띄움 |
| 트레이 메뉴 | `모두 일시정지` | 트레이 아이콘 오른쪽 클릭 메뉴. 진행 중인 **Download Job**(`queued`, `resolving`, `downloading`)이 있을 때만 누를 수 있음 |
| 트레이 메뉴 | `모두 재개` | 트레이 아이콘 오른쪽 클릭 메뉴. `모두 일시정지`로 멈춘 작업이 있을 때만 누를 수 있음(사용자가 하나씩 일시정지한 작업만 있으면 비활성) |
| 트레이 메뉴 | `종료` | 트레이 아이콘 오른쪽 클릭 메뉴. 창이 숨어 있거나 인증 창이 열려 있어도 이미 시작한 파일·DB 쓰기를 마무리한 뒤 앱을 끝냄 |
| 완료 알림 | 제목: `다운로드 완료`<br>본문: `작품 {count}개를 다운로드했습니다.` | 메인 창이 활성 창이 아닐 때 다운로드가 완료되면 띄움. 작품 제목은 넣지 않고 개수만 적음 |
| 처음 숨길 때 안내 | 제목: `다운로드를 계속합니다`<br>본문: `창을 닫아도 트레이에서 계속 받습니다. 앱을 끝내려면 트레이 메뉴에서 종료를 눌러 주세요.` | 진행 중인 작업이 있어 메인 창을 트레이로 처음 숨길 때 띄움. 데이터 폴더마다 한 번만 띄우며 재시작 뒤에도 되풀이하지 않고, 완료 알림과 따로 셈 |

- **`[X]` 닫기:** 진행 중인 **Download Job**(`queued`, `resolving`, `downloading`; `.cbz` 만들기와 결과물 옮기기 포함, 일시정지·완료·실패·취소 제외)이 있을 때 메인 창의 `[X]`를 누르면 창만 숨고 다운로드는 계속된다(숨어 있는 동안 작업이 모두 끝나도 트레이에 남는다). 진행 중인 작업이 없으면 이미 시작한 파일·DB 쓰기를 마무리한 뒤 앱을 끝낸다.
- **트레이 아이콘이 없을 때:** 트레이 아이콘을 만들지 못했거나 알림 영역에 등록되지 않았으면 되돌릴 방법 없이 창을 숨기지 않고, 진행 중인 작업이 있을 때 `[X]`를 누르면 최소화한다.
- **트레이 클릭:** 왼쪽 클릭은 숨어 있거나 최소화된 메인 창을 앞에 띄우고(숨어 있던 동안 바뀐 상태도 바로 반영됨), 오른쪽 클릭은 메뉴를 연다.
- **완료 알림 생략과 30초 묶기:** 메인 창이 활성 창일 때 완료된 작품은 알림을 띄우지 않고 세지도 않는다. 첫 완료는 곧 알리고 그 뒤로는 30초에 한 번까지만 알리며, 그사이 완료된 작품은 다음 알림 하나에 개수로 묶는다. 묶어 둔 알림을 띄울 때 메인 창이 활성 창이면 그 묶음은 띄우지 않고 버린다. 실패·보안 인증 필요·연결 실패는 알림으로 알리지 않는다.

#### 셸 시작 실패 대화상자 문구 (`src-tauri/src/lib.rs`)

Tauri가 메인 창을 띄우기 전에 시작에 실패하면 네이티브 Windows 오류 대화상자를 표시한다. 창 제목은 `HentaiPaw Downloader`를 그대로 쓴다. 단, 같은 데이터 폴더로 앱이 이미 실행 중이면 대화상자를 띄우지 않고 먼저 실행 중이던 앱의 창을 앞에 띄운 뒤 바로 종료하며, 시작 설정이 거부된 경우에도 대화상자 없이 바로 종료한다.

| 상황 | 한국어 문구 | 용도 |
| --- | --- | --- |
| 저장소 열기 실패 (`StartupError::Storage`) | `앱을 시작하지 못했습니다.\n저장된 데이터를 열 수 없습니다.\n\n파일: {path}\n원인: {message}\n\n다른 프로그램이 이 파일을 사용 중이면 닫고 다시 시도해 주세요.` | SQLite 데이터베이스를 열지 못해 앱을 시작할 수 없을 때 |
| 기타 시작 실패 | `앱을 시작하지 못했습니다.\n\n원인: {other}` | 그 밖의 복구 불가능한 시작 오류 |

---

### 8. Wireframes

#### Empty window (initial state after load)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                            [_][O][X]  |
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                              [ 설정 ] |
+----------------------------------------------------------------------------+
| 작품·목록 URL                                                              |
| +---------------------------------------------------------+ +------------+ |
| | https://hentaipaw.com/articles/123456                   | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| 작품이나 목록 URL, 또는 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나,    |
| 링크를 창에 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)                |
+----------------------------------------------------------------------------+
|                                                                            |
|                                                                            |
|             +------------------------------------------------+             |
|             |            다운로드 작업이 없습니다            |             |
|             |                                                |             |
|             |  위 입력란에 작품이나 목록 URL, 또는 글을      |             |
|             |  붙여넣고 '다운로드'를 누르거나, 브라우저      |             |
|             |  링크를 창에 끌어다 놓으면 이미지가 저장됩니다.|             |
|             +------------------------------------------------+             |
|                                                                            |
|                                                                            |
+----------------------------------------------------------------------------+
```

#### Populated window (all five Download Job row states; see [url-intake.md](./url-intake.md#6-wireframes) for multi-line, summary, and drop wireframes, and [settings.md](./settings.md#7-wireframes) for Settings)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                            [_][O][X]  |
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                              [ 설정 ] |
+----------------------------------------------------------------------------+
| 작품·목록 URL                                                              |
| +---------------------------------------------------------+ +------------+ |
| | https://hentaipaw.com/articles/123456                   | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| 작품이나 목록 URL, 또는 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나,    |
| 링크를 창에 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)                |
+----------------------------------------------------------------------------+
| 다운로드 작업  6                         진행 중 4건, 완료 1건, 실패 1건   |
| +------------------------------------------------------------------------+ |
| | 작품 #984210                                               [ 대기 중 ] | |
| | 작품 정보 확인 대기 중                                                 | |
| | [....................................................]         대기 중 | |
| +------------------------------------------------------------------------+ |
| | 작품 #984209                                               [ 확인 중 ] | |
| | 작품 정보와 이미지 구성을 확인하는 중...                               | |
| | [========............................................]  작품 확인 중...| |
| +------------------------------------------------------------------------+ |
| | 夜のスケッチ集 (Japanese Title Verbatim)               [ 다운로드 중 ] | |
| | Artist A, Artist B 외 3명 · [일본어] · #984195                         | |
| | [.............========.....................]  이미지 7장 다운로드됨    | |
| +------------------------------------------------------------------------+ |
| | 봄날의 스케치북 (Korean Title Verbatim)                [ 다운로드 중 ] | |
| | 작가 미상 · [한국어] · #984188                                         | |
| | [##################........................]  이미지 18 / 45 · 40%     | |
| +------------------------------------------------------------------------+ |
| | Quiet Harbor Sketches                                         [ 완료 ] | |
| | Studio North · [Esperanto] · #984102                                   | |
| | 저장 위치: [C:\Downloads\[Studio North] Quiet Harbor...]   이미지 32장 | |
| +------------------------------------------------------------------------+ |
| | Broken Mirror Anthology                                       [ 실패 ] | |
| | Artist C · [알 수 없음] · #984077                                      | |
| | |! 작품이나 이미지를 찾을 수 없습니다. 삭제되었거나 잘못된 주소일 수    | |
| | |  있습니다.                                                           | |
| | |  오류 위치: 이미지 #13 · 이미지 45장 중 12장 저장 후 중단됨          | |
| | |  저장 위치: [C:\Downloads\[Artist C] Broken Mirror...]               | |
| | |  not_found · the requested resource was not found (HTTP 404)         | |
| +------------------------------------------------------------------------+ |
+----------------------------------------------------------------------------+
```

#### 작업별 제어·새 상태·취소 확인·좁은 창 와이어프레임 (Issue #7)

**기본 창(`860px`) — `downloading`, `paused`, 취소 확인 막대, `article_changed`, 행 동작 오류, `cancelled`:**

```text
| 다운로드 작업  5        진행 중 1건, 일시정지 1건, 실패 2건, 취소 1건    |
| +----------------------------------------------------------------------+ |
| | 봄날의 스케치북 (Korean Title Verbatim)                [ 다운로드 중 ] | |
| | 작가 미상 · [한국어] · #984188                    [ 일시정지 ] [ 취소 ] | |
| | [##################........................]  이미지 18 / 45 · 40%    | |
| | +------------------------------------------------------------------+ | |
| | | 취소하면 지금까지 받은 이미지를 지웁니다. 되돌릴 수 없습니다.    | | |
| | |                                [ 작업 유지 ] [ 이미지 지우고 취소 ] | | |
| | +------------------------------------------------------------------+ | |
| +----------------------------------------------------------------------+ |
| | 夜のスケッチ集 (Japanese Title Verbatim)                  [ 일시정지 ] | |
| | Artist A, Artist B 외 3명 · [일본어] · #984195       [ 재개 ] [ 취소 ] | |
| | [############..............................]  이미지 12 / 45 · 26%    | |
| | |! 작업 상태를 저장하지 못했습니다. 앱 데이터 폴더의 권한이나   [X] | |
| | |  디스크 공간을 확인해 주세요.                                      | |
| | |  storage_error · failed to persist job status                      | |
| +----------------------------------------------------------------------+ |
| | Revised Sketchbook                                          [ 실패 ] | |
| | Artist D · [일본어] · #984050                 [ 처음부터 다시 받기 ] | |
| | |! 사이트에서 이 작품의 이미지가 바뀌어 이어받을 수 없습니다.        | |
| | |  '처음부터 다시 받기'를 누르면 받아 둔 이미지를 지우고 새로 받습니다.| |
| | |  이미지 45장 중 12장 저장 후 중단됨                                | |
| | |  article_changed · slide sequence changed                          | |
| +----------------------------------------------------------------------+ |
| | Broken Mirror Anthology                                     [ 실패 ] | |
| | Artist C · [알 수 없음] · #984077                         [ 재시도 ] | |
| | |! 작품이나 이미지를 찾을 수 없습니다. 삭제되었거나 잘못된 주소일 수 | |
| | |  있습니다.                                                         | |
| | |  not_found · the requested resource was not found (HTTP 404)       | |
| +----------------------------------------------------------------------+ |
| | Cancelled Sketchbook                                        [ 취소 ] | |
| | Artist E · [영어] · #984010                                          | |
| | 취소한 작업입니다. 다시 받으려면 작품 URL을 추가해 주세요.           | |
| +----------------------------------------------------------------------+ |
```

**최소 창 너비(`560px`) — 제목·배지 고정, Row 2 동작만 자연스럽게 줄바꿈:**

```text
+------------------------------------------------------+
| 아주 긴 일본어 작품 제목이 두 줄까지 표시되어도      [ 다운로드 중 ] |
| 오른쪽 상태 배지가 전혀 밀리지 않습니다                              |
| Artist A, Artist B 외 3명 · [일본어] · #984195                       |
|                                            [ 일시정지 ] [ 취소 ]     |
| [##############................]  이미지 18 / 45 · 40%               |
+------------------------------------------------------+
```

#### 대기열 보류 배너와 보류 중인 작업 행 와이어프레임 (Issue #8)

**기본 창(`860px`) — 보안 인증 보류(`clearanceRequired`, 창 닫힘) + 보류 중 행 vs `일시정지` 행 구분:**

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                        [ ! 보안 인증 필요 ]  [ 설정 ] |
+----------------------------------------------------------------------------+
| 작품·목록 URL                                                              |
| +---------------------------------------------------------+ +------------+ |
| | https://hentaipaw.com/articles/123456                   | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| 작품이나 목록 URL, 또는 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나,    |
| 링크를 창에 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)                |
+----------------------------------------------------------------------------+
| (!) 보안 인증 필요                                                         |
|     사이트에서 보안 인증을 요청해 다운로드를 보류했습니다.   [ 인증 창 열기 ]|
|     인증을 마치면 자동으로 이어집니다.                                     |
+----------------------------------------------------------------------------+
| 다운로드 작업  4                  보류 중 2건, 일시정지 1건, 완료 1건      |
| +------------------------------------------------------------------------+ |
| | 작품 #984209                                               [ 보류 중 ] | |
| | 작품 정보 확인 대기 중                              [ 일시정지 ] [ 취소 ]| |
| | [////////////////////////////////////////////]                 보류 중 | |
| +------------------------------------------------------------------------+ |
| | 봄날의 스케치북 (Korean Title Verbatim)                    [ 보류 중 ] | |
| | 작가 미상 · [한국어] · #984188                      [ 일시정지 ] [ 취소 ]| |
| | [==================..........................]  이미지 18 / 45 · 40%   | |
| +------------------------------------------------------------------------+ |
| | 夜のスケッチ集 (Japanese Title Verbatim)                  [ 일시정지 ] | |
| | Artist A · [일본어] · #984195                           [ 재개 ] [ 취소 ]| |
| | [############................................]  이미지 12 / 45 · 26%   | |
| +------------------------------------------------------------------------+ |
+----------------------------------------------------------------------------+
```

**인증 재요청(`rejected: true`) · 창 열기 거부 오류 · `verifying` / `checking` · `networkBlocked` 배너 변형:**

```text
+----------------------------------------------------------------------------+
| (x) 보안 인증 다시 필요                                                    |
|     보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다.              |
|     인증 창을 다시 열어 주세요. 통과하면 다운로드가       [ 인증 창 다시 열기 ]|
|     자동으로 이어집니다.                                                   |
|     |! 이 환경에서는 보안 인증 창을 열 수 없습니다.                    [X] |
|     |  clearance_unavailable · clearance window is unavailable             |
+----------------------------------------------------------------------------+

+----------------------------------------------------------------------------+
| [↗] 보안 인증 진행 중                                                      |
|     열린 인증 창에서 보안 인증을 마쳐 주세요.     [ 인증 창 앞으로 가져오기 ]|
|     완료되면 다운로드가 자동으로 이어집니다.                               |
+----------------------------------------------------------------------------+

+----------------------------------------------------------------------------+
| (o) 보안 인증 확인 중                                                      |
|     보안 인증 결과를 확인하는 중입니다.                     [ (o) 확인 중... ]|
|     통과하면 다운로드가 자동으로 이어집니다.                               |
+----------------------------------------------------------------------------+

+----------------------------------------------------------------------------+
| (/o) 서버에 연결할 수 없음                                                 |
|      서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을|
|      확인해 주세요. 연결되면 자동으로 이어집니다.                          |
+----------------------------------------------------------------------------+

+----------------------------------------------------------------------------+
| (◷) 서버 요청 제한으로 대기 중                                             |
|     약 1분 15초 후 다운로드가 자동으로 이어집니다.                        |
+----------------------------------------------------------------------------+
```

**최소 창(`560 × 440`) — 네트워크 보류 배너 위·아래로 입력란과 목록이 모두 유지됨:**

```text
+--------------------------------------------------------------+
| HentaiPaw Downloader            [ 보안 인증 ]       [ 설정 ] |
+--------------------------------------------------------------+
| 작품·목록 URL                                                |
| +-------------------------------------------+ +------------+ |
| | https://hentaipaw.com/articles/123456     | |  다운로드  | |
| +-------------------------------------------+ +------------+ |
| 작품이나 목록 URL, 또는 URL이 포함된 글을 붙여넣고 Enter     |
| 키를 누르거나, 링크를 창에 끌어다 놓으면 추가됩니다.         |
| (Shift+Enter: 줄바꿈)                                        |
+--------------------------------------------------------------+
| (/o) 서버에 연결할 수 없음                                   |
|      서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나|
|      프록시 연결을 확인해 주세요. 연결되면 자동으로          |
|      이어집니다.                                             |
+--------------------------------------------------------------+
| 다운로드 작업  2                                 보류 중 2건 |
| +----------------------------------------------------------+ |
| | 봄날의 스케치북                              [ 보류 중 ] | |
| | 작가 미상 · [한국어] · #984188       [ 일시정지 ] [ 취소 ]| |
| | [==============..................]  이미지 18 / 45 · 40% | |
| +----------------------------------------------------------+ |
+--------------------------------------------------------------+
```

#### 완료된 작업의 저장 위치 변형 (Issue #11)

**기본 창(`860px`) — `폴더만`, `.cbz 파일만`, `폴더와 .cbz 둘 다`:**

```text
| 다운로드 작업  3                                                  완료 3건 |
| +------------------------------------------------------------------------+ |
| | Quiet Harbor Sketches                                         [ 완료 ] | |
| | Studio North · [한국어] · #984101                                      | |
| | 저장 위치: [C:\Downloads\[Studio North] Quiet Harbor (984101)] 이미지 24장| |
| +------------------------------------------------------------------------+ |
| | Rainy Station Anthology                                       [ 완료 ] | |
| | Artist B · [일본어] · #984102                                          | |
| | 저장 위치: [C:\Downloads\[Artist B] Rainy Station (984102).cbz] 이미지 32장| |
| +------------------------------------------------------------------------+ |
| | Autumn Sketchbook                                             [ 완료 ] | |
| | Artist C · [영어] · #984103                                            | |
| | 저장 위치: [C:\Downloads\[Artist C] Autumn Sketch (984103)] (+ .cbz) 이미지 18장| |
| +------------------------------------------------------------------------+ |
```

**최소 창(`560px`) — 긴 경로가 줄바꿈되어도 `(+ .cbz)`와 이미지 수가 자연스럽게 유지됨:**

```text
+------------------------------------------------------------+
| Autumn Sketchbook                                 [ 완료 ] |
| Artist C · [영어] · #984103                                |
| 저장 위치: [C:\Users\user\Downloads\HentaiPaw\[Artist C]   |
| Autumn Sketchbook (984103)] (+ .cbz)            이미지 18장 |
+------------------------------------------------------------+
```

#### Backend unreachable at start

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                            [_][O][X]  |
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                              [ 설정 ] |
+----------------------------------------------------------------------------+
| 작품·목록 URL                                                              |
| +---------------------------------------------------------+ +------------+ |
| | (비활성화됨)                                            | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| 작품이나 목록 URL, 또는 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나,    |
| 링크를 창에 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)                |
+----------------------------------------------------------------------------+
|                                                                            |
|              +----------------------------------------------+              |
|              |        다운로더에 연결할 수 없습니다         |              |
|              |                                              |              |
|              |  시작할 때 백그라운드 서비스가 응답하지      |              |
|              |  않았습니다.                                 |              |
|              |                                              |              |
|              |  [ IPC error: backend service unreachable ]  |              |
|              |                                              |              |
|              |                [ 다시 연결 ]                 |              |
|              +----------------------------------------------+              |
|                                                                            |
+----------------------------------------------------------------------------+
```

---

### 9. Backend contract usage

The committed Tauri and engine contract (`commands.rs`, `model.rs`, `error.rs`) supplies everything Part 1 requires. No backend changes are needed for Issue #3.

- **Commands and snapshots:** `list_jobs()` returns `EngineSnapshot { revision, jobs, hold }`. `submit_text({ input })` (replacing `submit_article_url`; see [url-intake.md](./url-intake.md#7-backend-contract-usage)) returns `Result<SubmissionResult, EngineError>`. Settings commands (`get_settings`, `update_settings`, `pick_download_root`) are specified in [settings.md](./settings.md#8-backend-contract-usage). Snapshot events carry `EngineSnapshot`.
- **대기열 보류 필드 (`EngineSnapshot.hold`, Issue #8):**
  ```ts
  export type QueueHold =
    | { kind: 'clearanceRequired'; rejected: boolean }
    | { kind: 'networkBlocked' }
  ```
  `hold`는 `null` 또는 위 두 변형 중 하나이며, 바뀔 때마다 `EngineSnapshot.revision`이 커진다. 보류 상태는 앱을 다시 켠 뒤까지 저장되지 않는다(다시 켜면 작업이 이어지고, 여전히 막혀 있으면 새로 보류된다).
- **Snapshot revision gating (`EngineSnapshot.revision`):** Track `lastAppliedRevision: number | null` in the UI. Apply an incoming snapshot from `list_jobs`, `submit_text`, or an event only when `lastAppliedRevision === null || incoming.revision > lastAppliedRevision`, discarding older or duplicate snapshots.
- **Submission ordering (`EngineSnapshot.jobs`):** The backend guarantees `jobs` is in submission order, oldest first, append-only, with no removal. Render `[...snapshot.jobs].reverse()` so the newest **Download Job** appears at the top. Never sort by `job.id`, because opaque string IDs such as `job-10` sort out of numeric order.
- **Job identity and pre-metadata fields (`DownloadJob.id`, `articleId`, `sourceUrl`):** All three exist from job creation. Use `id` as the React list key, `작품 #{articleId}` as the title before `metadata` resolves, and `sourceUrl` as the hover tooltip on `작품 #{articleId}` and as Row 2 context on pre-metadata failures.
- **저장 경로 (`DownloadJob.outputFolder`, `DownloadJob.outputArchive`, Issue #11):**
  - 모든 **Slide**를 받고 선택한 **Output Mode**의 결과물을 모두 공개한 뒤에만 값이 채워진다. `outputFolder`는 폴더를 만들었을 때만, `outputArchive`는 `.cbz`를 만들었을 때만 경로를 담고, 아니면 `null`이다.
  - 그전(`queued`, `resolving`, `downloading` — `.cbz` 생성·검증 중 포함)과 공개 전에 실패한 작업은 둘 다 `null`이다. 받는 중인 파일과 `.cbz.part` 임시 파일은 앱이 관리하는 숨은 작업 폴더에 있으므로 그 경로는 화면에 보여 주지 않는다.
  - `completed` 행에서는 `outputFolder`만 있으면 폴더 경로를, `outputArchive`만 있으면 `.cbz` 경로를 `저장 위치:`로 표시한다. 둘 다 있으면(항상 같은 위치·같은 이름) 폴더 경로 뒤에 `(+ .cbz)`(`title={outputArchive}`, `.sr-only` 보충 문구)를 붙여 행이 길어지지 않게 하며, 둘 다 `null`이면 `저장 위치 없음`을 표시한다([redownload.md](./redownload.md#5-로컬-파일-삭제-완료된-작업마다)). `failed` 행도 `progress.completed > 0`이면서 둘 중 하나가 있을 때만 같은 규칙으로 표시하므로, 공개 전에 실패한 행에는 저장 위치가 나오지 않는다.
- **Structured errors (`EngineError`):** Both command rejections and `DownloadJob.error` always provide a `snake_case` `ErrorCode` (`code`) plus English `message` and optional `status`, `path`, `retryAfterSeconds`, and `slideIndex` fields.
- **Tagged language (`ArticleMetadata.language`):** Tagged by `kind` (`mapped`, `unrecognized`, `missing`), with `TagRef { id, name }` entries for `artists` and `groups`.
- **Empty window download root (dropped):** The empty window does not show the default download root in Issue #3. Because users cannot change the save directory until Settings arrives in Issue #4 and completed or partially saved jobs already show `outputFolder`, displaying a read-only default root on the empty screen adds non-actionable clutter.
- **작업별 제어 명령 (Issue #7):** `pause_job`, `resume_job`, `cancel_job`, `retry_job`, `start_over_job`은 각각 `{ jobId }`를 받아 최신 `EngineSnapshot`을 돌려준다(메인 창 전용). 호출하는 사이 작업 상태가 바뀌었거나 없는 작업이면 오류 대신 아무것도 바꾸지 않은 최신 스냅샷을 돌려주며, 상태 저장에 실패하면 `storage_error`로 거부하고 작업은 원래 상태로 남는다. `article_changed` 실패는 `outputFolder: null`이고 받아 둔 `progress.completed`는 유지된다. `paused` 작업은 앱을 다시 켜도 `paused` 상태와 받아 둔 `progress`를 유지한다.

---

### 10. Observable behavior checklist (for Seam 2 tests)

Turn each item into an automated test driving `<App />` against an in-memory stateful `BackendAdapter`.

#### Startup, revision gating, and empty state
- [ ] Shows `다운로드 작업을 불러오는 중...` and disables `#article-url-input` and `다운로드` while the initial `list_jobs` call is pending.
- [ ] On initial `list_jobs` IPC failure (frontend-side transport error, not an `ErrorCode`), renders `다운로더에 연결할 수 없습니다`, shows the raw IPC message only as secondary technical detail (`lang="en"`), focuses `다시 연결`, and keeps `#article-url-input` disabled.
- [ ] Clicking `다시 연결` disables the button (`연결 중...`), re-invokes `list_jobs`, and on success transitions to the empty or populated state and moves focus to `#article-url-input`.
- [ ] 초기 `list_jobs`가 작업 0건을 돌려주면 `다운로드 작업이 없습니다`와 `위 입력란에 작품이나 목록 URL, 또는 글을 붙여넣고 '다운로드'를 누르거나, 브라우저 링크를 창에 끌어다 놓으면 이미지가 저장됩니다.`를 표시하고(기본 저장 폴더 경로는 생략) `#article-url-input`에 초점을 둔다.
- [ ] When initial `list_jobs` returns persisted `completed` or `failed` jobs from earlier sessions (with unfinished jobs restarting from `0`), renders them without announcing pre-existing finished jobs on startup or on later unrelated snapshots.
- [ ] Ignores any incoming `EngineSnapshot` (from command response or event) whose `revision <= lastAppliedRevision`.

#### Submission flow (see [url-intake.md Section 8](./url-intake.md#8-observable-behavior-checklist-for-seam-2-tests) for multi-line, summary, and drag-and-drop assertions, and [settings.md Section 9](./settings.md#9-observable-behavior-checklist-for-seam-2-tests) for Settings assertions)
- [ ] `다운로드` button stays disabled when `#article-url-input` is empty or contains only whitespace; pressing `Enter` makes zero submit calls.
- [ ] Any non-empty text (including local test server URLs such as `http://127.0.0.1:8080/articles/1`) is sent to `submit_text` without client-side URL or hostname rejection.
- [ ] Submitting by clicking `다운로드` or pressing `Enter` keeps the input `readOnly`, changes the button to `추가 중...`, disables duplicate submissions while pending, and sets `aria-busy="true"` on the form.
- [ ] On submit with added jobs, renders `EngineSnapshot.jobs` in reverse array order (so the newest appended job appears at the top, including when string IDs such as `job-2` and `job-10` would sort wrongly by `id`) and scrolls the queue region to the top.
- [ ] On `submit_text` rejection with an unrecognized future code, falls back to `알 수 없는 오류로 URL을 추가하지 못했습니다.`; on a frontend IPC throw without an `EngineError`, displays `다운로더 서비스가 응답하지 않습니다.`.
- [ ] Pasting text into `#article-url-input` does not trigger submission automatically.
- [ ] Pressing `Ctrl+L` focuses `#article-url-input` and selects its text when the input is enabled and Settings is closed.

#### Download Job states, progress, and errors
- [ ] Renders `대기 중`, `확인 중`, `다운로드 중`, `완료`, and `실패` badges and updates rows live when snapshot events arrive, displaying `작품 #{articleId}` with `sourceUrl` tooltip before `metadata` resolves.
- [ ] While `resolving` or `downloading` with `progress.total === null` or `progress.total <= 0`, renders an indeterminate `role="progressbar"` with no `aria-valuenow` and displays `작품 확인 중...`, `다운로드 시작 중...`, or `이미지 {completed}장 다운로드됨` (never `0 / 0`, `0%`, or `NaN%`).
- [ ] While `downloading` with numeric `progress.total`, renders a determinate `role="progressbar"` with `aria-valuenow` and `aria-valuemax`, computes percentage with `Math.floor` (so `99 / 100` shows `99%`), and displays `이미지 {completed} / {total} · {percent}%`.
- [ ] `completed` 행은 진행 막대를 없애고 `이미지 {count}장`을 표시하며, 결과물 조합에 따라 저장 위치를 보여 준다: `outputFolder`만 있으면 `저장 위치:` + 선택 가능한 `outputFolder`, `outputArchive`만 있으면 `저장 위치:` + 선택 가능한 `outputArchive`, 둘 다 있으면 `저장 위치:` + 선택 가능한 `outputFolder` + `(+ .cbz)`(`title={outputArchive}`, `.sr-only` `같은 위치에 같은 이름의 .cbz 파일 함께 저장됨`), 둘 다 `null`이면 `저장 위치 없음`을 표시한다. 완료 시 공유 `role="status"`는 기존대로 `sr.completedCount` / `sr.completedNoCount`를 읽는다.
- [ ] `failed` 행은 모든 `ErrorCode` 변형을 각 한국어 문구(알 수 없는 코드는 `알 수 없는 오류로 다운로드에 실패했습니다.`)로 표시하고, `rate_limited`의 `retryAfterSeconds`와 `http_error`의 `(HTTP {status})`를 치환하며, `slideIndex`가 있으면 `오류 위치: 이미지 #{slideIndex}`, `path`가 있으면 `문제 경로: {path}`, `progress.completed > 0`이고 `outputFolder` 또는 `outputArchive`가 있으면 부분 진행과 선택 가능한 저장 위치를 표시한다(`progress.completed === 0`이거나 둘 다 `null`이면—`.cbz` 생성·검증 실패 포함—저장 위치 생략). `{code} · {message}`는 보조 영문 기술 상세(`lang="en"`)로만 표시하며, `error.code`에 따라 `재시도` 또는 `처음부터 다시 받기`를 표시하고 `작업 제거` 버튼은 표시하지 않는다.

#### Content edge cases and accessibility
- [ ] Reads `.name` from `TagRef` items in `metadata.artists` and `metadata.groups` verbatim without translation; joins up to 2 artists with `, `, formats more than 2 as `{first}, {second} 외 {remaining}명`, falls back to `groups` when `artists` is empty, and shows `작가 미상` when both are empty.
- [ ] Handles all three tagged `Language` variants: `mapped` displays the Korean language name (`ja` to `일본어`, `ko` to `한국어`, `en` to `영어`, `zh` to `중국어`, or `Intl.DisplayNames(["ko"])`) and sets `lang={code}` on the title; `unrecognized` displays the site-provided `name` verbatim with `title` tooltip and omits `lang` on the title; `missing` displays `알 수 없음` and omits `lang` on the title.
- [ ] Applies `word-break: keep-all` to Korean UI text and Korean titles, switches `:lang(ja)` and `:lang(zh)` titles to Japanese and Chinese Windows fonts, and exposes the complete untruncated title in the `title` attribute.
- [ ] Rapid `4` to `10 Hz` progress snapshots update visible numbers immediately without emitting per-tick screen-reader announcements, announcing only on submit, throttled milestones (`25%`, `50%`, `75%` with `>= 10s` spacing or `>= 15s` when unknown), completion, and failure (never reading English technical error details in live announcements).
- [ ] In `populated` state, the scrollable queue container exposes `role="group"`, `tabIndex={0}`, and `aria-label="다운로드 작업 영역"`, is reachable via `Tab`, and draws its focus ring inside its box (`outline-offset: -2px`).

#### 작업별 제어 (Issue #7)
- [ ] 상태에 맞는 동작만 표시한다: `queued`·`resolving`·`downloading`은 `일시정지`·`취소`, `paused`는 `재개`·`취소`, 일반 `failed`는 `재시도`, `article_changed` `failed`는 `처음부터 다시 받기`, `completed`·`cancelled`는 동작 버튼 없음. 모든 행 버튼의 `aria-label`이 `{버튼 문구}: {title}` 형식이다.
- [ ] `paused` 행은 `일시정지` 배지와 움직이지 않는 진행 막대(수량 있음 `이미지 {completed} / {total} · {percent}%`, 수량 미정 `completed > 0` `이미지 {completed}장 다운로드됨`, 수량 미정 `0`장 `일시정지됨`)를 표시하고, `cancelled` 행은 `취소` 배지와 `취소한 작업입니다. 다시 받으려면 작품 URL을 추가해 주세요.`만 표시하며 진행 막대와 이미지 수를 숨긴다. 전체 수량을 알고 `completed > 0`인 `queued` 행(재개·재시도 대기 등)은 `downloading`과 같은 확정 진행 막대, `이미지 {completed} / {total} · {percent}%`, `progress.ariaKnown` `aria-valuetext`를 표시하고, 그 밖의 `queued` 행은 빈 막대와 `대기 중`을 유지한다. 대기열 요약 줄은 `진행 중`(`paused` 제외), `일시정지`, `완료`, `실패`, `취소` 건수 중 `0`보다 큰 항목만 `, `로 이어 표시한다.
- [ ] `progress.completed === 0`인 작업에서 `취소`를 누르면 확인 없이 즉시 `cancel_job`을 호출하고, `progress.completed > 0`이면 인라인 확인 막대(`취소하면 지금까지 받은 이미지를 지웁니다. 되돌릴 수 없습니다.`, `작업 유지`, `이미지 지우고 취소`)를 열어 `작업 유지`로 초점을 옮긴다. 확인 막대가 열린 동안 작업이 `completed`·`failed`·`cancelled`로 바뀌면 즉시 확인 막대를 닫고 초점을 잃지 않게 복구한다.
- [ ] `article_changed` 실패는 `사이트에서 이 작품의 이미지가 바뀌어 이어받을 수 없습니다. '처음부터 다시 받기'를 누르면 받아 둔 이미지를 지우고 새로 받습니다.`를 표시하고 `재시도` 대신 `처음부터 다시 받기`로 `start_over_job`을 호출한다.
- [ ] 명령 응답을 기다리는 동안 누른 버튼은 대기 문구와 `aria-disabled="true"`·`aria-busy="true"`로 바뀌고 같은 행의 다른 버튼은 `disabled`되지만, 다른 행의 버튼은 계속 사용할 수 있다. `storage_error`나 IPC 오류로 거부되면 해당 행 아래 `.callout`(`role="alert"`, `오류 닫기`)에 이유를 표시하고 초점을 유지·복구한다.
- [ ] 버튼 실행으로 상태가 바뀌어 누른 버튼이 사라지면 초점을 대체 버튼(`일시정지`↔`재개`, `재시도`/`처음부터 다시 받기`→`일시정지`) 또는 남은 버튼이 없을 때 해당 행 `<li tabIndex={-1}>`로 옮긴다. `Escape`는 열린 취소 확인 막대를 닫고 초점이 안에 있었으면 `취소` 버튼으로 되돌린다.
- [ ] 사용자가 누른 동작 결과(`일시정지됨`, `재개됨`, `취소됨`, `재시도 시작`, `처음부터 다시 시작`)는 명령 응답 스냅샷과 이미 받은 `jobs-changed` 스냅샷 중 `revision`이 더 새로운 쪽에서 작업이 기대 상태일 때만 공유 `role="status"`로 1회 알리고 3초간 진행률 알림을 억제한다. 응답보다 먼저 실패·완료로 끝난 더 새로운 스냅샷이 도착했거나 초기 `list_jobs`에 이미 있던 `paused`·`cancelled` 작업에서는 중복 알림을 내지 않는다.

#### 대기열 보류 (Issue #8)
- [ ] 대기·진행 중인 작업(`queued`·`resolving`·`downloading`)이 1건 이상이고 `EngineSnapshot.hold`가 비어 있지 않을 때만 입력 영역과 작업 목록 사이에 단일 보류 배너(`#queue-hold-banner`, `role="region"`)를 표시한다. 빈 대기열이거나 모든 작업이 `paused`·`completed`·`failed`·`cancelled`이면 `hold !== null`이어도 배너를 숨긴다.
- [ ] 세 가지 보류 상태(`clearanceRequired` `rejected: false`, `clearanceRequired` `rejected: true`, `networkBlocked`)를 서로 다른 아이콘·제목·본문과 버튼 유무로 구분해 표시한다. `networkBlocked` 배너에는 바로 다시 확인하는 버튼이 없고, 특정 설정 경로 지시·차단 원인 단정·재확인 간격 안내 없이 `서버에 연결할 수 없음` 제목과 `서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.`를 표시한다.
- [ ] `clearanceRequired` 보류에서 `ClearanceStatus.state`에 따라 배너가 정확히 바뀐다: 창 미열림(`idle`·`required`·`ready`)은 `보안 인증 필요`(`rejected: true`는 `보안 인증 다시 필요`) + `인증 창 열기`(`인증 창 다시 열기`), `verifying`은 `보안 인증 진행 중` + `인증 창 앞으로 가져오기`, `checking`은 `보안 인증 확인 중` + `확인 중...`(`aria-disabled="true"`, `aria-busy="true"`, 클릭 무시), `failed`(`rejected: false`)는 `보안 인증 실패` + `인증 창 다시 열기`(영문 기술 상세는 배너에 중복 넣지 않음).
- [ ] 배너의 동작 버튼을 누르면 `openClearanceWindow()`를 호출하고 대기 중 `창 여는 중...`(`aria-disabled="true"`, `aria-busy="true"`)을 표시한다. 호출이 거부되면 헤더 팝오버를 열지 않고 배너 안 `.callout`(`role="alert"`, `오류 닫기`)에만 1회 표시하며 초점을 배너 버튼에 유지한다(반대로 팝오버 버튼에서 호출해 거부됐으면 팝오버에만 표시한다). `오류 닫기` 클릭 시 배너 동작 버튼으로 초점을 되돌린다.
- [ ] 보류 배너가 보일 때 `resolving`·`downloading` 행은 `보류 중` 배지(중립 회색)와 애니메이션 없는 `.progress.held` 진행 막대를 쓰며 받은 **Slide** 수와 퍼센트를 유지한다(`resolving`은 `작품 정보 확인 대기 중`과 `보류 중`, 수량 있음 `downloading`은 `이미지 {completed} / {total} · {percent}%`와 `progress.ariaHeldKnown`, 수량 미정 `completed > 0`은 `이미지 {completed}장 다운로드됨`과 `progress.ariaHeldUnknown`, 수량 미정 `0`장은 `보류 중`). `paused` 행은 주황색 `일시정지`와 `재개`·`취소`를 그대로 유지하고, 보류 중인 행의 `일시정지`·`취소` 버튼도 즉시 동작한다.
- [ ] `Tab` 순서에서 보류 배너의 동작 버튼은 입력 영역(제출 요약 `결과 닫기`) 뒤, 메인 작업 목록 스크롤 영역 바로 앞에 놓인다. 배너가 새로 나타나도 바깥 초점을 뺏지 않으며, 배너가 사라지거나 버튼 없는 `networkBlocked`로 바뀔 때 초점이 배너 안에 있었으면 메인 작업 목록 스크롤 영역(`role="group"`, `tabIndex={0}`)으로 옮긴다(초점이 바깥에 있었으면 건드리지 않는다).
- [ ] 보류가 걸리고 풀릴 때 단일 공유 `role="status"`로 정확한 한국어 문구(`sr.holdClearance`, `sr.holdClearanceRejected`, `sr.holdNetworkBlocked`, `sr.holdClearanceCleared`, `sr.holdNetworkCleared`)를 1회씩 알리고 3초간 진행률 알림을 억제한다. 초기 `list_jobs`에 이미 있던 보류나, 마지막 활성 작업을 일시정지·취소해 활성 작업이 0건이 된 경우에는 보류 해제 알림을 읽지 않는다.
- [ ] `clearanceRequired` 보류가 풀릴 때 `clearance-changed(ready)`와 `jobs-changed(hold: null)`가 어느 순서로 도착하든 `보안 인증이 완료되어 다운로드를 이어갑니다.`만 1회 읽고 `sr.clearanceReady`를 중복 낭독하지 않으며, 팝오버를 자동으로 열지 않는다. 보류가 걸린 동안 창을 통과하지 않고 닫거나 확인에 실패하면 `sr.clearanceIncomplete`·`sr.clearanceFailed`만 1회 읽는다.
- [ ] 설정 대화상자가 열린 동안 발생한 보류 전환은 모달 닫힘 시점의 최종 상태와 열기 전 상태를 비교해 유효한 최신 1건만 `설정이 저장되었습니다.`·지연된 보안 인증 알림 뒤로 이어 1회 읽는다.

#### 요청 제한 대기 (Issue #46)
- [ ] 요청 제한으로 기다리는 활성 작업이 있고 남은 시간이 `3초`를 넘으면 기존 보류 배너 자리에 경고 톤 배너(`#queue-hold-banner`, 시계 아이콘, `서버 요청 제한으로 대기 중`, `약 {remaining} 후 다운로드가 자동으로 이어집니다.`, 버튼 없음)를 표시한다. `3초` 이하의 짧은 대기, 표지 요청만의 제한, 활성 작업이 없는 대기열에서는 배너를 띄우지 않는다.
- [ ] 한 번 표시된 배너는 남은 시간이 1분 미만(`45초`), 몇 분(`2분 15초`·`2분`), 1시간 이상(`1시간 5분`·`2시간`) 규칙으로 갱신되며(1시간 미만 `1초`마다, 1시간 이상 분 변경 시), `3초` 이하에서도 유지되다가 `0초` 도달 후 아직 이어지지 않은 짧은 순간에는 `곧 다운로드가 자동으로 이어집니다.`로 바뀐다.
- [ ] `clearanceRequired`나 `networkBlocked` 보류와 겹치면 대기열 보류 배너를 우선 표시하고 두 배너를 겹쳐 띄우지 않는다. 대기열 보류가 풀린 뒤에도 `3초`를 넘는 요청 제한 대기가 남아 있으면 즉시 요청 제한 대기 배너로 전환된다. 대기가 끝나거나 기다리는 작업이 없어지면 배너가 사라진다.
- [ ] 요청 제한 대기만 있을 때는 작업 행(`JobRow`)의 배지·진행 막대·동작 버튼을 바꾸지 않으며, 짧은 창(`max-height: 540px`)에서는 도구 모음 고정을 풀어 작업 행을 가리지 않는다.
- [ ] 대기가 새로 표시될 때 `sr.holdRateLimit`을, 대기가 끝나 활성 작업이 이어질 때 `sr.holdRateLimitCleared`를 공유 `role="status"`로 1회씩만 읽는다. 남은 시간이 줄어들거나 `곧 ...`으로 바뀔 때, 대기가 연장될 때, `3초` 이하로 숨겨진 대기, 보류에 가려진 대기, 마지막 활성 작업을 일시정지·취소해 배너가 사라진 경우에는 읽지 않는다.
- [ ] `rate_limited` 실패 행에서 `retryAfterSeconds`가 60초를 넘으면(`예: 125` → `2분 5초`, `3600` → `1시간`) 공통 대기 시간 표기로 보여 준다.

---

## Part 2: Keep room for (later issues)

Do not build any of the items below in Issue #3. Keep the Part 1 container hierarchy intact so each later feature drops into an existing slot without reworking layout structure.

### Layout attachment map

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader        [ 보안 인증: 준비됨 ] [ 클립보드: 꺼짐 ] [설정]|
|                             ^-- Header right slot (#5, #66, #4)            |
+----------------------------------------------------------------------------+
| 작품 URL (multi-line text and browser drop target in #13)                  |
| [ 작품 또는 목록 URL 입력...                              ] [  다운로드  ] |
+----------------------------------------------------------------------------+
| [!] 보안 인증 필요: 인증 후 재개됩니다.  [ 인증 ]     <-- Banner slot (#8) |
+----------------------------------------------------------------------------+
| [전체] [진행/대기] [완료] [실패]   [검색...] [완료 항목 비우기]  (#14,#12) |
| +------------------------------------------------------------------------+ |
| | [썸네일] 작품 제목                                     [상태] [동작]   | |
| | [48x68]  작가 · [언어] · #123456                                       | |
| | ^-- #41 local cover thumbnail                     #7, #12, #14 --^     | |
| |          [===============...................]  이미지 18 / 45 · 40%    | |
| +------------------------------------------------------------------------+ |
+----------------------------------------------------------------------------+
| Modal dialog layer: 설정 (#4,#9,#10,#11,#15,#19),                          |
| 목록 선택 window (#16,#17,#18), 중복 확인 prompt (#12)                     |
+----------------------------------------------------------------------------+
```

### Placement rules by feature

| Later feature | Issues | Where it attaches | Structural guardrail for Part 1 |
| --- | --- | --- | --- |
| **Header status badges** | #66 *(Header `보안 인증` badge designed in [clearance.md](./clearance.md), #5; Header `설정` button designed in [settings.md](./settings.md), #4)* | Right-aligned flex group inside the fixed `44px` Header bar: `보안 인증` (**Clearance Session**) badge and Clipboard Watch ON/OFF toggle (`클립보드 감지`) insert to the left of the `설정` button. | Keep the right side of the Header bar as an open flex slot; do not center the `<h1>` title. |
| **Multi-line intake & drop target** | #13 *(Designed in [url-intake.md](./url-intake.md))* | Auto-growing `<textarea>` (`1–5` lines) inside the Input bar plus full-window HTML5 drag-and-drop overlay (`dragDropEnabled: false`). | Keep the Input bar above the banner/queue stack so future #8 banners insert cleanly beneath the summary slot. |
| **Queue-level banners** | #8 *(본 문서 3-2절에 명세)* | Dedicated non-scrolling banner slot directly between the Input bar and the Main queue region (shows `보안 인증 필요`, `보안 인증 다시 필요`, `서버에 연결할 수 없음` holds when active jobs exist). | Keep Input bar and Main queue region as separate flex siblings so the single hold banner inserts cleanly between them without overlapping rows. |
| **Status tabs and search** | #14 *([queue.md](./queue.md)에 명세 — 확정(#14, 2026-12-29))*, #12 *(`완료 항목 비우기`는 [redownload.md](./redownload.md)에 명세 — 확정(#12, 2026-12-28))* | Replaces the `32px` queue header strip directly above the **Download Job** card container: status filter tabs (`전체`, `진행/대기`, `완료`, `실패`, 각 전체 건수 포함) on the left, local search input and `완료 항목 비우기` (preserving `완료 기록`) on the right. | Keep the queue header strip as its own container outside the `<ul role="list">` card. |
| **Row actions (and thumbnails)** | #7 *(본 문서 3-1절에 명세)*, #12 *([redownload.md](./redownload.md) — 확정(#12, 2026-12-28))*, #14 *([queue.md](./queue.md) — 확정(#14, 2026-12-29))*, #41 *([queue.md 10절](./queue.md#10-작업-행-표지-이미지) — 확정(#41, 2026-12-30))* | Row 2 오른쪽의 줄바꿈 가능한 동작 슬롯에 배치해 Row 1의 제목과 상태 배지가 밀리지 않게 한다. #7은 상태 제어 동작, #12는 `파일 삭제`·`목록에서 제거`, #14는 `폴더 열기`/`파일 열기`·`URL 복사`와 속도 표시를 넣는다([queue.md](./queue.md)). #41의 `48 × 68px` 로컬 표지 썸네일은 각 `<li>` 가로 플렉스 컨테이너의 맨 왼쪽에 붙는다([queue.md 10절](./queue.md#10-작업-행-표지-이미지)). | 각 `<li>`를 텍스트 열(`flex: 1; min-width: 0`)을 감싸는 가로 플렉스 컨테이너로 두고, Row 2 동작 슬롯에 `flex-wrap: wrap`과 `margin-left: auto`를 유지해 #41 표지 썸네일과 #12·#14 동작이 행 구조를 다시 짜지 않고 붙게 한다. |
| **Settings** | #4, #9, #10, #11, #15, #17, #19 *([settings.md](./settings.md)에 명세)*; #12 *([redownload.md](./redownload.md)에 `완료 기록` 묶음 명세 — 확정(#12, 2026-12-28))* | 헤더 맨 오른쪽 `설정` 버튼으로 메인 창 위에 모달 대화상자를 연다. `저장` 묶음에 `저장 폴더`(#4), `저장 경로 이름 규칙`(#9), `저장 형식`(#11), `메타데이터 파일 저장`(#10)을 두며, 아래 형제 묶음으로 `동시 다운로드`(#15), `목록`(#17), `프록시`(#19), 그리고 폼 바깥의 `완료 기록`(#12)을 같은 스크롤 본문에 추가한다. | Never add a sidebar or left navigation rail; keep the single-window queue layout intact. |
| **Listing selection window** | #16 *([listing.md](./listing.md)에 명세 — 확정(#16, 2026-12-30))*, #17, #18 *(같은 모달 레이어의 #12 중복 확인은 [redownload.md](./redownload.md)에 명세 — 확정(#12, 2026-12-28))* | 상단 입력란에 **Listing** (`목록`) URL을 제출하거나 창에 끌어다 놓으면(같은 제출에 #12 중복 확인이 있으면 먼저 끝낸 뒤) 메인 창 위에 넓은 모달 대화상자(`목록 선택`, 최대 `760px`, 행형)로 열린다. `작품 40개 중 12개 선택` 형태로 건수를 보여 주고, #17(여러 쪽 모으기·쪽 이동)과 #18(언어 거르기)은 모달 고정 도구 줄 아래 확장 행에 붙인다. | Keep submission routing in the backend adapter response so a single submit action opens #12 and #16 modals in sequence without changing the input bar structure. |
