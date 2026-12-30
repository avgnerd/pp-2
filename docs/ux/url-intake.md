# URL intake and drag-and-drop UX specification

- **Target ticket:** Issue #13 (Messy text extraction, viewer URLs and browser drag-and-drop)
- **Parent spec:** Issue #1
- **Shared baseline:** [main-window.md](./main-window.md) — inherit its window chrome, typography, spacing, radius, motion, CJK rules, color tokens, and approved Korean glossary table without duplicating them here. Coordinates with [settings.md](./settings.md) for modal interaction and the shared live region.
- **Platform:** Windows 10 and Windows 11 desktop (Tauri v2 with `dragDropEnabled: false`, React, TypeScript, Tailwind CSS)
- **화면 문구 규칙:** 한국어(`<html lang="ko">`)를 쓴다. 상태와 결과 설명은 `합니다체`(`-습니다`, `-입니다`)로 쓰고, 사용자가 할 일을 안내할 때는 `~해 주세요`를 쓴다. `~할 수 있습니다`는 실제 가능 여부나 선택 사항을 말할 때만 쓴다. 그 밖의 `해요체`(`-해요`, `-하세요`)와 `-하십시오`는 쓰지 않는다. 버튼·제목·상태는 짧은 명사형으로 쓰고, 치환 값 뒤에는 받침에 따라 달라지는 조사(`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`)를 붙이지 않는다. 오류 문구는 원인을 확신할 수 없으면 단정하지 않으며, 엔진 오류 문구와 오류 코드는 영어 그대로 둔다.
- **Domain vocabulary:** Uses `GLOSSARY.md` terms in English here and the approved Korean display terms on screen (`작품` for **Article**, `목록` for **Listing**, `다운로드 작업` for **Download Job**, `이미지` for **Slide**). Never refer to the **Download Job** queue as `목록`.

---

## 1. Multi-line input bar

Issue #13 replaces the single-line `<input id="article-url-input">` from [main-window.md](./main-window.md#2-submit-interaction) with an auto-growing `<textarea>` inside the same Input bar region, while keeping single-URL pasting just as fast.

### Structure and auto-grow height

- **Element:** `<textarea id="article-url-input" rows={1} spellCheck={false} autoComplete="off" autoCapitalize="off" />` inside `<form noValidate>`. Keep `id="article-url-input"` unchanged.
- **Row layout:** Horizontal flex (`gap: 8px`, `align-items: flex-end`). When empty or 1 line tall, the `<textarea>` (`height: 36px`) aligns flush with the `다운로드` button (`height: 36px`, `min-width: 108px`, `white-space: nowrap`), looking identical to Issue #3. As text wraps or spans multiple lines, the `다운로드` button stays anchored to the bottom-right corner.
- **Padding and sizing:**
  - `padding: 7px 11px` with `line-height: 20px` and `1px solid var(--border-control)` yields an exact `36px` single-line height (`7 + 20 + 7 + 2`).
  - When `aria-invalid="true"` (`2px solid var(--status-failed-border)`), use `padding: 6px 10px` so the box height never jumps.
  - Set `resize: none`, `min-width: 0`, `flex: 1`.
- **Auto-grow bounds (safe at `560 x 440`):**
  - Minimum height: **`36px`** (`1` line).
  - Maximum height: **`116px`** (`5` lines: `5 × 20px + 14px padding + 2px border`).
  - Recalculate height on every value change and viewport resize (`height: auto`, then clamp `scrollHeight` to `[36, 116]`).
  - Beyond `5` lines, cap height at `116px` and switch to `overflow-y: auto` so internal scrolling activates while keeping at least `~212px` for the Main queue region at the `440px` minimum window height.
- **No client-side URL validation:** Remove `invalid_article_url` and any client-side URL checks. Trim whitespace only to decide emptiness: when `typed.trim() === ""`, disable `다운로드` and treat `Enter` / `Ctrl+Enter` as a no-op with zero backend calls. Send the raw untrimmed or trimmed non-empty text (trimmed is fine; internal newlines must be preserved) directly to `submit_text({ input })`.
- **No auto-submit on paste:** Pasting a single URL or a multi-line chat message inserts text and grows the `<textarea>` (up to `5` lines) without submitting automatically.

### Keyboard behavior and Korean IME composition

