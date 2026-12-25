# Main window UX specification

- **Target ticket:** Issue #3 (Walking Skeleton)
- **Parent spec:** Issue #1
- **Platform:** Windows 10 and Windows 11 desktop (Tauri v2, React, TypeScript, Tailwind CSS)
- **Interface language:** Korean (`<html lang="ko">`), using formal polite **`합니다체`** for sentences and short noun-style labels for buttons, headings, and statuses. Never mix `해요체` (`-해요`, `-하세요`) or stiff imperative (`-하십시오`) into the interface. Keep the brand name `HentaiPaw Downloader` untranslated in the title bar and header.
- **Domain vocabulary:** Code and this document use the English canonical terms from `GLOSSARY.md` (**Article**, **Slide**, **Slide Sequence**, **Listing**, **Listing Candidate**, **Download Job**, **Completed History**, **Clearance Session**, **Output Mode**, **Metadata Sidecar**). All on-screen Korean text follows the Glossary-to-Korean display term table below.

This document has two parts. Implement everything in **Part 1** for Issue #3. Do not implement anything in **Part 2** now; Part 2 only reserves layout slots for later issues.

---

## Korean display terminology (Glossary mapping)

Map every glossary term that appears on screen to one consistent Korean display term across Part 1 and Part 2. Do not edit `GLOSSARY.md`; English names remain the terms in code and engineering documents.

| Glossary term | Korean display term | Appears in | Reason |
| --- | --- | --- | --- |
| **Article** | `작품` | Part 1, Part 2 | Immediately understood by Korean comic and illustration downloader users; avoids forum connotations (`게시물`) and news jargon (`아티클`). |
| **Slide** | `이미지` | Part 1, Part 2 | Natural term for downloaded image files (counted with invariant unit `장`, such as `이미지 32장`); avoids PowerPoint connotations (`슬라이드`). |
| **Slide Sequence** | `이미지 구성` | Part 1, Part 2 | Conveys ordered images and revision identity without colliding with `목록` (**Listing**). |
| **Listing** | `목록` | Part 2 | Standard Korean desktop term for a browsable collection (artist, tag, search, or ranking view). |
| **Listing Candidate** | `선택 항목` | Part 2 | Literal `목록 후보` reads awkwardly; `선택 항목` tells users these entries can be checked or unchecked before creating **Download Jobs**. |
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
   - Background: `--bg-card`. Bottom border: `1px solid var(--border-subtle)`.
   - Left side: `<h1>` with text `HentaiPaw Downloader` (`text-title`).
   - Right side: Empty flex container (`margin-left: auto`) reserved for Part 2 header controls. Render no placeholder buttons or empty labels here in Part 1.
2. **Input bar (auto height, non-scrolling).**
   - Background: `--bg-window`. Padding: `12px 16px`. Bottom border: `1px solid var(--border-subtle)`.
   - Contains the **Article** URL `<form>` with visible label `작품 URL`, a single-line text input (`flex: 1`, `min-width: 0`, `height: 36px`), a primary `다운로드` button (`height: 36px`, `min-width: 108px`, `white-space: nowrap`), and one inline helper or validation-error slot directly beneath the input.
3. **Main queue region (`flex: 1`, `min-height: 0`, vertically scrollable).**
   - Background: `--bg-window`. Scroll settings: `overflow-y: auto` and `scrollbar-gutter: stable`. Padding: `16px`.
   - Renders exactly one of four window states: initial loading, startup error, empty queue, or the **Download Job** list.

#### Resize and long-list behavior

- **Wide windows (`> 1152px` viewport width):** Keep backgrounds full-bleed and keep the vertical scrollbar at the right edge of the Main queue region. Center the inner content column of the Header bar, Input bar, and Main queue region at `max-width: 1120px` (`margin-inline: auto`). Centering prevents titles on the left and status badges on the right from drifting too far apart to scan on ultrawide monitors.
- **Narrow windows (`560px` to `680px`):** Keep the URL input and `다운로드` button on one horizontal line. Shrink the URL input (`min-width: 0`) while keeping the button at `108px` minimum width (`white-space: nowrap`). Inside each **Download Job** row, wrap the metadata line naturally (`flex-wrap: wrap`) and let the progress readout stack cleanly below the bar if needed, with zero horizontal overflow (`min-width: 0` on every flex child).
- **Long lists:** Keep the Header bar and Input bar pinned at the top while only the Main queue region scrolls. Place newly created **Download Jobs** at the top of the list (newest first).
- **Scroll preservation:** When the user submits a new URL and the backend accepts it, scroll the Main queue region to `scrollTop = 0` so the new **Download Job** is immediately visible. When background snapshot events update existing rows, never reset scroll position so inspecting older rows remains stable.

---

### 2. Submit interaction

#### Input configuration and validation boundary

- Render `<form noValidate>` containing `<input id="article-url-input" type="text" inputMode="url" spellCheck={false} autoComplete="off" autoCapitalize="off" />`. Use `type="text"` with `noValidate` instead of `type="url"` so WebView2 never shows localized browser popup tooltips instead of our inline error region.
- **Client-side guard:** Trim leading and trailing whitespace before checking emptiness and before calling the backend submit command. When the trimmed string is empty, set `disabled` on the `다운로드` button and treat pressing `Enter` as a no-op with zero backend calls.
- **Backend-owned URL validation:** Do not check for `https://hentaipaw.com` or URL path regexes in the frontend. Send any non-empty trimmed string to the backend submit command. Issue #3 runs against a local test HTTP server, and later issues add multi-line and viewer URL extraction in the engine, so keeping URL validation in the backend prevents rejecting fixture URLs.

#### Mouse, keyboard, and focus rules

