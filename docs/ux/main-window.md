# Main window UX specification

- **Target ticket:** Issue #3 (Walking Skeleton)
- **Parent spec:** Issue #1
- **Platform:** Windows 10 and Windows 11 desktop (Tauri v2, React, TypeScript, Tailwind CSS)
- **화면 문구 규칙:** 한국어(`<html lang="ko">`)를 쓴다. 상태와 결과 설명은 `합니다체`(`-습니다`, `-입니다`)로 쓰고, 사용자가 할 일을 안내할 때는 `~해 주세요`를 쓴다. `~할 수 있습니다`는 실제 가능 여부나 선택 사항을 말할 때만 쓴다. 그 밖의 `해요체`(`-해요`, `-하세요`)와 `-하십시오`는 쓰지 않는다. 버튼·제목·상태는 짧은 명사형으로 쓰고, 치환 값 뒤에는 받침에 따라 달라지는 조사(`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`)를 붙이지 않는다. 오류 문구는 원인을 확신할 수 없으면 단정하지 않으며, 엔진 오류 문구와 오류 코드는 영어 그대로 둔다. 제목 표시줄과 헤더의 앱 이름 `HentaiPaw Downloader`는 번역하지 않는다.
- **Domain vocabulary:** Code and this document use the English canonical terms from `GLOSSARY.md` (**Article**, **Slide**, **Slide Sequence**, **Listing**, **Listing Candidate**, **Download Job**, **Completed History**, **Clearance Session**, **Output Mode**, **Metadata Sidecar**). All on-screen Korean text follows the Glossary-to-Korean display term table below.