| Key | Condition | Exact behavior |
| --- | --- | --- |
| `Enter` | Without `Shift`, `Alt`, `Meta`; **not IME composing** | `preventDefault()` and submit if `typed.trim()` is non-empty and not pending. Keeps `Ctrl+V` → `Enter` single-URL intake one keystroke fast (and submits a pasted multi-line message immediately). |
| `Shift+Enter` | **Not IME composing** | Native newline (`\n`) at caret; grows `<textarea>` up to `116px`. Does not submit. |
| `Ctrl+Enter` | Without `Alt`, `Meta`; **not IME composing** | `preventDefault()` and submit (same as `Enter`), matching standard Windows multi-line submission habits. |
| `Escape` | Inside `#article-url-input`; **not IME composing** | Dismiss any visible submission summary or error banner and remove `aria-invalid`, without clearing typed text. |
| `Ctrl+L` | Anywhere in main window when `ready` and Settings modal is closed | Focus `#article-url-input` and select all text (`select()`). |

**Korean IME composition guard (required on Windows WebView2):**
- On Microsoft Korean IME (2-벌식), pressing `Enter` while a Hangul syllable is composing fires `keydown` while composition is still active.
- Every `Enter`, `Ctrl+Enter`, and `Escape` handler MUST return early whenever:
  `event.nativeEvent.isComposing || event.key === 'Process' || event.keyCode === 229`
- Optionally mirror `onCompositionStart` / `onCompositionEnd` in a ref as defense-in-depth so a late `keydown` on composition commit never submits prematurely.

### Concurrency behavior (at most 2 active jobs)