| Trigger or moment | Exact behavior | Reason |
| --- | --- | --- |
| Window finishes initial load (`empty` or `populated`) | Move focus to `#article-url-input`. | Users open the app to paste a URL, so `Ctrl+V` then `Enter` operates without mouse input. |
| Window enters startup error state | Move focus to `다시 연결` button. | Gives keyboard users immediate access to the only recovery control. |
| `Enter` inside `#article-url-input` | Submit the form if trimmed input is non-empty and no submit is pending. | Standard desktop single-field form submission. |
| Click `다운로드` button | Submit the form if trimmed input is non-empty and no submit is pending. | Primary pointer trigger. |
| `Ctrl+L` anywhere in the main window | Focus `#article-url-input` and select its current text (if not disabled). | Matches standard Windows URL-bar shortcut so users can jump back and replace text with one shortcut. |
| Edit `#article-url-input` (`onChange`) | Clear any visible inline submission error and remove `aria-invalid`. | Gives immediate confirmation that the user is correcting the rejected input. |
| `Escape` inside `#article-url-input` | Dismiss any visible inline submission error without clearing typed text. | Prevents accidental loss of a long pasted URL while still letting the user quiet an alert. |

- **No auto-submit on paste:** Pasting into `#article-url-input` inserts text without submitting automatically. Requiring `Enter` or `다운로드` prevents accidental downloads from an unintended clipboard paste.
- **Snapshot isolation:** Incoming background snapshot events update the **Download Job** list only. They never overwrite `#article-url-input` or dismiss an active inline submission error.

#### Pending submission state

While the submit command promise is unresolved:

- Keep the typed URL visible in `#article-url-input` and set `readOnly` (do not set `disabled`). Keeping the input `readOnly` prevents WebView2 from dropping focus to `<body>` while the request runs.
- Disable the `다운로드` button, set `aria-busy="true"` on the form, and change the button label to `추가 중...` with a `12px` inline spinner (omit spinner rotation under reduced motion). Keep `min-width: 108px` and `white-space: nowrap` so switching between `다운로드` and `추가 중...` never shifts layout.
- Ignore duplicate clicks or `Enter` presses until the pending submit settles.

#### Outcome handling

- **On submit success:**
  1. Clear `#article-url-input` to `""`.
  2. Clear any inline submission error and `aria-invalid`.
  3. Keep focus in `#article-url-input` so the user can paste another **Article** URL immediately.
  4. Apply the returned state snapshot (ignoring it if a newer snapshot event arrived while submit was pending; see Backend requests).
  5. Scroll the Main queue region to `scrollTop = 0`.
  6. Trigger the screen-reader live announcement `sr.jobAdded` (`다운로드 작업이 추가되었습니다.`).
- **On submit failure (rejected URL or backend error during submit):**
  1. Keep the user's exact typed text inside `#article-url-input` without wiping it.
  2. Keep focus in `#article-url-input` without altering cursor position so the user can edit a typo or press `Ctrl+A` then `Ctrl+V` to replace it.
  3. Set `aria-invalid="true"` on `#article-url-input` and style its border with `2px solid var(--status-failed-border)`.
  4. Replace the helper caption directly beneath the input with the inline error block (`role="alert"`):
     - **Primary line (Korean):** Map the backend error code to its Korean message in Section 7 (`error.submit.*`), or display `error.submit.unknown` (`알 수 없는 오류로 URL을 추가하지 못했습니다.`) when the code is unknown or absent. Style in `--status-failed-text` (`text-meta`, weight `500`).
     - **Secondary technical detail (optional, subordinate):** If the backend supplied an error code or English message, render one quiet line beneath the Korean message in `--font-mono`, `11px` (`line-height: 16px`), `--text-muted`, `lang="en"`, formatted as `{code} · {englishMessage}` (or whichever part is present), single-line ellipsis with the full string in `title`. Never show the raw English message as the primary error text.

---

### 3. Window states and Download Job row states

#### Window-level states

Every startup and runtime window state is mutually exclusive inside the Main queue region:

| Window state | When active | What is shown | What the user can do next |
| --- | --- | --- | --- |
| **Initial loading** (`booting`) | App mounted and initial list command is pending. | Header bar is visible. Input bar is disabled (`#article-url-input` and `다운로드` both disabled). Main queue region shows a centered muted status line: `다운로드 작업을 불러오는 중...` (`aria-busy="true"`). | Wait for the initial list response to resolve. |
| **Backend unreachable at start** (`startup_error`) | Initial list command fails or rejects. | Header bar is visible. Input bar stays disabled. Main queue region shows a centered card (`max-width: 440px`, `--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`, `padding: 24px`, `role="alert"`) with heading `다운로더에 연결할 수 없습니다`, body `시작할 때 백그라운드 서비스가 응답하지 않았습니다.`, optional secondary technical detail block (`--bg-subtle`, `--font-mono`, `11px`, `--text-muted`, `lang="en"`) containing the backend code and English message when provided, and primary button `다시 연결` (`min-width: 112px`, `white-space: nowrap`, changes to `연결 중...` and disables while retrying). | Click `다시 연결` (or press `Enter`) to re-attempt startup load, or close the window. |
| **Empty queue** (`empty`) | Initial load succeeded and snapshot contains 0 **Download Jobs**. | Header bar and enabled, focused Input bar. Main queue region shows a centered card (`max-width: 440px`, `--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`, `padding: 24px`) with heading `다운로드 작업이 없습니다` and body `위 입력란에 작품 URL을 붙여넣고 '다운로드'를 누르면 이미지가 폴더에 저장됩니다.` If the backend supplies a default download root (see Backend request 1), show one muted line beneath it: `저장 폴더: {path}` (path in `--font-mono`). | Paste an **Article** URL and press `Enter` or select `다운로드`. |
| **Populated queue** (`populated`) | Snapshot contains 1 or more **Download Jobs**. | Header bar and enabled Input bar. Inside the Main queue region: a `32px` section header strip showing `다운로드 작업` (`<h2>`) plus total count (such as `6`) on the left and non-zero status counts joined by `, ` on the right (`진행 중 {count}건` for `queued`, `resolving`, and `downloading` combined; `완료 {count}건`; `실패 {count}건`), directly above a rounded card container (`--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`) holding `<ul role="list">` of **Download Job** rows separated by `1px solid var(--border-subtle)`. | Watch progress, copy saved folder paths from completed rows, scroll the list, or submit another **Article** URL. |