This document is the shared baseline for the main window (originally built for Issue #3). Companion specifications extend or supersede specific regions:
- [settings.md](./settings.md) — **Issue #4** (header `설정` button, Settings modal, download root, and `storage_error` handling).
- [clearance.md](./clearance.md) — **Issue #5** (헤더 `보안 인증` 배지, 상태 팝오버, 인증 창 규격, `clearance_unavailable`·`challenge_required`·`connection_reset_exhausted` 오류 문구 갱신).
- [url-intake.md](./url-intake.md) — **Issue #13** (multi-line `<textarea>` intake, `submit_text` summaries, removal of `invalid_article_url`, and browser drag-and-drop).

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

The user pastes one **Article** URL, submits it, watches the **Download Job** progress, and learns where the **Slides** were saved. Do not display cover images, site imagery, pause, retry, cancel, remove, settings, or history controls in this part.

### 1. Window geometry and regions

#### Window chrome and dimensions

- **Chrome:** Use the native Windows title bar (`decorations: true`) with window title `HentaiPaw Downloader`. Native chrome provides Windows Snap Layouts, system DPI scaling, standard minimize and close controls, and `Alt+Space` keyboard access without custom title-bar defects.
- **Default size:** `860 x 620` logical pixels (DIPs). This fits inside a `1920 x 1080` display at 150% DPI scaling (`1280 x 680` usable area) while showing long CJK titles, metadata, progress, and saved folder paths without cramping.
- **Minimum size:** `560 x 440` logical pixels. This fits inside a half-screen Snap Layout on a `1280`-wide logical display while keeping the input bar and **Download Job** rows readable.

#### Layout structure

Lock the document root (`html, body, #root`) to `height: 100vh` with `overflow: hidden` so the entire window never scrolls as one block. Stack three vertical regions inside a flex column:

1. **Header bar (fixed height `44px`, non-scrolling).**
   - Background: `--bg-card`. Bottom border: `1px solid var(--border-subtle)`. Reserve the same `scrollbar-gutter: stable` space as the Main queue region so right edges stay aligned.
   - Left side: `<h1>` with text `HentaiPaw Downloader` (`text-title`).
   - Right side: Right-aligned flex container (`margin-left: auto`) holding the `보안 인증` badge button ([clearance.md](./clearance.md), Issue #5) and the `설정` button ([settings.md](./settings.md), Issue #4), with space between them reserved for the Part 2 clipboard toggle (#20).
2. **Input bar (auto height, non-scrolling).**
   - Background: `--bg-window`. Padding: `12px 16px`. Bottom border: `1px solid var(--border-subtle)`. Reserve `scrollbar-gutter: stable` to align with the Main queue region.
   - Contains the **Article** URL `<form>` with visible label `작품 URL`, an auto-growing multi-line `<textarea>` (`flex: 1`, `min-width: 0`, `36px` to `116px` / 1–5 lines; see [url-intake.md](./url-intake.md)), a primary `다운로드` button (`height: 36px`, `min-width: 108px`, `white-space: nowrap`), and one inline helper, summary, or error slot directly beneath the input.
3. **Main queue region (`flex: 1`, `min-height: 0`, vertically scrollable).**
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
| **Empty queue** (`empty`) | Initial load succeeded and `EngineSnapshot.jobs` contains 0 **Download Jobs**. | Header bar and enabled, focused Input bar. Main queue region shows a centered card (`max-width: 440px`, `--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`, `padding: 24px`) with heading `다운로드 작업이 없습니다` and body `위 입력란에 작품 URL이나 글을 붙여넣고 '다운로드'를 누르거나, 브라우저 링크를 창에 끌어다 놓으면 이미지가 폴더에 저장됩니다.` Do not display a default download root here (see Section 9). | Paste an **Article** URL or text and press `Enter` or select `다운로드`, or drop a browser link onto the window. |
| **Populated queue** (`populated`) | `EngineSnapshot.jobs` contains 1 or more **Download Jobs**. | Header bar and enabled Input bar. Inside the Main queue region: a `32px` section header strip showing `다운로드 작업` (`<h2>`) plus total count (such as `6`) on the left and non-zero status counts joined by `, ` on the right (`진행 중 {count}건` for `queued`, `resolving`, and `downloading` combined; `완료 {count}건`; `실패 {count}건`), directly above a rounded card container (`--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`) holding `<ul role="list">` of **Download Job** rows separated by `1px solid var(--border-subtle)`, keyed by `job.id` and ordered newest first. | Watch progress, copy saved folder paths from completed rows, scroll the list, or submit another **Article** URL. |

#### Download Job row layout and metadata selection

Each **Download Job** renders as a `<li role="listitem">` (React key: `job.id`) with `padding: 12px 16px` and three compact vertical rows:

1. **Row 1 (Title and status):** Left side holds the **Article** title (`text-row-title`, `flex: 1`, `min-width: 0`). Title priority is: (1) trimmed `metadata.title` shown verbatim as received from the site when `metadata` is present and non-empty, (2) `작품 #{articleId}` (`row.articleIdFallback`, with `sourceUrl` in the HTML `title` tooltip). Because `articleId` is always present on `DownloadJob`, no other title fallback exists. Right side holds the explicit Korean status badge (`text-badge`, `flex-shrink: 0`, `white-space: nowrap`).
2. **Row 2 (Secondary metadata):** Horizontal wrapping strip (`gap: 6px 8px`, `margin-top: 4px`, `text-meta`) showing artist text (each `TagRef.name` verbatim from `metadata.artists` or `metadata.groups`), a middot separator (`·`, `aria-hidden="true"`), the compact language pill (`mapped`, `unrecognized`, or `missing`), and the numeric **Article** ID (`#{articleId}`, tabular numerals).
   - **Displayed metadata:** Show `title`, `artists` (falling back to `groups`), and `language`.
   - **Omitted metadata:** Do not show `parodies`, `characters`, `tags`, `category`, `coverUrl`, or `groups` (when `artists` is non-empty) inside queue rows. Issue #3 parses those fields for naming templates, thumbnails, and **Metadata Sidecars** in later issues; omitting them from queue rows keeps rows dense and scannable.
3. **Row 3 (Progress or outcome):** Full-width strip (`margin-top: 8px`) tailored to the job status.

#### All five Download Job row states

| Status | Status badge (colors) | Row 1 (Title) | Row 2 (Metadata) | Row 3 (Progress or outcome) | What the user can do next |
| --- | --- | --- | --- | --- | --- |
| **`queued`** | `대기 중` (`--status-queued-bg` / `--status-queued-text`) | `metadata.title` verbatim if present; otherwise `작품 #{articleId}`. | Resolved metadata if present; otherwise `작품 정보 확인 대기 중` (`--text-muted`). | Empty `4px` progress track (`--progress-track`, 0% fill) paired with right-aligned text `대기 중` (`--text-muted`). | Wait for the job to start, or submit another URL. |
| **`resolving`** | `확인 중` (`--status-active-bg` / `--status-active-text`) | `metadata.title` verbatim if present; otherwise `작품 #{articleId}`. | Resolved metadata if present; otherwise `작품 정보와 이미지 구성을 확인하는 중...` (`--text-secondary`). | `4px` indeterminate progress bar (sliding `--progress-fill` on `--progress-track`; static stripe under reduced motion) paired with right-aligned text `작품 확인 중...`. | Wait while metadata and the **Slide Sequence** resolve, or submit another URL. |
| **`downloading` (total unknown)** | `다운로드 중` (`--status-active-bg` / `--status-active-text`) | `metadata.title` verbatim if present; otherwise `작품 #{articleId}`. | Artist, language pill, and `#{articleId}`. | Applies when `progress.total` is `null` or `<= 0`. `4px` indeterminate progress bar paired with right-aligned tabular text: `다운로드 시작 중...` when 0 **Slides** completed, or `이미지 {completed}장 다운로드됨` when 1 or more. Never show `0 / 0`, `0%`, or `NaN%`. | Watch **Slides** increment, or submit another URL. |
| **`downloading` (total known)** | `다운로드 중` (`--status-active-bg` / `--status-active-text`) | `metadata.title` verbatim if present; otherwise `작품 #{articleId}`. | Artist, language pill, and `#{articleId}`. | Applies when `progress.total > 0`. `4px` determinate progress bar (`width: {percent}%`, `--progress-fill` on `--progress-track`) paired with right-aligned tabular text (`min-width: 164px`, `white-space: nowrap`): `이미지 {completed} / {total} · {percent}%`. Clamp `completed` to `[0, total]` and compute `percent = Math.floor((completed / total) * 100)` so `99 / 100` never displays `100%` prematurely. | Watch live progress toward completion, or submit another URL. |
| **`completed`** | `완료` (`--status-done-bg` / `--status-done-text`) | `metadata.title` verbatim if present; otherwise `작품 #{articleId}`. | Artist, language pill, and `#{articleId}`. | Replace the progress bar with a two-part outcome strip. When `outputFolder` is non-null, left side (`flex: 1`, `min-width: 0`) shows `저장 위치:` (`--text-secondary`) plus the unmodified `outputFolder` path inside `<code class="saved-path">` (`--bg-subtle`, `padding: 2px 6px`, `--radius-sm`, `user-select: all`, `word-break: break-all`, `overflow-wrap: anywhere`) so one click selects the exact path. If `outputFolder` is `null`, omit the `저장 위치:` element. Right side (`flex-shrink: 0`, `white-space: nowrap`): `이미지 {count}장`, tabular numerals, `--text-secondary`. | Click the path and press `Ctrl+C` to copy it to the clipboard, then paste it into File Explorer's address bar, or submit another URL. |
| **`failed`** | `실패` (`--status-failed-bg` / `--status-failed-text`) | `metadata.title` verbatim if present; otherwise `작품 #{articleId}`. | Resolved metadata if `metadata` is present; otherwise `sourceUrl` in muted monospace (`--text-muted`, `word-break: break-all`). | Inline callout box (`background: var(--status-failed-bg)`, `padding: 8px 10px`, `--radius-sm`, straight `3px` left accent bar in `--status-failed-border` rendered via inset box-shadow or clipped left strip so corners do not curve inward, falling back to `border-left` in `forced-colors` mode): (1) primary Korean message looked up from `error.code` in Section 7 (using `retryAfterSeconds` on `rate_limited` and `status` on `http_error`, falling back to `error.job.unknown` for unrecognized future codes) in `--status-failed-text` (`text-meta`, weight `500`), (2) optional Korean context lines in `--text-secondary` (`text-meta`): `오류 위치: 이미지 #{slideIndex}` when `error.slideIndex` is present, joined with ` · ` to partial progress (`이미지 {total}장 중 {completed}장 저장 후 중단됨` or `이미지 {completed}장 저장 후 중단됨`) when `progress.completed > 0`; a `저장 위치:` line with `<code class="saved-path">` (`--bg-card`, `padding: 1px 5px`, `--radius-sm`, `user-select: all`, `word-break: break-all`, `overflow-wrap: anywhere`) showing `outputFolder` verbatim only when `progress.completed > 0` and `outputFolder` is non-null (omit when `progress.completed === 0` so users are not pointed at an empty folder); and a separate `문제 경로:` line with `<code>` (`user-select: all`, `word-break: break-all`) when `error.path` is present, and (3) secondary technical detail line in `text-tech` (`11px`, `--font-mono`, `--text-muted`, `lang="en"`, `overflow-wrap: anywhere`) displaying `{code} · {message}`. | Read the failure reason and submit the URL again later if the cause is transient. (No Retry or Remove buttons in Part 1.) |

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

- Set `<html lang="ko">`. Use one `<header>` (`<h1>`), one `<main>`, one `<section aria-label="작품 URL 입력">` containing the submission `<form>`, and one `<section aria-labelledby="queue-heading">` (`<h2 id="queue-heading">`). When the window is in `booting`, `startup_error`, or `empty` states, keep `<h2 id="queue-heading" class="sr-only">다운로드 작업</h2>` in the DOM so heading levels never skip from `h1` to `h3`.
- **Tab sequence in `empty` and `populated` states (Settings closed):**
  1. Header `보안 인증` badge button ([clearance.md](./clearance.md), skipped when disabled; when its non-modal popover is open, popover controls follow immediately in Tab order)
  2. Header `설정` button ([settings.md](./settings.md), skipped when disabled)
  3. `#article-url-input` (labeled by visible `<label htmlFor="article-url-input">작품 URL</label>`; receives initial focus on app ready)
  4. `다운로드` button (automatically skipped when disabled)
  5. Summary `결과 닫기` (`×`) button (present only when a submission summary is visible; see [url-intake.md](./url-intake.md))
  6. Main queue scroll container (`role="group"`, `tabIndex={0}`, `aria-label="다운로드 작업 영역"`, present only in `populated` state so keyboard users can scroll long lists with arrow keys, `PageUp`, and `PageDown`)
- **Tab sequence in `startup_error` state:**
  1. `다시 연결` button
- **Focus indicator:** Never suppress focus outlines. Apply `:focus-visible { outline: 2px solid var(--focus-ring); outline-offset: 2px; }` on inputs and buttons. On the full-bleed Main queue scroll container, draw the focus ring inside its box (`outline-offset: -2px`) so all four edges stay visible inside the viewport.

#### ARIA labels and live announcements

- Link `#article-url-input` via `aria-describedby` to the helper caption id when valid, or to `#article-url-error` (the Korean message `<p role="alert">` alone, excluding the English detail line) when invalid, toggling `aria-invalid="true"` on rejection.
- On every progress bar (`queued`, `resolving`, `downloading`), set `role="progressbar"` and `aria-label="다운로드 진행률: <title or fallback>"`:
  - **Determinate (`queued` and known-total `downloading`):** set `aria-valuemin="0"`, `aria-valuemax={total || 100}`, `aria-valuenow={clampedCompleted}`, and `aria-valuetext` (`대기 중` when queued; `이미지 {total}장 중 {completed}장 완료, {percent}%` when downloading).
  - **Indeterminate (`resolving` and unknown-total `downloading`):** omit `aria-valuenow`, `aria-valuemin`, and `aria-valuemax`, and set `aria-valuetext` (`작품 확인 중` when resolving; `이미지 {completed}장 다운로드됨, 전체 수량 미정` when downloading with unknown total).
- **Live region throttling and sharing:** Never put `aria-live` on the **Download Job** list or on visible progress numbers, because `4` to `10 Hz` snapshot updates would flood NVDA and Windows Narrator. Use **one visually hidden polite live region** (`role="status"`, `aria-live="polite"`, `aria-atomic="true"`), mounted outside the `inert` main-window shell so it is shared cleanly with [settings.md](./settings.md#4-accessibility-focus-keyboard-and-live-announcements), [clearance.md](./clearance.md#4-키보드-초점-화면-읽기-wcag-21-aa), and [url-intake.md](./url-intake.md#4-accessibility-keyboard-path-and-shared-live-region):
  1. **Immediate (never throttled):** Submission summary and empty-drop notice ([url-intake.md](./url-intake.md)), covered in-flight submission failure (`sr.submitFailed`: `URL 추가 실패: {message}`, when `submit_text` rejects while a modal covers the `inert` main window), Settings saved (`sr.settingsSaved`), job enters `completed` (`sr.completedCount` or `sr.completedNoCount`), job enters `failed` (`sr.failed`, reading the Korean error message only, never the raw English detail).
  2. **Throttled known-total progress:** Announce per job only when crossing `25%`, `50%`, or `75%` AND at least `10 seconds` have elapsed since the previous progress announcement for that job (`sr.progressKnown`), suppressed for `3 seconds` after any user-triggered announcement.
  3. **Throttled unknown-total progress:** Announce per job at most once every `15 seconds` when `completed` has increased since the last announcement (`sr.progressUnknown`), suppressed for `3 seconds` after any user-triggered announcement.
  4. **Restart baseline, modal deferral & silent micro-transitions:** Jobs already `completed` or `failed` in the initial `list_jobs` snapshot (persisted from earlier sessions in Issue #4) are never announced on startup or on later snapshots where their status does not change; unfinished jobs restored on startup begin again from `0` without announcing transitions between `queued`, `resolving`, and `downloading` at 0%. While Settings is open, drop throttled progress ticks and defer terminal job endings until the modal closes.
- Keep `role="alert"` exclusively for immediate error or confirmation events: submission backend/IPC failures, startup backend-unreachable card, and Settings load/save/picker errors and discard prompt.

#### High contrast and reduced motion

- **Non-color state cues:** Every status uses an explicit Korean word badge (`대기 중`, `확인 중`, `다운로드 중`, `완료`, `실패`); `failed` rows add a `3px` left border and dedicated error callout box; `completed` rows show the saved location text.
- **Windows Forced Colors (`@media (forced-colors: active)`):** Preserve `1px solid ButtonText` on inputs, buttons, badges, and progress tracks, and paint the progress fill and `:focus-visible` outline with `Highlight`.
- **Reduced motion (`@media (prefers-reduced-motion: reduce)`):**
  - Set `--duration-fast: 0ms` and `--duration-normal: 0ms`.
  - Stop spinner rotation on `추가 중...` (text remains visible).
  - Replace the animated indeterminate progress bar with a static `45deg` diagonal stripe pattern (`repeating-linear-gradient(45deg, var(--progress-fill) 0 6px, var(--progress-track) 6px 12px)`) so indeterminate state remains visually distinct from 0% and 100% with zero motion.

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

*(Warning tokens used by [settings.md](./settings.md#5-visual-tokens-delta-from-main-windowmd), [url-intake.md](./url-intake.md#4-accessibility-keyboard-path-and-shared-live-region), and future Part 2 hold banners: `--status-warn-bg` `#FEF4E2` / `#382914` and `--status-warn-text` `#8A4B00` / `#FCD34D`, contrast `6.24:1` / `9.74:1`. See those companion specs for modal backdrop and drop-scrim delta tokens.)*

---

### 7. Centralized interface wording table

Keep every user-visible and screen-reader Korean string in one TypeScript module keyed by these stable identifiers so wording edits and future localization touch only one file. Every interpolated template avoids batchim-dependent Korean particles (`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`) after variable text by using colon labels or invariant counter units (`장`, `건`, `명`).

#### Core interface strings

| Key | Korean text | English gloss |
| --- | --- | --- |
| `app.title` | `HentaiPaw Downloader` | Application name in title bar and header |
| `input.sectionAriaLabel` | `작품 URL 입력` | Accessible label for URL submission section |
| `input.label` | `작품 URL` | Visible label above URL input |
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
| `empty.body` | *(Updated in [url-intake.md](./url-intake.md#5-centralized-interface-wording-table))* | Empty state card body |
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
| `progress.queued` | `대기 중` | Row 3 text and `aria-valuetext` when `queued` |
| `progress.resolving` | `작품 확인 중...` | Row 3 text when `resolving` |
| `progress.ariaResolving` | `작품 확인 중` | Progress bar `aria-valuetext` when `resolving` |
| `progress.starting` | `다운로드 시작 중...` | Row 3 text when `downloading`, total unknown, 0 Slides |
| `progress.unknownCount` | `이미지 {completed}장 다운로드됨` | Row 3 text when `downloading`, total unknown, >= 1 Slide |
| `progress.knownCount` | `이미지 {completed} / {total} · {percent}%` | Row 3 text when `downloading`, total known |
| `progress.ariaKnown` | `이미지 {total}장 중 {completed}장 완료, {percent}%` | Progress bar `aria-valuetext` when total known |
| `progress.ariaUnknown` | `이미지 {completed}장 다운로드됨, 전체 수량 미정` | Progress bar `aria-valuetext` when total unknown |
| `completed.savedLabel` | `저장 위치:` | Row 3 prefix on `completed` rows (when `outputFolder` is non-null) and on `failed` rows (when `progress.completed > 0` and `outputFolder` is non-null) |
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

#### Backend `ErrorCode` strings (shared job codes plus unknown fallbacks)

Translate exclusively from `EngineError.code` (serialized `snake_case`), never by parsing `EngineError.message`. Show `{code} · {message}` only as secondary technical detail (`text-tech`, `--text-muted`, `lang="en"`). Settings-specific download-root error codes (`download_root_*`) and Settings overrides for `storage_error` live in [settings.md Section 6](./settings.md#6-centralized-interface-wording-table). `invalid_article_url` was removed in Issue #13.

| `ErrorCode` or fallback key | Korean text | English gloss |
| --- | --- | --- |
| `not_found` | `작품이나 이미지를 찾을 수 없습니다. 삭제되었거나 잘못된 주소일 수 있습니다.` | Article or Slide not found (HTTP 404) |
| `access_denied` | `사이트에서 접근을 거부했습니다.` | Site denied access (HTTP 403 without challenge) |
| `rate_limited` (without `retryAfterSeconds` or `0`) | `서버 요청 제한으로 다운로드하지 못했습니다. 잠시 후 다시 시도해 주세요.` | Server rate limit reached; try again later |
| `rate_limited` (with `retryAfterSeconds > 0`) | `서버 요청 제한으로 다운로드하지 못했습니다. 약 {retryAfterSeconds}초 후 다시 시도해 주세요.` | Server rate limit reached; try again after N seconds |
| `http_error` (without `status`) | `서버가 오류로 응답했습니다.` | Server returned an error HTTP response |
| `http_error` (with `status`) | `서버가 오류로 응답했습니다. (HTTP {status})` | Server returned HTTP error response with status code |
| `network_error` | `네트워크 연결 문제나 시간 초과로 서버와 통신하지 못했습니다.` | Request failed before HTTP status (connection, timeout, body read) |
| `challenge_required` | `사이트와 다른 서버(예: 이미지 서버)에서 보안 인증을 요청해 인증 창으로 처리할 수 없습니다. 잠시 후 URL을 다시 추가해 주세요.` | Cross-origin host (such as the image host) presented a challenge that the verification window cannot solve |
| `clearance_rejected` | `보안 인증이 취소되어 다운로드를 진행할 수 없습니다.` | Clearance verification was dismissed by the user |
| `clearance_unavailable` | `보안 인증이 필요합니다. 오른쪽 위 '보안 인증' 버튼에서 인증을 마친 뒤 URL을 다시 추가해 주세요.` | Site presented a challenge; user must verify via the header badge and re-submit the URL |
| `connection_reset_exhausted` | `서버 연결이 계속 끊어져 접속하지 못했습니다. 잠시 후 URL을 다시 추가해 주세요.` | Repeated connection-establishment resets or timeouts exhausted |
| `unexpected_content` | `서버에서 예상과 다른 형식의 응답을 받았습니다. 손상되었거나 차단된 응답일 수 있습니다.` | Response body was not usable content (such as non-UTF-8 document) |
| `site_layout_changed` | `작품 정보나 이미지 구성을 읽을 수 없습니다. 사이트 구조가 바뀌었을 수 있습니다.` | Site HTML or Flight layout did not match expected structure |
| `io_error` | `파일을 저장하지 못했습니다. 저장 폴더의 권한이나 디스크 공간을 확인해 주세요.` | File-system write or access failure |
| `storage_error` | `앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` | SQLite / app data persistence failure on a **Download Job** |
| `configuration_error` | `앱의 사이트 주소 설정이 올바르지 않아 사이트에 접속할 수 없습니다.` | Engine could not build a request URL from configured site base URL |
| `internal_error` | `앱 내부 오류로 다운로드 작업을 완료하지 못했습니다.` | Internal engine failure before worker execution |
| `error.submit.unknown` | `알 수 없는 오류로 URL을 추가하지 못했습니다.` | Fallback when `submit_text` returns an unrecognized `ErrorCode` |
| `error.job.unknown` | `알 수 없는 오류로 다운로드에 실패했습니다.` | Fallback when `DownloadJob.error` has an unrecognized `ErrorCode` |

#### Displaying optional `EngineError` fields

- **`retryAfterSeconds` (`rate_limited`):** Insert directly into the primary Korean message when `retryAfterSeconds > 0`. Omit when absent or `0`.
- **`status` (`http_error`, `not_found`, `access_denied`, `rate_limited`):** Append `(HTTP {status})` to the primary Korean message on `http_error` so the specific status code is visible. On `not_found`, `access_denied`, and `rate_limited`, do not repeat the status number in the primary Korean text; it already appears in the secondary `{code} · {message}` line.
- **`slideIndex` (1-based position in the **Slide Sequence**):** Render `오류 위치: 이미지 #{slideIndex}` (`failed.slideContext`) in `--text-secondary` below the primary Korean message. When `progress.completed > 0`, join them on one line with ` · ` (for example, `오류 위치: 이미지 #13 · 이미지 45장 중 12장 저장 후 중단됨`).
- **`path` (`io_error`, `storage_error`, `download_root_*`):** Render a separate context line below the primary message with `문제 경로:` (`failed.pathLabel`, `--text-secondary`) followed by `<code>` (`--font-mono`, `user-select: all`, `word-break: break-all`, `overflow-wrap: anywhere`) containing `error.path` verbatim.

#### Frontend-side IPC transport failure (not an `ErrorCode`)

When invoking a Tauri command fails to reach the backend and throws before returning an `EngineError`, use these frontend-only keys:

| Key | Korean text | English gloss |
| --- | --- | --- |
| `boot.error.title` / `boot.error.body` | `다운로더에 연결할 수 없습니다` / `시작할 때 백그라운드 서비스가 응답하지 않았습니다.` | Initial `list_jobs` IPC failure at startup |
| `error.ipc.unavailable` | `다운로더 서비스가 응답하지 않습니다.` | `submit_text`, `get_settings`, `update_settings`, `get_clearance_status`, or `open_clearance_window` IPC failure after startup |

#### 셸 시작 실패 대화상자 문구 (`src-tauri/src/lib.rs`)

Tauri가 메인 창을 띄우기 전에 시작에 실패하면 네이티브 Windows 오류 대화상자를 표시한다. 창 제목은 `HentaiPaw Downloader`를 그대로 쓴다. 단, 같은 데이터 폴더로 앱이 이미 실행 중이거나 시작 설정이 거부된 경우에는 대화상자를 띄우지 않고 바로 종료한다.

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
| 작품 URL                                                                   |
| +---------------------------------------------------------+ +------------+ |
| | https://hentaipaw.com/articles/123456                   | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| 작품 URL이나 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나, 링크를 창에   |
| 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)                            |
+----------------------------------------------------------------------------+
|                                                                            |
|                                                                            |
|             +------------------------------------------------+             |
|             |            다운로드 작업이 없습니다            |             |
|             |                                                |             |
|             |  위 입력란에 작품 URL이나 글을 붙여넣고        |             |
|             |  '다운로드'를 누르거나, 브라우저 링크를 창에   |             |
|             |  끌어다 놓으면 이미지가 폴더에 저장됩니다.     |             |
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
| 작품 URL                                                                   |
| +---------------------------------------------------------+ +------------+ |
| | https://hentaipaw.com/articles/123456                   | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| 작품 URL이나 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나, 링크를 창에   |
| 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)                            |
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

#### Backend unreachable at start

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                            [_][O][X]  |
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                              [ 설정 ] |
+----------------------------------------------------------------------------+
| 작품 URL                                                                   |
| +---------------------------------------------------------+ +------------+ |
| | (비활성화됨)                                            | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| 작품 URL이나 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나, 링크를 창에   |
| 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)                            |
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

- **Commands and snapshots:** `list_jobs()` returns `EngineSnapshot { revision, jobs }`. `submit_text({ input })` (replacing `submit_article_url`; see [url-intake.md](./url-intake.md#7-backend-contract-usage)) returns `Result<SubmissionResult, EngineError>`. Settings commands (`get_settings`, `update_settings`, `pick_download_root`) are specified in [settings.md](./settings.md#8-backend-contract-usage). Snapshot events carry `EngineSnapshot`.
- **Snapshot revision gating (`EngineSnapshot.revision`):** Track `lastAppliedRevision: number | null` in the UI. Apply an incoming snapshot from `list_jobs`, `submit_text`, or an event only when `lastAppliedRevision === null || incoming.revision > lastAppliedRevision`, discarding older or duplicate snapshots.
- **Submission ordering (`EngineSnapshot.jobs`):** The backend guarantees `jobs` is in submission order, oldest first, append-only, with no removal. Render `[...snapshot.jobs].reverse()` so the newest **Download Job** appears at the top. Never sort by `job.id`, because opaque string IDs such as `job-10` sort out of numeric order.
- **Job identity and pre-metadata fields (`DownloadJob.id`, `articleId`, `sourceUrl`):** All three exist from job creation. Use `id` as the React list key, `작품 #{articleId}` as the title before `metadata` resolves, and `sourceUrl` as the hover tooltip on `작품 #{articleId}` and as Row 2 context on pre-metadata failures.
- **저장 경로 (`DownloadJob.outputFolder`):** 모든 **Slide**를 받아 최종 폴더를 공개한 뒤에만 값이 있다. 그전(`queued`, `resolving`, `downloading`)과 공개 전에 실패한 작업은 `null`이다. 받는 중인 파일은 앱이 관리하는 숨은 작업 폴더에 있으므로 그 경로는 화면에 보여 주지 않는다. `completed` 행에서는 `저장 위치:` 아래에 값을 그대로 표시한다. `failed` 행도 값이 있을 때만 표시하므로, 공개 전에 실패한 행에는 `저장 위치:`가 나오지 않는다.
- **Structured errors (`EngineError`):** Both command rejections and `DownloadJob.error` always provide a `snake_case` `ErrorCode` (`code`) plus English `message` and optional `status`, `path`, `retryAfterSeconds`, and `slideIndex` fields.
- **Tagged language (`ArticleMetadata.language`):** Tagged by `kind` (`mapped`, `unrecognized`, `missing`), with `TagRef { id, name }` entries for `artists` and `groups`.
- **Empty window download root (dropped):** The empty window does not show the default download root in Issue #3. Because users cannot change the save directory until Settings arrives in Issue #4 and completed or partially saved jobs already show `outputFolder`, displaying a read-only default root on the empty screen adds non-actionable clutter.

---

### 10. Observable behavior checklist (for Seam 2 tests)

Turn each item into an automated test driving `<App />` against an in-memory stateful `BackendAdapter`.

#### Startup, revision gating, and empty state
- [ ] Shows `다운로드 작업을 불러오는 중...` and disables `#article-url-input` and `다운로드` while the initial `list_jobs` call is pending.
- [ ] On initial `list_jobs` IPC failure (frontend-side transport error, not an `ErrorCode`), renders `다운로더에 연결할 수 없습니다`, shows the raw IPC message only as secondary technical detail (`lang="en"`), focuses `다시 연결`, and keeps `#article-url-input` disabled.
- [ ] Clicking `다시 연결` disables the button (`연결 중...`), re-invokes `list_jobs`, and on success transitions to the empty or populated state and moves focus to `#article-url-input`.
- [ ] When initial `list_jobs` returns zero jobs, displays `다운로드 작업이 없습니다` (without any download-root path line) and focuses `#article-url-input`.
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
- [ ] On `completed`, removes the progress bar, displays `이미지 {count}장`, and renders `저장 위치:` with the unmodified selectable `outputFolder` path (or omits `저장 위치:` when `outputFolder` is `null`).
- [ ] On `failed`, maps every `ErrorCode` variant to its distinct Korean message (falling back to `알 수 없는 오류로 다운로드에 실패했습니다.` for an unrecognized code), interpolates `retryAfterSeconds` on `rate_limited` and `(HTTP {status})` on `http_error`, shows `오류 위치: 이미지 #{slideIndex}` when `slideIndex` is set, shows `문제 경로: {path}` when `path` is set, shows partial progress and `저장 위치:` with selectable `outputFolder` when `progress.completed > 0` and `outputFolder` is non-null (omitting `저장 위치:` when `progress.completed === 0`), displays `{code} · {message}` only as secondary technical detail (`lang="en"`), and renders no Retry or Remove buttons.

#### Content edge cases and accessibility
- [ ] Reads `.name` from `TagRef` items in `metadata.artists` and `metadata.groups` verbatim without translation; joins up to 2 artists with `, `, formats more than 2 as `{first}, {second} 외 {remaining}명`, falls back to `groups` when `artists` is empty, and shows `작가 미상` when both are empty.
- [ ] Handles all three tagged `Language` variants: `mapped` displays the Korean language name (`ja` to `일본어`, `ko` to `한국어`, `en` to `영어`, `zh` to `중국어`, or `Intl.DisplayNames(["ko"])`) and sets `lang={code}` on the title; `unrecognized` displays the site-provided `name` verbatim with `title` tooltip and omits `lang` on the title; `missing` displays `알 수 없음` and omits `lang` on the title.
- [ ] Applies `word-break: keep-all` to Korean UI text and Korean titles, switches `:lang(ja)` and `:lang(zh)` titles to Japanese and Chinese Windows fonts, and exposes the complete untruncated title in the `title` attribute.
- [ ] Rapid `4` to `10 Hz` progress snapshots update visible numbers immediately without emitting per-tick screen-reader announcements, announcing only on submit, throttled milestones (`25%`, `50%`, `75%` with `>= 10s` spacing or `>= 15s` when unknown), completion, and failure (never reading English technical error details in live announcements).
- [ ] In `populated` state, the scrollable queue container exposes `role="group"`, `tabIndex={0}`, and `aria-label="다운로드 작업 영역"`, is reachable via `Tab`, and draws its focus ring inside its box (`outline-offset: -2px`).

---

## Part 2: Keep room for (later issues)

Do not build any of the items below in Issue #3. Keep the Part 1 container hierarchy intact so each later feature drops into an existing slot without reworking layout structure.

### Layout attachment map

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader        [ 보안 인증: 준비됨 ] [ 클립보드: 꺼짐 ] [설정]|
|                             ^-- Header right slot (#5, #20, #4)            |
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
| | ^-- #14 local cover thumbnail                     #7, #14 actions --^  | |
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
| **Header status badges** | #20 *(Header `보안 인증` badge designed in [clearance.md](./clearance.md), #5; Header `설정` button designed in [settings.md](./settings.md), #4)* | Right-aligned flex group inside the fixed `44px` Header bar: `보안 인증` (**Clearance Session**) badge and Clipboard Watch ON/OFF toggle (`클립보드 감지`) insert to the left of the `설정` button. | Keep the right side of the Header bar as an open flex slot; do not center the `<h1>` title. |
| **Multi-line intake & drop target** | #13 *(Designed in [url-intake.md](./url-intake.md))* | Auto-growing `<textarea>` (`1–5` lines) inside the Input bar plus full-window HTML5 drag-and-drop overlay (`dragDropEnabled: false`). | Keep the Input bar above the banner/queue stack so future #8 banners insert cleanly beneath the summary slot. |
| **Queue-level banners** | #8 | Dedicated non-scrolling banner stack directly between the Input bar and the Main queue region (shows `보안 인증 필요` and `네트워크 차단됨` holds). | Keep Input bar and Main queue region as separate flex siblings so banners insert cleanly between them without overlapping rows. |
| **Status tabs and search** | #14, #12 | Replaces the `32px` queue header strip directly above the **Download Job** card container: status filter tabs (`전체`, `진행 / 대기`, `완료`, `실패`) on the left, local search input and `완료 항목 비우기` (preserving `완료 기록`) on the right. | Keep the queue header strip as its own container outside the `<ul role="list">` card. |
| **Row actions (and thumbnails)** | #7, #14 | Compact horizontal icon-button slot at the right end of Row 1 beside the status badge (`폴더 열기`, `URL 복사`, `일시정지`/`재개`, `재시도`/`처음부터 다시`, `취소`, `작업 제거`). A `48 x 68px` local cover thumbnail inserts on the far left of the row flex container in Issue #14. | Structure each `<li>` as a horizontal flex container wrapping the 3-line text column (`flex: 1; min-width: 0`) so left thumbnails and right action buttons attach without rewriting row internals. |
| **Settings** | #4 *(Designed in [settings.md](./settings.md))*; later groups #9, #10, #11, #12, #15, #19 | Opened from the far-right Header bar `설정` button as a modal dialog above the main window. Issue #4 builds the `저장` group (`저장 폴더`); later tickets add naming templates (#9), `메타데이터 파일` (#10), `저장 형식` (#11), `완료 기록 초기화` (#12), concurrency (#15), and proxy (#19) inside the same scrolling dialog body. | Never add a sidebar or left navigation rail; keep the single-window queue layout intact. |
| **Listing selection window** | #16, #17, #18 | Triggered automatically when a **Listing** (`목록`) URL is submitted in the top Input bar or dropped onto the window (reported as unsupported count in #13); opens as a large modal dialog (`목록 선택`) centered over the main window displaying `작품` entries with selection phrased around it, such as `작품 40개 중 12개 선택` (the same modal layer hosts the #12 duplicate `건너뛰기` / `강제 재다운로드` dialog). | Keep submission routing in the backend adapter response so a single submit action can later open a modal without changing the input bar structure. |