- The engine runs at most **2** **Download Jobs** concurrently (`확인 중` / `다운로드 중`); any additional enqueued jobs wait in `대기 중` (`queued`).
- When a multi-URL submission adds several jobs at once (for example, `5` **Articles**), all added jobs appear immediately at the top of the queue (newest first), with up to `2` active and the rest displaying the existing `대기 중` badge and `작품 정보 확인 대기 중` row copy from [main-window.md](./main-window.md#3-window-states-and-download-job-row-states).
- The queue header continues to aggregate `queued`, `resolving`, and `downloading` under `진행 중 {count}건`. Do not add a concurrency badge or limit banner in Issue #13.

---

> **Issue #12 확장 ([redownload.md](./redownload.md), 확정(#12, 2026-12-28)):** 제출한 **Article** 중 **Completed History**에 이미 있는 항목(`alreadyDownloaded`)이 있으면 새 **Article**은 즉시 추가하고 중복 확인 모달을 연다. `건너뛰기`·`다시 받기` 선택 뒤의 최종 요약 규칙(다시 받는 작품은 추가한 작품으로 합산)과 모달 열림 중 드롭 차단 규칙은 [redownload.md 1절](./redownload.md#1-중복-확인-대화상자)을 따른다.
>
> **Issue #16 확장 ([listing.md](./listing.md), 확정(#16, 2026-12-30)):** 제출에 **Listing** URL(`listings`)이 1개 이상 포함되면 더 이상 `목록 URL N개는 아직 지원하지 않습니다.`로 끝내지 않고, 새 **Article** 즉시 추가와 #12 중복 확인을 마친 뒤 **Listing** 선택 창을 하나씩 차례로 연다. 이에 따라 아래 `목록 URL {L}개는 아직 지원하지 않습니다.` 문구 4종(`intake.summary.listingsOnly`, `addedAndListings`, `dupAndListings`, `all`)은 제거하고, 통합 최종 요약(`intake.summary.listingNoneAdded` 추가)·입력란 즉시 비우기 규칙(`added + duplicates + alreadyDownloaded + listings > 0`이면 비움)·`input.label`/`input.helper`/`empty.body`/`drop.validBody`/`intake.summary.none` 문구 갱신은 [listing.md 7·9절](./listing.md#7-닫기추가-뒤-결과-문구와-입력란-비우기)을 따른다.

## 2. Submission summary, outcomes, and input retention

`submit_text({ input })` returns `SubmissionResult { snapshot, added, duplicates, listings }`. Let:
- `A = added.length`
- `D = duplicates.length`
- `L = listings.length`

Three empty lists (`A = 0, D = 0, L = 0`) are a **normal result**, not an error. The backend emits at most one `duplicates` entry per `articleId` (`already_active` takes precedence over `repeated_in_submission`), and any repeated **Article** that is not already active is also present in `added`; therefore, whenever `A = 0` and `D > 0`, every duplicate is `already_active`.

### Exact Korean sentence for every combination

Every sentence uses formal polite `합니다체`, approved Glossary terms (`작품`, `목록`), and batchim-invariant counters (`건`, `개`):

| Case `(A, D, L)` | Exact Korean sentence | Visual tone | Typed input (`#article-url-input`) | Queue scroll |
| --- | --- | --- | --- | --- |
| **`0, 0, 0`** *(none found)* | `추가할 수 있는 작품 URL을 찾지 못했습니다.` | Warning (`--status-warn-*`) | **Keep** text (normal result; **no** `aria-invalid`) | Unchanged |
| **`A > 0, 0, 0`** *(added only)* | `작품 {A}건을 추가했습니다.` | Done (`--status-done-*`) | **Clear** to `""` (collapse to 1 line) | Scroll to `0` |
| **`0, D > 0, 0`** *(duplicates only)* | `이미 대기·진행·일시정지 중인 작품 {D}건은 중복으로 건너뛰었습니다.` | Neutral (`--status-queued-*`) | **Clear** to `""` (collapse to 1 line) | Unchanged |
| **`0, 0, L > 0`** *(unsupported listings only)* | `목록 URL {L}개는 아직 지원하지 않습니다.` | Warning (`--status-warn-*`) | **Keep** text (**no** `aria-invalid`) | Unchanged |
| **`A > 0, D > 0, 0`** *(added + duplicates)* | `작품 {A}건을 추가했습니다. 중복 {D}건은 건너뛰었습니다.` | Done (`--status-done-*`) | **Clear** to `""` (collapse to 1 line) | Scroll to `0` |
| **`A > 0, 0, L > 0`** *(added + listings)* | `작품 {A}건을 추가했습니다. 목록 URL {L}개는 아직 지원하지 않습니다.` | Warning (`--status-warn-*`) | **Clear** to `""` (collapse to 1 line) | Scroll to `0` |
| **`0, D > 0, L > 0`** *(duplicates + listings)* | `중복 {D}건은 건너뛰었습니다. 목록 URL {L}개는 아직 지원하지 않습니다.` | Warning (`--status-warn-*`) | **Keep** text (**no** `aria-invalid`) | Unchanged |
| **`A > 0, D > 0, L > 0`** *(all three)* | `작품 {A}건을 추가했습니다. 중복 {D}건은 건너뛰었고, 목록 URL {L}개는 아직 지원하지 않습니다.` | Warning (`--status-warn-*`) | **Clear** to `""` (collapse to 1 line) | Scroll to `0` |

**Input retention rule for drag-and-drop submissions:** When a submission originated from a **window drop** rather than `#article-url-input`, **never modify or clear** any draft text currently sitting in `#article-url-input`. Apply the exact same summary text, tone, snapshot revision gating, and queue scroll (`scrollTop = 0` only when `A > 0`).

### Backend or IPC failure (only when `submit_text` rejects)

Because `invalid_article_url` no longer exists, `submit_text` rejects only on backend failure (`EngineError` such as `storage_error` or `internal_error`) or frontend IPC failure (`error.ipc.unavailable`):

- Render the inline error block in the same slot beneath the `<textarea>` (`role="alert"` on the Korean message `<p id="article-url-error">` only; secondary English `{code} · {message}` or raw IPC detail outside the alert in `text-tech`, `lang="en"`).
- If the failure came from `#article-url-input`: keep the typed text and focus in `#article-url-input`, and set `aria-invalid="true"`.
- If the failure came from a window drop: leave `#article-url-input`'s draft untouched and do **not** set `aria-invalid="true"` on `#article-url-input`.

### Summary placement, layout, and lifetime

- **Where it appears:** Inside the Input bar directly beneath the `<textarea>` + `다운로드` row, occupying the exact inline slot normally held by `#article-url-help` (replacing the helper caption while active, keeping zero floating toasts over the queue at `560 x 440`).
- **Layout:** Compact horizontal strip (`id="article-url-summary"`, `margin-top: 6px`, `padding: 6px 10px`, `--radius-sm`, `display: flex`, `align-items: center`, `justify-content: space-between`, `gap: 8px`, `text-meta`, weight `500`) with a subtle `×` dismiss icon button (`type="button"`, `width: 24px`, `height: 24px`, `aria-label="결과 닫기"`, `title="결과 닫기"`).
  - Do **not** place `role="status"` or `role="alert"` on `#article-url-summary` (spoken output routes through the single shared polite live region in Section 4 so `getByRole('status')` stays unique).
  - Link `#article-url-input` via `aria-describedby="article-url-summary"` while a summary is visible (`aria-describedby="article-url-error"` on error; `aria-describedby="article-url-help"` when idle).
- **How long it stays (no auto-dismiss timer):**
  - Persists until the user acts so users switching back from Chrome or Edge after a drop—or reading a partial warning—never miss it, and WCAG 2.2.1 (Timing Adjustable) is satisfied by design.
  - Dismissed automatically when:
    1. The user edits `#article-url-input` (`onChange`),
    2. The user presses `Escape` inside `#article-url-input` (when not IME composing),
    3. The user clicks the `×` (`결과 닫기`) button (which returns focus to `#article-url-input`), or
    4. A new submission begins (clears the stale summary while `pending`, then displays the new result).
  - Unrelated background `EngineSnapshot` events never dismiss the summary or error.

---

## 3. Window drag-and-drop target

Tauri sets `dragDropEnabled: false` on the main window so standard HTML5 drag events from Chrome, Edge, and other desktop apps reach the webview directly.

### Drop area and navigation safety

- **Target area:** The **entire main window** (`100%` of viewport inside the root app container) acts as the drop target whenever `phase === "ready"`, the Settings modal is closed, and no submission is pending. External drops onto `#article-url-input` or onto the queue trigger the same window-level `submit_text` intake path (do not let browser default drop splice an external link into `#article-url-input` without submitting).
- **Prevent WebView2 navigation (with internal-textarea exemption):**
  - Track `dragstart` / `dragend` originating inside the app window (`isInternalDrag`).
  - **Exempt drags that started inside the window and end on `#article-url-input`:** Do **not** call `event.preventDefault()` on `dragover` or `drop` and do **not** show the drop overlay when `isInternalDrag` is true and the event target is `#article-url-input`, so standard Windows drag-to-move of selected text within the `<textarea>` works normally.
  - For **all other drags** (external drags anywhere in the window, including over `#article-url-input`, and internal drags over anything outside `#article-url-input`), call `event.preventDefault()` on window-level `dragover` and `drop`—even when blocked (`booting`, `startup_error`, Settings open, submission pending, or unsupported files)—as a safety net so WebView2 never navigates away to a dropped link or opens a dropped local file.
- **Flicker-free hover tracking:** Count nested `dragenter` (`+1`) and `dragleave` (`-1`) events and reset the counter to `0` on `drop`, `dragend`, and `window.blur` so the overlay can never get stuck on screen. Set `pointer-events: none` on the overlay element so it never triggers spurious `dragleave` events.

### Visual overlay while dragging over the window

Shown only when `dragDepth > 0`, `phase === "ready"`, Settings is closed, `!pending`, and `!isInternalDrag`:

| Dragged `dataTransfer.types` | `dropEffect` | Overlay visuals | Centered `--bg-card` copy |
| --- | --- | --- | --- |
| Contains `text/uri-list` or `text/plain` *(browser link, address bar URL, selected text, or linked image)* | `"copy"` | Full-window scrim (`--drop-scrim`) + `2px dashed var(--accent)` inset border (`inset: 8px`, `--radius-lg`) + centered opaque `--bg-card` box (`border: 1px solid var(--border-subtle)`, `--radius-lg`, `padding: 20px 24px`, `max-width: 380px`, `text-align: center`). | Heading (`text-row-title`, `--text-primary`): `여기에 놓아 다운로드 작업 추가`<br>Subtext (`text-meta`, `--text-secondary`): `브라우저 링크나 텍스트에서 작품 URL을 자동으로 추출합니다.` |
| Contains `Files` and **neither** `text/uri-list` nor `text/plain` *(local files or raw non-linked images)* | `"none"` | Full-window scrim (`--drop-scrim`) + `2px dashed var(--status-failed-border)` inset border + centered opaque `--bg-card` box. | Heading (`text-row-title`, `--status-failed-text`): `파일이나 이미지는 지원하지 않습니다`<br>Subtext (`text-meta`, `--text-secondary`): `브라우저에서 링크나 텍스트를 끌어다 놓아 주세요.` |
| Any other empty/unknown drag types | `"none"` | No overlay shown. | — |

Mark the overlay `aria-hidden="true"` so dragging with a pointer never interrupts screen readers.

### Extracting payload and edge-case drop handling

When `dropEffect` is `"none"` at release, the browser treats it as a failed drop and fires `dragleave` instead of `drop`. Keep `event.preventDefault()` on window `drop` as a silent navigation safety net for all blocked states, without showing post-drop notices for states that already refused the drag during `dragover`.

1. **Drag while Settings modal is open:**
   - Do **not** show the drop overlay, do **not** call `submit_text`, do **not** close Settings. Set `dropEffect = "none"` on `dragover` and call `preventDefault()` on `drop` as a safety net.
2. **Drag while `booting` or `startup_error` (`phase !== "ready"`):**
   - Do **not** show the drop overlay or call `submit_text`. Set `dropEffect = "none"` on `dragover` and call `preventDefault()` on `drop`.
3. **Drag while a submission is already running (`pending === true`):**
   - Do **not** show the drop overlay and set `dropEffect = "none"` during `dragover`. Do **not** cancel or overlap the in-flight `submit_text`; call `preventDefault()` on `drop` silently without UI.
4. **Local files or raw non-linked images (`dataTransfer.types` has `"Files"` and neither `"text/uri-list"` nor `"text/plain"`):**
   - `dragover` 중 `dropEffect = "none"`을 설정하고 미지원 파일 오버레이(`파일이나 이미지는 지원하지 않습니다` / `브라우저에서 링크나 텍스트를 끌어다 놓아 주세요.`)를 표시한다. `dropEffect`가 `"none"`이므로 놓았을 때 `dragleave`로 드래그가 취소되며 `submit_text`를 호출하지 않는다(`drop`에서는 UI 없이 조용한 안전장치로 `preventDefault()`를 유지한다).
5. **Payload extraction on an accepted drop (`dropEffect === "copy"`):**
   - Read `plain = dataTransfer.getData("text/plain").trim()`.
   - Read `uriList = dataTransfer.getData("text/uri-list")`, split on `\r?\n`, trim each line, and keep non-empty lines not starting with `#` (RFC 2483 comments).
   - Build `extracted`:
     - If `plain` is empty → `uriList.join("\n")`.
     - If `uriList` is empty → `plain`.
     - If both are non-empty → split `plain` into whitespace-separated tokens (`plainTokens = new Set(plain.split(/\s+/))`) and append only those `uriList` lines where `!plainTokens.has(line)` (joined by `"\n"`). **Why:** Chrome and Edge populate both `text/uri-list` and `text/plain` with the exact same URL on a link drag; comparing against whitespace-separated tokens avoids sending a duplicate URL while still preserving short links such as `.../articles/12` even when `plain` also contains `.../articles/123` (which naive substring matching would mistakenly drop).
6. **Linked images dragged from Chrome/Edge (`dataTransfer.files.length > 0` AND `extracted !== ""`):**
   - Pass `extracted` to `submit_text({ input: extracted })`. If the link is a valid **Article** URL, it adds cleanly; if it is only an image `src` URL with no valid `hentaipaw.com` URL, `submit_text` returns three empty lists and displays `추가할 수 있는 작품 URL을 찾지 못했습니다.`.
7. **Empty accepted drop (`extracted === ""`):**
   - An accepted drag (`text/plain` or `text/uri-list` present in `types`) can still resolve to empty or whitespace-only text on `drop`. Do **not** call `submit_text`; show the inline warning summary (`--status-warn-*`) and emit the polite live announcement: `끌어다 놓은 항목에 텍스트나 URL이 없습니다.`
8. **Valid text/link drop (`extracted !== ""`):**
   - Run the exact same `submit_text({ input: extracted })` pending/settlement flow as `#article-url-input`, leaving any existing text inside `#article-url-input` untouched.

---

## 4. Accessibility, keyboard path, and shared live region

### Full keyboard and screen-reader parity

Drag-and-drop is strictly an optional pointer shortcut; every intake capability is available via keyboard and screen reader through `#article-url-input`:

- `Ctrl+L` focuses and selects `#article-url-input` from anywhere in the main window (when Settings is closed).
- `Ctrl+V` pastes a single URL or multi-line chat message; `Shift+Enter` inserts manual line breaks.
- `Enter`, `Ctrl+Enter`, or `Tab` → `다운로드` invokes `submit_text({ input })`.
- `Escape` dismisses the summary or error banner without clearing typed text.
- **메인 창 `Tab` 순서:** 전체 순서는 [main-window.md 5절](./main-window.md#5-accessibility-wcag-21-aa)을 따른다. URL 입력 영역 안에서는 `#article-url-input`(앱 준비 완료 시 초기 초점 유지) → `다운로드`(비활성일 때 건너뜀) → `결과 닫기`(`×`, 요약이 보일 때만) 순으로 이동한다.

### Sharing the single polite live region without talking over job updates

Use the **one** visually hidden polite live region (`<div role="status" aria-live="polite" aria-atomic="true" class="sr-only">`) shared with [main-window.md](./main-window.md#5-accessibility-wcag-21-aa) and [settings.md](./settings.md#4-accessibility-focus-keyboard-and-live-announcements):

1. **Submission summary replaces `sr.jobAdded`:** Whenever `submit_text` resolves—whether from `#article-url-input` or from a window drop—emit the exact Korean summary sentence from Section 2 (such as `작품 2건을 추가했습니다.` or `작품 1건을 추가했습니다. 목록 URL 1개는 아직 지원하지 않습니다.`) into `unspoken` **before** applying `result.snapshot`. If any job in that same snapshot also ended (`completed` or `failed`), both strings join with `' '` in one atomic announcement so neither overwrites the other.
2. **Empty-drop notice:** When an accepted drop yields no text (`drop.notice.empty`), emit its Korean sentence through the same polite live region.
3. **3-second progress quiet window:** Whenever a submission summary or empty-drop notice is emitted, record `lastUserAnnouncementAt = now`. Suppress routine throttled **Download Job** progress announcements (`25%`/`50%`/`75%` and 15-second unknown-total ticks) for `3000ms` afterward so background progress chatter never talks over a fresh submission summary. Terminal `completed` and `failed` announcements are never suppressed.
4. **Errors:** Backend/IPC failures from `submit_text` use `role="alert"` on `#article-url-error` (Korean message only; English detail outside alert).

### Light, dark, forced colors, and reduced motion

- **Light & dark tokens:** Reuse `--status-done-*`, `--status-warn-*`, `--status-queued-*`, `--status-failed-*`, `--bg-card`, and `--accent` from [main-window.md Section 6](./main-window.md#6-visual-direction-and-design-tokens) and `--status-warn-border` from [settings.md Section 5](./settings.md#5-visual-tokens-delta-from-main-windowmd). Add one overlay scrim token:

| CSS custom property | Light value | Dark value | Verified WCAG contrast ratios (Light / Dark) | Role |
| --- | --- | --- | --- | --- |
| `--drop-scrim` | `rgba(243, 244, 246, 0.88)` | `rgba(24, 26, 31, 0.88)` | Translucent backdrop behind opaque `--bg-card` callout (`--text-primary` on `--bg-card`: `17.74:1` / `14.29:1`); `--accent` dashed border on `--bg-window`: `5.73:1` / `6.85:1`; `--status-failed-border` on `--bg-window`: `4.39:1` / `6.29:1` | Full-window drag-and-drop overlay |

- **Windows Forced Colors (`@media (forced-colors: active)`):**
  - `#article-url-input` (`<textarea>`) keeps `1px solid ButtonText` (`2px solid ButtonText` when `aria-invalid="true"`).
  - `#article-url-summary` keeps `1px solid CanvasText` and `background: Canvas; color: CanvasText` (non-color distinction is carried by the explicit Korean wording).
  - Drop overlay uses `background: Canvas`, `2px dashed Highlight` border for accepted drops (`2px dashed CanvasText` for unsupported file drops), and `1px solid CanvasText` around the centered callout card.
- **Reduced motion (`@media (prefers-reduced-motion: reduce)`):**
  - Drop overlay appears and disappears instantaneously (`--duration-fast: 0ms`); textarea height resizes without CSS transition; `추가 중...` spinner stays static.

---

## 5. Centralized interface wording table

Update and add these stable keys in `src/text.ts`. **Remove** `invalid_article_url` and `sr.jobAdded` from `src/text.ts`. *(Issue #16 확정: `intake.summary.listingsOnly`·`addedAndListings`·`dupAndListings`·`all` 4개 키 제거와 `input.sectionAriaLabel`·`input.label`·`input.helper`·`empty.body`·`drop.validBody`·`intake.summary.none` 갱신, `intake.summary.listingNoneAdded` 추가는 [listing.md 9절](./listing.md#9-문구-표-확정16-2026-12-30) 참조.)*

| Key | Korean text | English gloss |
| --- | --- | --- |
| `input.helper` *(updated)* | `작품 URL이나 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나, 링크를 창에 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)` | Helper caption below `<textarea>` when idle |
| `empty.body` *(Issue #11에서 갱신)* | `위 입력란에 작품 URL이나 글을 붙여넣고 '다운로드'를 누르거나, 브라우저 링크를 창에 끌어다 놓으면 이미지가 저장됩니다.` | Empty state card body |
| `intake.dismissAria` | `결과 닫기` | Accessible label and tooltip for summary `×` button |
| `intake.summary.none` | `추가할 수 있는 작품 URL을 찾지 못했습니다.` | `A = 0, D = 0, L = 0` |
| `intake.summary.added` | `작품 {added}건을 추가했습니다.` | `A > 0, D = 0, L = 0` |
| `intake.summary.dupOnly` | `이미 대기·진행·일시정지 중인 작품 {duplicates}건은 중복으로 건너뛰었습니다.` | `A = 0, D > 0, L = 0` |
| `intake.summary.listingsOnly` | `목록 URL {listings}개는 아직 지원하지 않습니다.` | `A = 0, D = 0, L > 0` |
| `intake.summary.addedAndDup` | `작품 {added}건을 추가했습니다. 중복 {duplicates}건은 건너뛰었습니다.` | `A > 0, D > 0, L = 0` |
| `intake.summary.addedAndListings` | `작품 {added}건을 추가했습니다. 목록 URL {listings}개는 아직 지원하지 않습니다.` | `A > 0, D = 0, L > 0` |
| `intake.summary.dupAndListings` | `중복 {duplicates}건은 건너뛰었습니다. 목록 URL {listings}개는 아직 지원하지 않습니다.` | `A = 0, D > 0, L > 0` |
| `intake.summary.all` | `작품 {added}건을 추가했습니다. 중복 {duplicates}건은 건너뛰었고, 목록 URL {listings}개는 아직 지원하지 않습니다.` | `A > 0, D > 0, L > 0` |
| `drop.validTitle` | `여기에 놓아 다운로드 작업 추가` | Drag overlay heading for links/text |
| `drop.validBody` | `브라우저 링크나 텍스트에서 작품 URL을 자동으로 추출합니다.` | Drag overlay subtext for links/text |
| `drop.unsupportedTitle` | `파일이나 이미지는 지원하지 않습니다` | Drag overlay heading for file/image-only drag |
| `drop.unsupportedBody` | `브라우저에서 링크나 텍스트를 끌어다 놓아 주세요.` | Drag overlay subtext for file/image-only drag |
| `drop.notice.empty` | `끌어다 놓은 항목에 텍스트나 URL이 없습니다.` | Inline notice + polite announcement on empty accepted drop |

*(Backend `EngineError` rejection on `submit_text` reuses `errorTexts` + `error.submit.unknown`, and IPC failure reuses `error.ipc.unavailable`.)*

---

## 6. Wireframes

### Multi-line pasted chat message (grown to 4 lines, before submit)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                              [ 설정 ] |
+----------------------------------------------------------------------------+
| 작품 URL                                                                   |
| +---------------------------------------------------------+                |
| | 이거 두 개 추천합니다                                   |                |
| | https://hentaipaw.com/articles/123456                   |                |
| | https://hentaipaw.com/viewer?articleId=987654&page=1    | +------------+ |
| | https://hentaipaw.com/artists/example                   | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| 작품 URL이나 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나, 링크를 창에    |
| 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)                            |
+----------------------------------------------------------------------------+
```

### After submission (mixed outcome: added + duplicate + unsupported listing, max 2 active jobs)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                              [ 설정 ] |
+----------------------------------------------------------------------------+
| 작품 URL                                                                   |
| +---------------------------------------------------------+ +------------+ |
| | https://hentaipaw.com/articles/123456                   | |  다운로드  | |
| +---------------------------------------------------------+ +------------+ |
| [ 작품 3건을 추가했습니다. 중복 1건은 건너뛰었고, 목록 URL 1개는      [X] ] |
| [ 아직 지원하지 않습니다.                                                ] |
+----------------------------------------------------------------------------+
| 다운로드 작업  3                                             진행 중 3건   |
| +------------------------------------------------------------------------+ |
| | 작품 #987656                                               [ 대기 중 ] | |
| | 작품 정보 확인 대기 중                                                 | |
| | [....................................................]         대기 중 | |
| +------------------------------------------------------------------------+ |
| | 작품 #987654                                               [ 확인 중 ] | |
| | 작품 정보와 이미지 구성을 확인하는 중...                               | |
| | [========............................................]  작품 확인 중...| |
| +------------------------------------------------------------------------+ |
| | 작품 #123456                                           [ 다운로드 중 ] | |
| | Artist A · [일본어] · #123456                                          | |
| | [############........................................]  이미지 6 / 24  | |
| +------------------------------------------------------------------------+ |
+----------------------------------------------------------------------------+
```

### Active browser link drag-over overlay

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                              [ 설정 ] |
+----------------------------------------------------------------------------+
|  + - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - +   |
|  |                                                                     |   |
|  |                                                                     |   |
|  |             +-----------------------------------------+             |   |
|  |             |     여기에 놓아 다운로드 작업 추가      |             |   |
|  |             |                                         |             |   |
|  |             |  브라우저 링크나 텍스트에서 작품 URL을  |             |   |
|  |             |  자동으로 추출합니다.                   |             |   |
|  |             +-----------------------------------------+             |   |
|  |                                                                     |   |
|  |                                                                     |   |
|  + - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - +   |
+----------------------------------------------------------------------------+
```

---

## 7. Backend contract usage

- Replace `BackendAdapter.submitArticleUrl(input)` with `submitText(input: string): Promise<SubmissionResult>` wrapping `submit_text({ input })`.
- Remove `invalid_article_url` from `ErrorCode` and `errorTexts`.
- `listings[i].kind` (`artist` | `tag` | `parody` | `group` | `character` | `category` | `search` | `rank` | `home`) and `listings[i].url` were summarized as an unsupported count in Issue #13, and in Issue #16 route directly into the **Listing** selection modal ([listing.md](./listing.md), 확정(#16, 2026-12-30)) without changing `submit_text`.
- Gate `result.snapshot` with `revision > lastAppliedRevision`, identical to [main-window.md Section 9](./main-window.md#9-backend-contract-usage).

---

## 8. Observable behavior checklist (for Seam 2 tests)

Turn each item into an automated test driving `<App />` against an in-memory stateful `BackendAdapter`.

### Multi-line input, keyboard, and IME
- [ ] `#article-url-input` is a `<textarea>` starting at 1 line; pasting a single URL and pressing `Enter` submits immediately to `submitText` without extra steps.
- [ ] Pressing `Shift+Enter` inserts a newline without calling `submitText`; pressing `Enter` or `Ctrl+Enter` submits the full multi-line text (preserving internal newlines) to `submitText`.
- [ ] Pressing `Enter`, `Ctrl+Enter`, or `Escape` during Korean IME composition (`isComposing: true` or `keyCode === 229`) neither submits nor dismisses feedback.
- [ ] Empty or whitespace-only text keeps `다운로드` disabled and makes zero `submitText` calls on `Enter` or `Ctrl+Enter`.
- [ ] While `submitText` is pending, `#article-url-input` stays `readOnly`, `다운로드` becomes disabled `추가 중...` with `aria-busy="true"`, and duplicate `Enter`/`Ctrl+Enter`/click submissions are ignored.

### Submission outcomes, wording, and input retention
- [ ] Renders the exact Korean sentence and announces it in the single `role="status"` live region for all 8 `(added, duplicates, listings)` combinations.
- [ ] When `added.length === 0 && duplicates.length === 0 && listings.length === 0`, renders `추가할 수 있는 작품 URL을 찾지 못했습니다.` as a normal summary (not `role="alert"` and not `aria-invalid="true"`), keeps typed text in `#article-url-input`, and does not scroll the queue.
- [ ] Clears `#article-url-input` and when `added.length > 0`, scrolls the queue to `scrollTop = 0` only if at least one added job is visible in the current tab and search ([queue.md section 2](./queue.md#다른-탭을-보거나-검색하는-중에-새-작업을-추가했을-때)); clears `#article-url-input` without scrolling on duplicates-only (`A = 0, D > 0, L = 0`); keeps `#article-url-input` without `aria-invalid` when `A = 0 && L > 0`.
- [ ] Summary persists across unrelated background `EngineSnapshot` updates (no auto-dismiss timer) and clears on typing (`onChange`), `Escape` inside `#article-url-input`, clicking `결과 닫기` (`×`, returning focus to `#article-url-input`), or starting a new submission.
- [ ] On `submitText` backend `EngineError` or IPC rejection, shows `role="alert"` with the Korean message and secondary English detail (`lang="en"`) outside the alert, sets `aria-invalid="true"` only for `#article-url-input` submissions, and keeps `#article-url-input` text intact.
- [ ] When a submission adds more than 2 jobs, all appear newest-first with at most 2 running and the rest shown as `대기 중`.

### Drag-and-drop and live-region coordination
- [ ] Dragging a link or text over the main window sets `dropEffect === "copy"` and displays `여기에 놓아 다운로드 작업 추가`; dropping invokes `submitText` with token-deduplicated `text/uri-list` + `text/plain` (so Chrome/Edge putting the same URL in both types never sends it twice, while a shorter URL such as `.../articles/12` is not dropped when `text/plain` contains `.../articles/123`) and leaves any existing draft text in `#article-url-input` untouched.
- [ ] URL이나 텍스트가 없는 파일·원본 이미지를 끌어올리면 `dropEffect === "none"`을 설정하고 `파일이나 이미지는 지원하지 않습니다`와 `브라우저에서 링크나 텍스트를 끌어다 놓아 주세요.`를 표시하며, `submitText`를 호출하지 않는다(`drop`에서는 조용한 안전장치로 `preventDefault()`를 호출한다).
- [ ] Dropping an accepted drag whose extracted payload is empty makes zero `submitText` calls and shows/announces `끌어다 놓은 항목에 텍스트나 URL이 없습니다.`.
- [ ] Dragging over the window while a submission is pending sets `dropEffect === "none"`, shows no drop overlay, and makes zero second `submitText` calls (with `preventDefault()` on `drop` as a silent safety net).
- [ ] Dragging over the window while Settings is open (or during `booting`/`startup_error`) sets `dropEffect === "none"`, shows no drop overlay, and makes zero `submitText` calls (with `preventDefault()` on `drop` as a silent safety net).
- [ ] A drag that starts inside the window and targets `#article-url-input` shows no drop overlay and does not call `preventDefault()`, allowing normal text rearrangement inside the `<textarea>`.
- [ ] Routine throttled job progress ticks are suppressed for `3` seconds after a submission summary or empty-drop notice is announced in the single `role="status"` node, while terminal `completed`/`failed` endings arriving in the same snapshot are joined with `' '` instead of overwriting the summary.