#### Download Job row layout and metadata selection

Each **Download Job** renders as a `<li role="listitem">` with `padding: 12px 16px` and three compact vertical rows:

1. **Row 1 (Title and status):** Left side holds the **Article** title (`text-row-title`, `flex: 1`, `min-width: 0`). Title priority is: (1) trimmed `metadata.title` shown verbatim as received from the site, (2) `작품 #{id}` if `articleId` is known, (3) submitted URL if known, (4) the status fallback title from the wording table. Right side holds the explicit Korean status badge (`text-badge`, `flex-shrink: 0`, `white-space: nowrap`).
2. **Row 2 (Secondary metadata):** Horizontal wrapping strip (`gap: 6px 8px`, `margin-top: 4px`, `text-meta`) showing artist text (site names verbatim), a middot separator (`·`, `aria-hidden="true"`), the compact Korean language pill, and the numeric **Article** ID (`#123456`, tabular numerals) when available.
   - **Displayed metadata:** Show `title`, `artists` (falling back to `groups`), and `language`.
   - **Omitted metadata:** Do not show `parodies`, `characters`, `tags`, `category`, or `groups` (when `artists` is non-empty) inside queue rows. Issue #3 parses those fields for naming templates and **Metadata Sidecars** in later issues; omitting them from queue rows keeps rows dense and scannable.
3. **Row 3 (Progress or outcome):** Full-width strip (`margin-top: 8px`) tailored to the job status.

#### All five Download Job row states

| Status | Status badge (colors) | Row 1 (Title) | Row 2 (Metadata) | Row 3 (Progress or outcome) | What the user can do next |
| --- | --- | --- | --- | --- | --- |
| **`queued`** | `대기 중` (`--status-queued-bg` / `--status-queued-text`) | Resolved **Article** title verbatim if already present; otherwise `작품 #{id}`, submitted URL, or `대기 중인 작품`. | Resolved metadata if present; otherwise `작품 정보 확인 대기 중` (`--text-muted`). | Empty `4px` progress track (`--progress-track`, 0% fill) paired with right-aligned text `대기 중` (`--text-muted`). | Wait for the job to start, or submit another URL. |
| **`resolving`** | `확인 중` (`--status-active-bg` / `--status-active-text`) | Resolved title verbatim if present; otherwise `작품 #{id}`, submitted URL, or `확인 중인 작품`. | Resolved metadata if present; otherwise `작품 정보와 이미지 구성을 확인하는 중...` (`--text-secondary`). | `4px` indeterminate progress bar (sliding `--progress-fill` on `--progress-track`; static stripe under reduced motion) paired with right-aligned text `작품 확인 중...`. | Wait while metadata and the **Slide Sequence** resolve, or submit another URL. |
| **`downloading` (total unknown)** | `다운로드 중` (`--status-active-bg` / `--status-active-text`) | Resolved **Article** title verbatim (or pre-resolution fallback `다운로드 중인 작품`). | Artist, language pill, and `#<id>`. | `4px` indeterminate progress bar paired with right-aligned tabular text: `다운로드 시작 중...` when 0 **Slides** completed, or `이미지 {completed}장 다운로드됨` when 1 or more. Never show `0 / 0`, `0%`, or `NaN%`. | Watch **Slides** increment, or submit another URL. |
| **`downloading` (total known)** | `다운로드 중` (`--status-active-bg` / `--status-active-text`) | Resolved **Article** title verbatim. | Artist, language pill, and `#<id>`. | `4px` determinate progress bar (`width: {percent}%`, `--progress-fill` on `--progress-track`) paired with right-aligned tabular text (`min-width: 164px`, `white-space: nowrap`): `이미지 {completed} / {total} · {percent}%`. Clamp `completed` to `[0, total]` and compute `percent = Math.floor((completed / total) * 100)` so `99 / 100` never displays `100%` prematurely. | Watch live progress toward completion, or submit another URL. |
| **`completed`** | `완료` (`--status-done-bg` / `--status-done-text`) | Resolved **Article** title verbatim (or fallback `완료된 작품`). | Artist, language pill, and `#<id>`. | Replace the progress bar with a two-part outcome strip. Left side (`flex: 1`, `min-width: 0`): `저장 위치:` label (`--text-secondary`) plus full unmodified folder path inside `<code class="saved-path">` (`--bg-subtle`, `padding: 2px 6px`, `--radius-sm`, `user-select: all`, `word-break: break-all`, `overflow-wrap: anywhere`) so one click selects the exact path for `Ctrl+C`. Fallback if backend omits destination path: `기본 다운로드 폴더에 저장되었습니다.` in `--text-secondary`. Right side (`flex-shrink: 0`, `white-space: nowrap`): `이미지 {count}장`, tabular numerals, `--text-secondary`. | Click the path and press `Ctrl+C` to open it in File Explorer, or submit another URL. |
| **`failed`** | `실패` (`--status-failed-bg` / `--status-failed-text`) | Resolved **Article** title verbatim if available; otherwise `작품 #{id}`, submitted URL, or `확인되지 않은 작품`. | Resolved metadata if available; otherwise submitted URL (if different from Row 1) or omitted. | Inline callout box (`background: var(--status-failed-bg)`, `border-left: 3px solid var(--status-failed-border)`, `padding: 8px 10px`, `--radius-sm`): (1) primary Korean message mapped from backend error code (`error.job.*`, falling back to `알 수 없는 오류로 다운로드에 실패했습니다.`) in `--status-failed-text` (`text-meta`, weight `500`), (2) partial progress note in `--text-secondary` when `completed > 0` (`이미지 {total}장 중 {completed}장 저장 후 중단됨` when total known; `이미지 {completed}장 저장 후 중단됨` when unknown), and (3) secondary technical detail line in `--font-mono`, `11px`, `--text-muted`, `lang="en"`, `overflow-wrap: anywhere`, displaying `{code} · {englishMessage}` (omitted only if both code and English message are empty). | Read the failure reason and submit the URL again later if the cause is transient. (No Retry or Remove buttons in Part 1.) |

---

### 4. Content edge cases and CJK handling

- **Site-provided text shown verbatim:** Render all site-provided **Article** text (`title`, `artists`, `groups`, `parodies`, `characters`, `tags`, `category`) exactly as received from the backend. Never translate, re-case, or alter site strings; localize only UI labels, overflow suffixes, empty fallbacks, and BCP 47 language names.
- **Long titles:** Cap visible title lines to 2 (`display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden`) with `dir="auto"`. Put the complete unmodified title string in the HTML `title` attribute for hover inspection; screen readers still read the complete DOM text. Two lines keep bracketed CJK anthology prefixes from hiding the actual title while bounding row height.
- **Word-boundary line breaks for Korean vs Japanese and Chinese:**
  - Set `word-break: keep-all; overflow-wrap: break-word;` on `:root` (`<html lang="ko">`) so all Korean interface text (helper copy, empty state, startup error, inline validation errors, failure descriptions) breaks strictly at Korean word boundaries (어절) rather than splitting syllables mid-word, while still breaking overlong unbroken tokens safely.
  - On **Article** titles and artist names, inherit `word-break: keep-all; overflow-wrap: anywhere;` so Korean titles wrap at word boundaries without overflowing on unbroken strings, and apply `word-break: normal; overflow-wrap: anywhere;` on `:lang(ja), :lang(zh)` title elements so space-free Japanese and Chinese titles wrap cleanly at character boundaries.
  - On file paths (`.saved-path`) and raw URL fallbacks, use `word-break: break-all; overflow-wrap: anywhere;` so long paths never cause horizontal scrolling.
- **Missing or many artists:** Follow the spec hierarchy (`Artists` to `Groups` to `Unknown`) while keeping artist and group names verbatim:
  1. Filter empty or whitespace-only names.
  2. If `artists` has 1 or 2 names, join with `, `.
  3. If `artists` has more than 2 names, show the first 2 joined by `, ` followed by ` 외 {remaining}명` (for example, `Artist A, Artist B 외 3명`, matching Issue #1 US 21), and place the full comma-separated list in the `title` attribute.
  4. If `artists` is empty and `groups` is non-empty, display `groups` using the same rule, with `title="그룹: <full list>"`.
  5. If both `artists` and `groups` are empty, display `작가 미상` in `--text-muted`.
- **Language mapping and unrecognized language:** Normalize language codes case-insensitively before lookup:
  1. Map the 12 core BCP 47 primary codes from Issue #1 directly to natural Korean names: `ja` to `일본어`, `en` to `영어`, `zh` to `중국어`, `ko` to `한국어`, `es` to `스페인어`, `ru` to `러시아어`, `pt` to `포르투갈어`, `fr` to `프랑스어`, `th` to `태국어`, `vi` to `베트남어`, `it` to `이탈리아어`, `de` to `독일어`.
  2. For other valid BCP 47 codes (such as `pl`, `id`, `zh-TW`, `pt-BR`), resolve with `new Intl.DisplayNames(["ko"], { type: "language" }).of(code)` inside a `try` block.
  3. If the language is missing, empty, `und`, `unknown`, or fails BCP 47 resolution (or `Intl.DisplayNames` returns the raw code unchanged), display `알 수 없음` inside the neutral language pill (`--bg-subtle`, `1px solid var(--border-subtle)`, `--text-secondary`). When a non-empty unrecognized value was supplied, attach `title="알 수 없는 언어 코드: <raw>"` and `aria-label="언어: 알 수 없음 (<raw>)"` so malformed raw strings never widen the badge while diagnostic info stays accessible.
- **Locale-appropriate CJK font selection:** Set `lang={validBcp47Code}` on the title element whenever `language` is a valid BCP 47 tag. Combine this with the `:lang(ja)` and `:lang(zh)` font overrides in Section 6 so Windows DirectWrite renders Japanese Kanji in `Yu Gothic UI`, Simplified Chinese Hanzi in `Microsoft YaHei UI`, Traditional Chinese Hanzi in `Microsoft JhengHei UI`, and Korean Hangul in `Malgun Gothic`, and screen readers switch pronunciation tables accurately.
- **Bidirectional safety:** Set `dir="auto"` on the title and artist elements so stray bidirectional characters in site metadata cannot reorder adjacent status badges or **Slide** counts.

---

### 5. Accessibility (WCAG 2.1 AA)

#### Semantic structure and focus order

- Set `<html lang="ko">`. Use one `<header>` (`<h1>`), one `<main>`, one `<section aria-label="작품 URL 입력">` containing the submission `<form>`, and one `<section aria-labelledby="queue-heading">` (`<h2 id="queue-heading">`). When the window is in `booting`, `startup_error`, or `empty` states, keep `<h2 id="queue-heading" class="sr-only">다운로드 작업</h2>` in the DOM so heading levels never skip from `h1` to `h3`.
- **Tab sequence in `empty` and `populated` states:**
  1. `#article-url-input` (labeled by visible `<label htmlFor="article-url-input">작품 URL</label>`)
  2. `다운로드` button (automatically skipped when disabled)
  3. Main queue scroll container (`tabIndex={0}`, `aria-label="다운로드 작업 영역"`, present only in `populated` state so keyboard users can scroll long lists with arrow keys, `PageUp`, and `PageDown`)
- **Tab sequence in `startup_error` state:**
  1. `다시 연결` button
- **Focus indicator:** Never suppress focus outlines. Apply `:focus-visible { outline: 2px solid var(--focus-ring); outline-offset: 2px; }` on inputs, buttons, and the scrollable list container.

#### ARIA labels and live announcements

- Link `#article-url-input` via `aria-describedby` to the helper caption id when valid, or to the inline error id (`role="alert"`) when invalid, toggling `aria-invalid="true"` on rejection.
- On every progress bar (`queued`, `resolving`, `downloading`), set `role="progressbar"` and `aria-label="다운로드 진행률: <title or fallback>"`:
  - **Determinate (`queued` and known-total `downloading`):** set `aria-valuemin="0"`, `aria-valuemax={total || 100}`, `aria-valuenow={clampedCompleted}`, and `aria-valuetext` (`대기 중` when queued; `이미지 {total}장 중 {completed}장 완료, {percent}%` when downloading).
  - **Indeterminate (`resolving` and unknown-total `downloading`):** omit `aria-valuenow`, `aria-valuemin`, and `aria-valuemax`, and set `aria-valuetext` (`작품 확인 중` when resolving; `이미지 {completed}장 다운로드됨, 전체 수량 미정` when downloading with unknown total).
- **Live region throttling:** Never put `aria-live` on the **Download Job** list or on visible progress numbers, because `4` to `10 Hz` snapshot updates would flood NVDA and Windows Narrator. Use **one visually hidden polite live region** (`role="status"`, `aria-live="polite"`, `aria-atomic="true"`) with these exact rules:
  1. **Immediate (never throttled):** Job added on submit (`sr.jobAdded`), job enters `completed` (`sr.completedCount` or `sr.completedNoCount`), job enters `failed` (`sr.failed`, reading the Korean error message only, never the raw English detail).
  2. **Throttled known-total progress:** Announce per job only when crossing `25%`, `50%`, or `75%` AND at least `10 seconds` have elapsed since the previous progress announcement for that job (`sr.progressKnown`).
  3. **Throttled unknown-total progress:** Announce per job at most once every `15 seconds` when `completed` has increased since the last announcement (`sr.progressUnknown`).
  4. **Silent micro-transitions:** Do not announce transitions between `queued`, `resolving`, and `downloading` at 0%.
- Keep `role="alert"` exclusively for immediate error events: rejected URL submission and startup backend-unreachable card.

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
- **Radius:** `--radius-sm: 4px` (badges, language pills, progress track, saved-path pill), `--radius-md: 6px` (input, buttons, error callout), `--radius-lg: 8px` (queue card container, centered state cards).
- **Motion:** `--duration-fast: 100ms` (hover and focus transitions), `--duration-normal: 160ms` (determinate progress width and color transitions), `--duration-indeterminate: 1400ms` (sliding indeterminate bar), `--easing-standard: cubic-bezier(0.2, 0, 0, 1)`. Under `prefers-reduced-motion: reduce`, set fast and normal durations to `0ms` and disable the indeterminate keyframe animation.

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

*(Reserved for Part 2 hold banners: `--status-warn-bg` `#FEF4E2` / `#382914` and `--status-warn-text` `#8A4B00` / `#FCD34D`, contrast `6.24:1` / `9.74:1`.)*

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
| `input.helper` | `작품 URL을 붙여넣고 Enter 키를 누르면 다운로드 작업이 시작됩니다.` | Helper caption below URL input when valid |
| `input.submit` | `다운로드` | Primary submit button (idle) |
| `input.submitting` | `추가 중...` | Primary submit button (pending submit) |
| `boot.loading` | `다운로드 작업을 불러오는 중...` | Initial startup loading message |
| `boot.error.title` | `다운로더에 연결할 수 없습니다` | Startup error card heading |
| `boot.error.body` | `시작할 때 백그라운드 서비스가 응답하지 않았습니다.` | Startup error card body |
| `boot.error.retry` | `다시 연결` | Startup error recovery button (idle) |
| `boot.error.retrying` | `연결 중...` | Startup error recovery button (pending) |
| `empty.title` | `다운로드 작업이 없습니다` | Empty state card heading |
| `empty.body` | `위 입력란에 작품 URL을 붙여넣고 '다운로드'를 누르면 이미지가 폴더에 저장됩니다.` | Empty state card body |
| `empty.saveRootHint` | `저장 폴더: {path}` | Default save folder hint (only when backend supplies root) |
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
| `row.articleIdFallback` | `작품 #{id}` | Row 1 title before metadata resolves when ID is known |
| `row.pendingTitle` | `대기 중인 작품` | Row 1 title when `queued` with no ID or URL |
| `row.resolvingTitle` | `확인 중인 작품` | Row 1 title when `resolving` with no ID or URL |
| `row.downloadingTitle` | `다운로드 중인 작품` | Row 1 title when `downloading` with no title, ID, or URL |
| `row.completedTitle` | `완료된 작품` | Row 1 title when `completed` with no title, ID, or URL |
| `row.unresolvedFailedTitle` | `확인되지 않은 작품` | Row 1 title when `failed` with no ID or URL |
| `row.queuedMeta` | `작품 정보 확인 대기 중` | Row 2 text when `queued` before metadata resolves |
| `row.resolvingMeta` | `작품 정보와 이미지 구성을 확인하는 중...` | Row 2 text when `resolving` before metadata resolves |
| `row.artistUnknown` | `작가 미상` | Row 2 artist when both `artists` and `groups` are empty |
| `row.artistOverflow` | `{first}, {second} 외 {remaining}명` | Row 2 artist format when more than 2 names exist |
| `row.groupTooltip` | `그룹: {groups}` | `title` tooltip when falling back to `groups` |
| `row.languageUnknown` | `알 수 없음` | Row 2 language pill when missing or unrecognized |
| `row.languageUnknownTooltip` | `알 수 없는 언어 코드: {raw}` | `title` tooltip when a raw unrecognized language exists |
| `row.languageUnknownAria` | `언어: 알 수 없음 ({raw})` | `aria-label` for unrecognized language pill |
| `progress.ariaLabel` | `다운로드 진행률: {title}` | Progress bar `aria-label` |
| `progress.queued` | `대기 중` | Row 3 text and `aria-valuetext` when `queued` |
| `progress.resolving` | `작품 확인 중...` | Row 3 text when `resolving` |
| `progress.ariaResolving` | `작품 확인 중` | Progress bar `aria-valuetext` when `resolving` |
| `progress.starting` | `다운로드 시작 중...` | Row 3 text when `downloading`, total unknown, 0 Slides |
| `progress.unknownCount` | `이미지 {completed}장 다운로드됨` | Row 3 text when `downloading`, total unknown, >= 1 Slide |
| `progress.knownCount` | `이미지 {completed} / {total} · {percent}%` | Row 3 text when `downloading`, total known |
| `progress.ariaKnown` | `이미지 {total}장 중 {completed}장 완료, {percent}%` | Progress bar `aria-valuetext` when total known |
| `progress.ariaUnknown` | `이미지 {completed}장 다운로드됨, 전체 수량 미정` | Progress bar `aria-valuetext` when total unknown |
| `completed.savedLabel` | `저장 위치:` | Row 3 prefix on `completed` row when path is known |
| `completed.savedFallback` | `기본 다운로드 폴더에 저장되었습니다.` | Row 3 text on `completed` row when backend omits path |
| `completed.slideCount` | `이미지 {count}장` | Row 3 Slide count on `completed` row |
| `failed.stoppedKnown` | `이미지 {total}장 중 {completed}장 저장 후 중단됨` | Row 3 partial count on `failed` row when completed > 0 and total known |
| `failed.stoppedUnknown` | `이미지 {completed}장 저장 후 중단됨` | Row 3 partial count on `failed` row when completed > 0 and total unknown |
| `sr.jobAdded` | `다운로드 작업이 추가되었습니다.` | Polite live announcement on submit success |
| `sr.progressKnown` | `진행 상황: {title}, 이미지 {total}장 중 {completed}장 완료, {percent}%.` | Polite live announcement on throttled known-total milestone |
| `sr.progressUnknown` | `진행 상황: {title}, 이미지 {completed}장 다운로드됨.` | Polite live announcement on throttled unknown-total interval |
| `sr.completedCount` | `다운로드 완료: {title}, 이미지 {count}장 저장됨.` | Polite live announcement on completion when count > 0 |
| `sr.completedNoCount` | `다운로드 완료: {title}.` | Polite live announcement on completion when count is 0 or unknown |
| `sr.failed` | `다운로드 실패: {title}. {message}` | Polite live announcement on failure (Korean message only) |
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

#### Error strings by situation (backend error code lookup)

Map the backend's stable error code to the matching Korean text below. Display the backend's English message only as secondary technical detail (`text-tech`, `--text-muted`, `lang="en"`) beneath the Korean message. When the error code is unknown or absent, display `error.submit.unknown` (for submit rejections) or `error.job.unknown` (for failed **Download Jobs**).

| Key | Error situation | Korean text | English gloss |
| --- | --- | --- | --- |
| `error.submit.invalidUrl` | Malformed URL or non-Article path | `올바른 작품 URL이 아닙니다.` | Not a valid Article URL |
| `error.submit.unsupportedUrl` | Unsupported URL type in Issue #3 (such as a **Listing** or `/viewer` URL) | `현재 버전에서는 단일 작품 URL만 지원합니다.` | Only single Article URLs are supported in this version |
| `error.submit.duplicateActive` | Article is already in an active **Download Job** | `이미 진행 중인 다운로드 작업입니다.` | This Download Job is already in progress |
| `error.submit.backendUnavailable` | Backend IPC unreachable during submission | `다운로더 서비스가 응답하지 않습니다.` | The downloader service did not respond |
| `error.submit.unknown` | Unknown or unmapped submit error code (fallback) | `알 수 없는 오류로 URL을 추가하지 못했습니다.` | Could not add URL due to an unknown error |
| `error.job.notFound` | Remote **Article** or **Slide** returned HTTP 404 | `작품을 찾을 수 없습니다. 삭제되었거나 잘못된 주소입니다.` | Article not found; deleted or invalid address |
| `error.job.rateLimited` | Site returned HTTP 429 rate limit | `서버 요청 제한에 도달했습니다. 잠시 후 다시 다운로드할 수 있습니다.` | Server rate limit reached; try again later |
| `error.job.accessDenied` | Non-challenge HTTP 403 or rejected verification | `사이트 접근이 거부되었습니다.` | Access to the site was denied |
| `error.job.challengeRequired` | Cloudflare anti-bot challenge (`cf-mitigated: challenge`) | `사이트 보안 인증이 필요합니다.` | Site clearance verification is required |
| `error.job.networkError` | Connection reset, timeout, DNS failure, or HTTP 5xx | `네트워크 오류로 서버에 연결할 수 없습니다.` | Could not connect to server due to a network error |
| `error.job.invalidSlide` | Non-image response or failed magic-byte validation | `올바른 이미지 데이터가 아닙니다. 손상되었거나 차단된 응답입니다.` | Invalid Slide data; corrupted or blocked response |
| `error.job.siteLayoutChanged` | HTML or Flight parser failure on unexpected markup | `사이트 구조가 변경되어 작품 정보를 읽을 수 없습니다.` | Site layout changed; could not read Article data |
| `error.job.diskError` | File write, permission, path budget, or disk space error | `파일을 저장하지 못했습니다. 저장 폴더 권한과 남은 디스크 공간에 문제가 있을 수 있습니다.` | Could not save files; check folder permissions and disk space |
| `error.job.unknown` | Unknown or unmapped job failure code (fallback) | `알 수 없는 오류로 다운로드에 실패했습니다.` | Download failed due to an unknown error |

---

### 8. Wireframes

#### Empty window (initial state after load)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                            [_][O][X]  |
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                                       |
+----------------------------------------------------------------------------+
| 작품 URL                                                                   |
| +---------------------------------------------------------+ +------------+ |
| | https://hentaipaw.com/articles/123456                   | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| 작품 URL을 붙여넣고 Enter 키를 누르면 다운로드 작업이 시작됩니다.          |
+----------------------------------------------------------------------------+
|                                                                            |
|                                                                            |
|               +--------------------------------------------+               |
|               |          다운로드 작업이 없습니다          |               |
|               |                                            |               |
|               |  위 입력란에 작품 URL을 붙여넣고           |               |
|               |  '다운로드'를 누르면 이미지가 폴더에       |               |
|               |  저장됩니다.                               |               |
|               +--------------------------------------------+               |
|                                                                            |
|                                                                            |
+----------------------------------------------------------------------------+
```

#### Populated window (inline rejected URL error + all five Download Job row states)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                            [_][O][X]  |
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                                       |
+----------------------------------------------------------------------------+
| 작품 URL                                                                   |
| +=========================================================+ +------------+ |
| | https://example.com/not-an-article                      | |  다운로드  | |
| +=========================================================+ +------------+ |
| ! 올바른 작품 URL이 아닙니다.                                              |
|   INVALID_URL · expected /articles/{id} URL                                |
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
| | Studio North · [알 수 없음] · #984102                                  | |
| | 저장 위치: [C:\Downloads\[Studio North] Quiet Harbor...]   이미지 32장 | |
| +------------------------------------------------------------------------+ |
| | Broken Mirror Anthology                                       [ 실패 ] | |
| | Artist C · [영어] · #984077                                            | |
| | |! 작품을 찾을 수 없습니다. 삭제되었거나 잘못된 주소입니다.            | |
| | |  이미지 45장 중 12장 저장 후 중단됨                                  | |
| | |  NOT_FOUND · Server returned HTTP 404                                | |
| +------------------------------------------------------------------------+ |
+----------------------------------------------------------------------------+
```

#### Backend unreachable at start

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                            [_][O][X]  |
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                                       |
+----------------------------------------------------------------------------+
| 작품 URL                                                                   |
| +---------------------------------------------------------+ +------------+ |
| | (비활성화됨)                                            | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| 작품 URL을 붙여넣고 Enter 키를 누르면 다운로드 작업이 시작됩니다.          |
+----------------------------------------------------------------------------+
|                                                                            |
|              +----------------------------------------------+              |
|              |        다운로더에 연결할 수 없습니다         |              |
|              |                                              |              |
|              |  시작할 때 백그라운드 서비스가 응답하지      |              |
|              |  않았습니다.                                 |              |
|              |                                              |              |
|              |  [ IPC_UNAVAILABLE · backend not responding ]|              |
|              |                                              |              |
|              |                [ 다시 연결 ]                 |              |
|              +----------------------------------------------+              |
|                                                                            |
+----------------------------------------------------------------------------+
```

---

### 9. Backend requests

The Part 1 backend data contract covers job status, **Slide** progress, failure code and English message, and resolved **Article** metadata. Adding the four items below improves the Part 1 experience; each lists an exact fallback so the frontend runs even if the backend ships without it.

1. **Resolved destination folder path on each Download Job (and optional default download root on initial list).**
   - **Why:** Part 1 requires telling the user where the **Slides** were saved, and folder naming rules change in Issue #9, so the UI must never construct paths client-side.
   - **Fallback without it:** On `completed` rows, display `기본 다운로드 폴더에 저장되었습니다.` (`completed.savedFallback`). On the empty screen, omit `empty.saveRootHint`.
2. **Stable job identifier, numeric `articleId` (or submitted URL), and deterministic newest-first ordering from job creation.**
   - **Why:** Unresolved `queued`, `resolving`, and early `failed` rows need an identifiable label before **Article** metadata loads, and React needs a stable list key across snapshot updates.
   - **Fallback without it:** Keep a transient client-side correlation between the last submitted URL and a newly added row when submit returns; display `대기 중인 작품`, `확인 중인 작품`, or `확인되지 않은 작품` when neither ID nor URL is present, and render rows in the snapshot's native array order.
3. **Monotonic snapshot `revision` on list responses, submit responses, and snapshot events.**
   - **Why:** Prevents a slower `submit` command response from overwriting a fresher snapshot event emitted concurrently.
   - **Fallback without it:** Track a local counter incremented on every snapshot event; if an event arrives while `submit` is pending, discard the `submit` response payload and keep the event's snapshot.
4. **Stable error code alongside the English message on submit rejections (matching failed jobs) and a shared error-code table.**
   - **Why:** The backend reports errors as a stable code plus an English message; having the same structured pair on submit rejections lets the UI map every rejection to its Korean copy in Section 7 instead of falling back to the generic Korean error.
   - **Fallback without it:** Display `알 수 없는 오류로 URL을 추가하지 못했습니다.` (`error.submit.unknown`) as the primary Korean message and show the backend's English string as secondary technical detail.

---

### 10. Observable behavior checklist (for Seam 2 tests)

Turn each item into an automated test driving `<App />` against an in-memory stateful `BackendAdapter`.

#### Startup and empty state
- [ ] Shows `다운로드 작업을 불러오는 중...` and disables `#article-url-input` and `다운로드` while the initial list command is pending.
- [ ] On initial list failure, renders `다운로더에 연결할 수 없습니다`, shows the backend error code and English message only as secondary technical detail (`lang="en"`), focuses `다시 연결`, and keeps `#article-url-input` disabled.
- [ ] Clicking `다시 연결` disables the button (`연결 중...`), re-invokes the list command, and on success transitions to the empty or populated state and moves focus to `#article-url-input`.
- [ ] When initial load returns zero jobs, displays `다운로드 작업이 없습니다` and focuses `#article-url-input`.

#### Submission flow
- [ ] `다운로드` button stays disabled when `#article-url-input` is empty or contains only whitespace; pressing `Enter` makes zero submit calls.
- [ ] Any non-empty trimmed string (including local test server URLs such as `http://127.0.0.1:8080/articles/1`) is passed trimmed to the backend submit command without client-side hostname rejection.
- [ ] Submitting by clicking `다운로드` or pressing `Enter` keeps the input `readOnly`, changes the button to `추가 중...`, disables duplicate submissions while pending, and sets `aria-busy="true"` on the form.
- [ ] On submit success, clears `#article-url-input`, preserves focus in `#article-url-input`, displays the new **Download Job** at the top of the list, scrolls the queue region to the top, and announces `다운로드 작업이 추가되었습니다.` in the polite live region.
- [ ] On submit rejection, keeps the typed text and focus in `#article-url-input`, sets `aria-invalid="true"`, renders the mapped Korean error (or `알 수 없는 오류로 URL을 추가하지 못했습니다.` for an unknown code) as the primary `role="alert"` message with the English backend message only as secondary technical detail, ignores unrelated snapshot events, and clears the error on `onChange` or `Escape`.
- [ ] Pasting text into `#article-url-input` does not trigger submission automatically.
- [ ] Pressing `Ctrl+L` focuses `#article-url-input` and selects its text when the input is enabled.

#### Download Job states and progress
- [ ] Renders `대기 중`, `확인 중`, `다운로드 중`, `완료`, and `실패` badges and updates rows live when snapshot events arrive.
- [ ] While `resolving` or `downloading` with unknown total, renders an indeterminate `role="progressbar"` with no `aria-valuenow` and displays `작품 확인 중...`, `다운로드 시작 중...`, or `이미지 {completed}장 다운로드됨` (never `0 / 0`, `0%`, or `NaN%`).
- [ ] While `downloading` with known total, renders a determinate `role="progressbar"` with `aria-valuenow` and `aria-valuemax`, computes percentage with `Math.floor` (so `99 / 100` shows `99%`), and displays `이미지 {completed} / {total} · {percent}%`.
- [ ] On `completed`, removes the progress bar, displays `이미지 {count}장`, and shows either `저장 위치:` with the unmodified selectable folder path or `기본 다운로드 폴더에 저장되었습니다.` when the backend omits the path.
- [ ] On `failed`, renders the mapped Korean error message (or `알 수 없는 오류로 다운로드에 실패했습니다.` for an unknown code), partial progress (`이미지 {total}장 중 {completed}장 저장 후 중단됨`) when `completed > 0`, and the backend code plus English message only as secondary technical detail, with no Retry or Remove buttons.

#### Content edge cases and accessibility
- [ ] Renders site-provided `title`, `artists`, and `groups` verbatim without translation; joins up to 2 artists with `, `, formats more than 2 as `{first}, {second} 외 {remaining}명`, falls back to `groups` when `artists` is empty, and shows `작가 미상` when both are empty.
- [ ] Maps known BCP 47 codes (`ja` to `일본어`, `ko` to `한국어`, `en` to `영어`, `zh` to `중국어`, and other valid BCP 47 codes via `Intl.DisplayNames(["ko"])`), and displays `알 수 없음` with `title="알 수 없는 언어 코드: <raw>"` when a raw unrecognized value is supplied.
- [ ] Applies `word-break: keep-all` to Korean UI text and Korean titles, sets `lang` on the title element for valid BCP 47 codes (switching Japanese and Chinese titles to `Yu Gothic UI` / `Microsoft YaHei UI` / `Microsoft JhengHei UI`), and exposes the complete untruncated title in the `title` attribute.
- [ ] Rapid `4` to `10 Hz` progress snapshots update visible numbers immediately without emitting per-tick screen-reader announcements, announcing only on submit, throttled milestones (`25%`, `50%`, `75%` with `>= 10s` spacing or `>= 15s` when unknown), completion, and failure (never reading English technical error details in live announcements).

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
| **Header status badges** | #5, #20 | Right-aligned flex group inside the fixed `44px` Header bar: `보안 인증` (**Clearance Session**) badge, Clipboard Watch ON/OFF toggle (`클립보드 감지`), and `설정` button. | Keep the right side of the Header bar as an open flex slot; do not center the `<h1>` title. |
| **Queue-level banners** | #8 | Dedicated non-scrolling banner stack directly between the Input bar and the Main queue region (shows `보안 인증 필요` and `네트워크 차단됨` holds). | Keep Input bar and Main queue region as separate flex siblings so banners insert cleanly between them without overlapping rows. |
| **Status tabs and search** | #14, #12 | Replaces the `32px` queue header strip directly above the **Download Job** card container: status filter tabs (`전체`, `진행 / 대기`, `완료`, `실패`) on the left, local search input and `완료 항목 비우기` (preserving `완료 기록`) on the right. | Keep the queue header strip as its own container outside the `<ul role="list">` card. |
| **Row actions (and thumbnails)** | #7, #14 | Compact horizontal icon-button slot at the right end of Row 1 beside the status badge (`폴더 열기`, `URL 복사`, `일시정지`/`재개`, `재시도`/`처음부터 다시`, `취소`, `작업 제거`). A `48 x 68px` local cover thumbnail inserts on the far left of the row flex container in Issue #14. | Structure each `<li>` as a horizontal flex container wrapping the 3-line text column (`flex: 1; min-width: 0`) so left thumbnails and right action buttons attach without rewriting row internals. |
| **Settings** | #4, #9, #10, #11, #15, #19 | Opened from the far-right Header bar `설정` button as a modal dialog above the main window (hosts `저장 형식`, `메타데이터 파일`, naming templates, proxy, concurrency, and `완료 기록 초기화`). | Never add a sidebar or left navigation rail; keep the single-window queue layout intact. |
| **Listing selection window** | #16, #17, #18 | Triggered automatically when a **Listing** (`목록`) URL is submitted in the top Input bar (or dropped onto the window in #13); opens as a large modal dialog (`목록 선택`) centered over the main window displaying `선택 항목` entries (the same modal layer hosts the #12 duplicate `건너뛰기` / `강제 재다운로드` dialog). | Keep submission routing in the backend adapter response so a single submit action can later open a modal without changing the input bar structure. |
