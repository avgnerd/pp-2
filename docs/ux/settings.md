# Settings UX specification

- **Target ticket:** Issue #4 (Durable queue, Settings and Completed History across restarts)
- **Parent spec:** Issue #1
- **Shared baseline:** [main-window.md](./main-window.md) — inherit its window chrome, typography, spacing, radius, motion, CJK rules, color tokens, and approved Korean glossary table without duplicating them here.
- **Platform:** Windows 10 and Windows 11 desktop (Tauri v2, React, TypeScript, Tailwind CSS)
- **화면 문구 규칙:** 한국어(`<html lang="ko">`)를 쓴다. 상태와 결과 설명은 `합니다체`(`-습니다`, `-입니다`)로 쓰고, 사용자가 할 일을 안내할 때는 `~해 주세요`를 쓴다. `~할 수 있습니다`는 실제 가능 여부나 선택 사항을 말할 때만 쓴다. 그 밖의 `해요체`(`-해요`, `-하세요`)와 `-하십시오`는 쓰지 않는다. 버튼·제목·상태는 짧은 명사형으로 쓰고, 치환 값 뒤에는 받침에 따라 달라지는 조사(`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`)를 붙이지 않는다. 오류 문구는 원인을 확신할 수 없으면 단정하지 않으며, 엔진 오류 문구와 오류 코드는 영어 그대로 둔다.
- **Domain vocabulary:** Uses `GLOSSARY.md` terms in English here and the approved Korean display terms from [main-window.md](./main-window.md#korean-display-terminology-glossary-mapping) on screen (`다운로드 작업`, `완료 기록`, `저장 형식`, `메타데이터 파일`, etc.), plus the approved display term **`저장 폴더`** for download root (`downloadRoot`, distinguishing the configured base folder from an individual **Download Job**'s `저장 위치:` / `outputFolder`).

---

## 1. Entry point, geometry, and future-extensible layout

### Header bar trigger (`설정` button)

Issue #4 populates the far-right slot of the `44px` Header bar reserved in [main-window.md](./main-window.md#1-window-geometry-and-regions):

- Render a secondary button labeled `설정` (`<button type="button">`) inside the right-aligned header flex container (`margin-left: auto`, `display: flex`, `align-items: center`, `gap: 8px`). Future Part 2 header items (#5 `보안 인증` badge, #20 `클립보드 감지` toggle) insert to the left of `설정` so `설정` stays anchored on the far right.
- **Sizing:** `height: 28px`, `padding: 0 12px`, `min-width: 56px`, `white-space: nowrap`, `text-meta` (`12px`, weight `500`), `--radius-md`. A `28px` height leaves `8px` above and below inside the `44px` `overflow: hidden` header bar so the `2px` `:focus-visible` ring with `2px` offset is never clipped.
- **Enabled / disabled:** Disabled while the main window is in `booting` or `startup_error` (`unreachable` / `reconnecting`), because `get_settings()` requires the backend. Enabled whenever the main window is `ready` (`empty` or `populated`). Do not hide the button while booting so the header never shifts horizontally.
- **Aria:** Set `aria-haspopup="dialog"` on the `설정` button.

### Modal dialog geometry and `560 x 440` fit

Settings opens as a centered modal dialog above the main window, leaving the single-window queue structure intact (no sidebar or navigation rail).

- **Backdrop:** Fixed viewport overlay (`position: fixed; inset: 0; z-index: 40; display: flex; align-items: center; justify-content: center; padding: 16px; background: var(--bg-backdrop)`).
- **Dialog surface:** `width: min(520px, calc(100vw - 32px))`, `max-height: calc(100vh - 32px)`, `background: var(--bg-card)`, `border: 1px solid var(--border-subtle)`, `border-radius: var(--radius-lg)`, `box-shadow: var(--shadow-modal)`.
  - At the minimum `560 x 440` window, the dialog renders at `520px` wide (with `20px` horizontal margin on each side) and at most `408px` tall, leaving room for the header, body, error callout, and footer without horizontal overflow.
- **Three-part flex column (`display: flex; flex-direction: column; overflow: hidden`):**
  1. **Dialog header (`flex-shrink: 0`):** `padding: 12px 16px`, `border-bottom: 1px solid var(--border-subtle)`, flex row (`align-items: center`, `justify-content: space-between`). Left: `<h2 id="settings-dialog-title" class="text-title">설정</h2>`. Right: icon-only close button (`×`, `width: 28px`, `height: 28px`, `aria-label="닫기"`, `title="닫기"`).
  2. **Dialog body (`flex: 1; min-height: 0; overflow-y: auto`):** `padding: 16px`. Do not set `scrollbar-gutter: stable` on the body alone, so its right edge stays flush with the header and footer when the dialog does not overflow. Holds a vertical stack (`gap: 20px`) of **Setting Groups**, separated by `1px solid var(--border-subtle)` dividers (`padding-top: 20px`) whenever two or more groups are present.
  3. **Dialog footer (`flex-shrink: 0`):** `padding: 12px 16px`, `border-top: 1px solid var(--border-subtle)`, `background: var(--bg-subtle)`. Right-aligned action row (`display: flex; justify-content: flex-end; align-items: center; gap: 8px`) with secondary `취소` (`min-width: 76px`) and primary `저장` (`min-width: 88px`), or the inline unsaved-changes confirmation bar (Section 3).

### Future-extensible group architecture (do not build future fields now)

Render Issue #4's single field inside a dedicated group container (`<section aria-labelledby="settings-group-storage">`) rather than as a bare form:

- **Group 1 — `저장` (`<h3 id="settings-group-storage">`):**
  - Built in Issue #4: **`저장 폴더`** (`downloadRoot`).
  - Reserved for later tickets (not rendered in #4): naming template (#9), `메타데이터 파일` (**Metadata Sidecars**, #10), `저장 형식` (**Output Mode**, #11).
- **Future sibling groups (not rendered in #4):** Later tickets append sibling `<section>` groups below `저장` inside the same scrolling Dialog body—such as `완료 기록` (history reset, #12), `동시 다운로드` (concurrency, #15), and `네트워크` (proxy, #19)—without changing dialog width, header, footer, or save/cancel lifecycle.

---

## 2. Settings states and lifecycle

Every state inside the Settings modal is mutually exclusive (except `confirmingDiscard`, which swaps the footer while keeping the `ready` body visible so the user can still see what they edited):

| State | When active | Dialog body | Dialog footer | Close triggers (`×`, `취소`, `Escape`, backdrop) |
| --- | --- | --- | --- | --- |
| **`loading`** | Modal just opened and initial `get_settings()` is pending. | Centered muted line `설정을 불러오는 중...` (`aria-busy="true"`, `padding: 24px 0`). | `취소` enabled; `저장` disabled. | Close immediately; ignore any late `get_settings()` settlement. |
| **`load_error`** | `get_settings()` rejected (`EngineError` or IPC failure). | Inline error block with primary Korean message (`role="alert"`), optional `문제 경로:` when `error.path` is present, secondary technical detail (`lang="en"`, outside alert), and primary button `다시 불러오기` (`min-width: 112px`, changes to `불러오는 중...` and disables while retrying). | `취소` enabled; `저장` disabled. | Close immediately. |
| **`ready` (clean)** | `get_settings()` succeeded and `draft.trim() === saved`. | `저장` group with `#settings-download-root-input`, `찾아보기...` button, and permanent "new jobs only" scope caption. | `취소` enabled; `저장` disabled. | Close immediately. |
| **`ready` (dirty, non-empty)** | `draft.trim() !== saved` and `draft.trim().length > 0`. | Same as clean, plus optional inline save-rejection callout if the last save failed. | `취소` enabled; `저장` enabled. | Open `confirmingDiscard` inline footer bar. |
| **`ready` (dirty, empty)** | `draft.trim() === ""` (user cleared the input). | Same as clean; inline helper stays visible. | `취소` enabled; `저장` disabled (`Enter` is a no-op). | Open `confirmingDiscard` inline footer bar. |
| **`picking`** | `pick_download_root()` is pending while the native Windows folder picker is open. | Input set `readOnly` (never `disabled`); `찾아보기...` disabled; form has `aria-busy="true"`. | `취소` and `저장` disabled; `×` disabled. | Ignored (no-op) until the native picker settles. |
| **`saving`** | `update_settings()` is pending. | Input set `readOnly`; `찾아보기...` disabled; form has `aria-busy="true"`. | `취소` and `×` disabled; `저장` disabled with label `저장 중...` and `12px` inline spinner. | Ignored (no-op) until `update_settings()` settles. |
| **`confirmingDiscard`** | User attempted to close while `isDirty` is true. | Dialog body remains visible and interactive; editing the input immediately exits `confirmingDiscard`. | Footer switches to inline warning strip: `저장하지 않은 변경 사항이 있습니다.` with `계속 편집` (focused) and `저장하지 않고 닫기`. | `Escape` or `계속 편집` cancels confirmation and focuses the input; `저장하지 않고 닫기` discards and closes; backdrop click is a no-op. |

---

## 3. Editing, folder picker, long paths, and save rejections

### Field layout and dirty-state rules

Inside the `저장` group, render a `<form id="settings-form" noValidate>` containing:

1. **Label:** `<label htmlFor="settings-download-root-input">저장 폴더</label>` (`text-meta`, weight `500`, `--text-secondary`, `margin-bottom: 6px`).
2. **Input row:** Horizontal flex (`gap: 8px`, `align-items: center`):
   - **Path input:** `<input id="settings-download-root-input" type="text" dir="ltr" spellCheck={false} autoComplete="off" autoCapitalize="off" title={draftDownloadRoot} />` (`flex: 1`, `min-width: 0`, `height: 36px`, `font-family: var(--font-mono)`, `text-body`, `padding: 0 11px`, `border: 1px solid var(--border-control)`, `--radius-md`; on `aria-invalid="true"`, `border: 2px solid var(--status-failed-border)` and `padding: 0 10px`).
   - **Folder picker trigger:** Secondary button `찾아보기...` (`type="button"`, `height: 36px`, `min-width: 92px`, `white-space: nowrap`, `flex-shrink: 0`).
3. **Permanent scope caption (`#settings-download-root-help`):** Directly beneath the input row (`margin-top: 6px`, `text-meta`, `--text-secondary`):
   - `변경한 저장 폴더는 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 저장 폴더를 유지합니다.`
   - **Never replace this caption with an error message.** Keep it visible in every `ready` sub-state so the user always knows existing **Download Jobs** keep their original folder.
4. **Inline error slot (`#settings-download-root-error`, rendered only on save rejection or picker error):** Directly beneath the scope caption (`margin-top: 8px`), styled as the same `.callout` failure box defined in [main-window.md](./main-window.md#3-window-states-and-download-job-row-states).

**Dirty and savable predicates:**
- Let `normalized = draftDownloadRoot.trim()`.
- `isDirty = normalized !== savedDownloadRoot`.
- `canSave = isDirty && normalized.length > 0 && !saving && !picking`.
- On `onChange` of `#settings-download-root-input`: update `draftDownloadRoot`, clear any visible inline error and `aria-invalid`, and exit `confirmingDiscard` if active.

### Very long paths

Windows paths can exceed 150 characters (deep Korean/CJK folder trees or UNC paths such as `\\NAS-01\Media\Archive\...`).

- `#settings-download-root-input` uses `min-width: 0; flex: 1; dir="ltr"` so arbitrarily long paths scroll horizontally inside the field without stretching the modal or squeezing `찾아보기...` at `560 x 440`.
- Setting `title={draftDownloadRoot}` on the input exposes the complete path on hover.
- Whenever `pick_download_root()` returns a path, programmatically place the caret at the end of `#settings-download-root-input` (`setSelectionRange(len, len)` and `scrollLeft = scrollWidth`) so the meaningful leaf folder name is immediately visible rather than only `C:\Users\...`.
- Any `error.path` shown in a rejection callout uses `<code class="path">` (`--font-mono`, `user-select: all`, `word-break: break-all`, `overflow-wrap: anywhere`) so long paths wrap cleanly inside the modal with zero horizontal scroll.

### Native folder picker (`pick_download_root()`)

1. Clicking `찾아보기...` enters `picking` state and invokes `pick_download_root()`. It does **not** save anything.
2. **Resolved with a path (`string`):**
   - Set `draftDownloadRoot` to the returned path.
   - Clear any existing save/picker error, `aria-invalid`, and `confirmingDiscard`.
   - Exit `picking`, focus `#settings-download-root-input`, and scroll the input caret to the end. (Moving focus to the input lets screen readers immediately read the newly selected path and lets keyboard users press `Enter` to save.)
3. **Resolved with `null` (user cancelled the OS dialog):**
   - Leave `draftDownloadRoot`, dirty state, and any existing error untouched.
   - Exit `picking` and return focus to `찾아보기...`.
4. **Rejected (OS picker or IPC failure):**
   - Leave `draftDownloadRoot` unchanged.
   - Exit `picking`, show the inline error callout (`settings.picker.failed`: `폴더 선택 창을 열지 못했습니다. 경로를 직접 입력해 주세요.`) with `role="alert"` on the Korean message and optional secondary technical detail (`lang="en"`) outside the alert, and focus `#settings-download-root-input` so the user can type a path manually. (Do not set `aria-invalid="true"` on the input because the typed path itself was not rejected.)

### Saving (`update_settings`) and every rejection

1. Submitting via `저장` or pressing `Enter` in `#settings-download-root-input` (when `canSave` and not IME composing) moves focus to `#settings-download-root-input` (preventing focus loss when `저장` disables), enters `saving`, and calls `update_settings({ settings: { downloadRoot: draftDownloadRoot.trim() } })`.
2. **On success:**
   - Close the Settings modal immediately.
   - Remove `inert` from the main window and return focus to the header `설정` button.
   - Emit `sr.settingsSaved` (`설정이 저장되었습니다.`) through the single shared polite live region (Section 4).
3. **On rejection (`EngineError` or frontend IPC failure):**
   - Stay open in `ready` state; keep the user's exact `draftDownloadRoot` text and keep focus on `#settings-download-root-input`.
   - Set `aria-invalid="true"` on `#settings-download-root-input` and set `aria-describedby="settings-download-root-error settings-download-root-help"`.
   - Render the `.callout` block with:
     - `<p key={errorId} id="settings-download-root-error" role="alert">` containing **only** the Korean message mapped from `error.code` (increment `key` on each rejection so repeated identical failures re-announce):
       - `download_root_not_absolute` → `저장 폴더는 전체 경로여야 합니다. (예: C:\Downloads)`
       - `download_root_not_a_folder` → `지정한 경로는 폴더가 아니라 파일입니다.`
       - `download_root_unavailable` → `지정한 저장 폴더에 접근할 수 없습니다. 드라이브 연결 상태나 폴더 경로를 확인해 주세요.`
       - `download_root_not_writable` → `지정한 저장 폴더에 파일을 쓸 수 없습니다. 폴더 권한이나 디스크 공간을 확인해 주세요.`
       - `storage_error` → `설정을 읽거나 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.`
       - Unrecognized future `ErrorCode` → `알 수 없는 오류로 설정을 저장하지 못했습니다.`
       - Frontend IPC failure (not an `EngineError`) → `다운로더 서비스가 응답하지 않습니다.`
     - Outside `role="alert"`, when `error.path` is present: `문제 경로:` (`failed.pathLabel`) followed by `<code class="path">` showing `error.path` verbatim.
     - Outside `role="alert"`, secondary technical detail line (`lang="en"`, `text-tech`, `--font-mono`, `--text-muted`, `overflow-wrap: anywhere`): `{code} · {message}` (or raw IPC message when non-empty).

> **Download Job wording for `storage_error`:** Because `storage_error` can also appear on `DownloadJob.error`, add `storage_error` to the shared `ErrorCode` table in [main-window.md](./main-window.md#backend-errorcode-strings-shared-job-codes-plus-unknown-fallbacks) with the job wording: `앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` That distinguishes app SQLite/data failures from `io_error` (which refers to the download folder).

### Unsaved changes when closing

Never stack a second modal dialog on top of Settings. When a close attempt (`취소`, `×`, `Escape`, or backdrop click) occurs while `isDirty` is true and neither `saving` nor `picking`:

- Replace the standard footer actions with the inline confirmation strip (`background: var(--status-warn-bg)`, `border-top: 1px solid var(--status-warn-border)`, `padding: 12px 16px`, flex wrap row `gap: 8px 12px`, `align-items: center`, `justify-content: space-between`):
  - Left: `<p role="alert" class="text-meta font-medium text-warn-text">저장하지 않은 변경 사항이 있습니다.</p>`
  - Right (`display: flex; gap: 8px; flex-shrink: 0`):
    - Secondary button `계속 편집` (`min-width: 88px`) — receives focus immediately when the bar appears (safe default).
    - Destructive-secondary button `저장하지 않고 닫기` (`min-width: 132px`, `--status-failed-bg` fill, `--status-failed-text` label, `1px solid var(--status-failed-border)`, hover `--danger-hover-bg`).
- **Narrow `560px` behavior:** If the message and two buttons do not fit on one line, the message wraps onto line 1 and the two right-aligned buttons wrap cleanly onto line 2 (`flex-wrap: wrap`).
- **Dismissing confirmation:**
  - `계속 편집` or `Escape` restores `취소` / `저장` and returns focus to `#settings-download-root-input`.
  - Typing into `#settings-download-root-input` restores `취소` / `저장` without stealing focus from the input.
  - `저장하지 않고 닫기` discards the draft, closes the dialog, and returns focus to the header `설정` button.
  - Clicking the backdrop while `confirmingDiscard` is already open is a no-op so an accidental double-click cannot discard edits.

---

## 4. Accessibility, focus, keyboard, and live announcements

### Semantic structure and focus management

- Render the dialog with `role="dialog"`, `aria-modal="true"`, `aria-labelledby="settings-dialog-title"`, and `tabIndex={-1}`.
- While Settings is open, set `inert` (and `aria-hidden="true"`) on the main-window wrapper (`<div class="app-shell">`) so pointer clicks, Tab traversal, and screen-reader virtual cursors cannot reach the main window behind the modal.
- **Main-window Tab order update:** When Settings is closed and the main window is `ready`, the header `설정` button precedes `#article-url-input` in DOM/Tab order. Initial focus on app startup stays on `#article-url-input` (so `Ctrl+V` → `Enter` remains instant; `Shift+Tab` from `#article-url-input` reaches `설정` in one keystroke).
- **Focus transitions:**
  1. Open modal (`loading`) → move focus to the dialog element (`tabIndex={-1}`).
  2. `get_settings()` succeeds (`ready`) → move focus to `#settings-download-root-input`.
  3. `get_settings()` fails (`load_error`) → move focus to `다시 불러오기`.
  4. `pick_download_root()` returns a path → move focus to `#settings-download-root-input` (caret at end); returns `null` → return focus to `찾아보기...`; rejects → move focus to `#settings-download-root-input`.
  5. Close attempted while dirty (`confirmingDiscard`) → move focus to `계속 편집`.
  6. Modal closes (saved, cancelled, or discarded) → remove `inert` from main window and synchronously return focus to the header `설정` button.
- **Focus trap:** `Tab` on the last enabled focusable control inside the dialog wraps to the first (`×`); `Shift+Tab` on the first wraps to the last.
  - Tab order in `ready` state: `×` (`닫기`) → `#settings-download-root-input` → `찾아보기...` → `취소` → `저장` (skipped when disabled).
  - Tab order in `confirmingDiscard` state: `×` (`닫기`) → `#settings-download-root-input` → `찾아보기...` → `계속 편집` → `저장하지 않고 닫기`.
  - Tab order in `load_error` state: `×` (`닫기`) → `다시 불러오기` → `취소`.
- **Suppress global shortcuts while open:** Main-window `Ctrl+L` must do nothing while Settings is open.

### Keyboard rules (including Korean IME)

Guard `Enter` and `Escape` handlers with `if (event.nativeEvent.isComposing || event.key === 'Process' || event.keyCode === 229) return` so Korean IME composition never submits or closes early.

| Key | Where | Behavior |
| --- | --- | --- |
| `Enter` | `#settings-download-root-input` | If `canSave` (dirty, non-empty, not saving/picking) and not IME composing, submit and save. Otherwise no-op. |
| `Escape` | Anywhere in dialog | Ignored while `saving`, `picking`, or IME composing. If `confirmingDiscard`, cancel confirmation and focus `#settings-download-root-input`. If `isDirty`, enter `confirmingDiscard` and focus `계속 편집`. Otherwise close and focus `설정`. |
| `Tab` / `Shift+Tab` | Anywhere in dialog | Cycle within the dialog's enabled focusable controls (focus trap). |

### Sharing the single polite live region without talking over job updates

Keep **exactly one** visually hidden polite live region (`<div role="status" aria-live="polite" aria-atomic="true" class="sr-only">`) in the entire DOM—mounted as a sibling outside the `inert` main-window wrapper so it is never duplicated and never breaks `getByRole('status')`.

1. **While Settings is open:** Pause background **Download Job** polite announcements so progress ticks and background completions never talk over the user editing Settings.
   - Discard throttled progress updates (`25%`/`50%`/`75%` and 15-second unknown-total ticks) that occur while Settings is open.
   - Queue terminal job endings (`completed` / `failed`) that occur while Settings is open into a deferred list (still updating `progressLog` and visible queue state in the background).
2. **When Settings closes:**
   - If closed via **save success**: enqueue `sr.settingsSaved` (`설정이 저장되었습니다.`) first, followed by any deferred terminal job endings, joined by `' '` into one atomic utterance, and record `lastUserAnnouncementAt = now`.
   - If closed via **cancel or discard**: flush any deferred terminal job endings (if any exist) in one atomic utterance.
3. **3-second progress quiet window:** After `sr.settingsSaved` (or any user-triggered announcement from [url-intake.md](./url-intake.md)), suppress routine throttled job progress announcements for `3000ms` so a `25%` tick never immediately steps on `설정이 저장되었습니다.`. Terminal `completed` and `failed` announcements are never suppressed once the modal is closed.
4. **Errors inside Settings:** `load_error`, save rejections, picker failure, and `confirmingDiscard` use `role="alert"` directly inside the active dialog so they announce immediately and assertively.
5. **In-flight URL submission failing while Settings is open:** Because `#article-url-error` sits inside the `inert` main window, if an already-started `submit_text` call rejects while Settings is open, announce it through the shared polite live region using `sr.submitFailed` (`URL 추가 실패: {message}`, defined in [main-window.md Section 7](./main-window.md#7-centralized-interface-wording-table))—for example, `URL 추가 실패: 다운로더 서비스가 응답하지 않습니다.`—and omit `role="alert"` on the already-announced `#article-url-error` so closing Settings does not repeat it. Prefixing with `URL 추가 실패:` prevents a screen-reader user inside Settings from mistaking a background URL failure for a failed Settings load or save.
6. **Restarted sessions (`list_jobs` baseline):** With SQLite persistence in Issue #4, the initial `list_jobs` snapshot on startup already contains `completed` and `failed` **Download Jobs** from earlier sessions, while unfinished jobs restart from `0`. Jobs that are already `completed` or `failed` in that first snapshot are **never** announced (neither on startup nor on later unrelated snapshots where their status is unchanged), and restored unfinished jobs restarting from `0` stay silent across `queued`, `resolving`, and `downloading` at `0%`.

### High contrast (`forced-colors`) and reduced motion

- **Windows Forced Colors (`@media (forced-colors: active)`):**
  - Backdrop uses `background: Canvas; opacity: 0.75` (or solid scrim behind dialog) and dialog surface sets `border: 2px solid CanvasText` so modal boundaries stay unmistakable.
  - All buttons (`설정`, `×`, `찾아보기...`, `취소`, `저장`, `계속 편집`, `저장하지 않고 닫기`) keep `1px solid ButtonText`, and `:focus-visible` uses `2px solid Highlight`.
  - Inline discard confirmation bar uses `border-top: 2px solid CanvasText` and `background: Canvas`.
- **Reduced motion (`@media (prefers-reduced-motion: reduce)`):**
  - Backdrop and modal appear immediately (`--duration-fast: 0ms`); no scale/fade animation.
  - `저장 중...` spinner does not rotate (label stays visible).

---

## 5. Visual tokens (delta from `main-window.md`)

Reuse every base token from [main-window.md Section 6](./main-window.md#6-visual-direction-and-design-tokens). Activate the already-defined `--bg-hover` (`#EEF1F5` / `#2C313C`) and `--status-warn-bg` / `--status-warn-text` tokens in CSS, and add only the following modal/button tokens:

| CSS custom property | Light value | Dark value | Verified WCAG contrast ratios (Light / Dark) | Role |
| --- | --- | --- | --- | --- |
| `--bg-backdrop` | `rgba(17, 24, 39, 0.45)` | `rgba(0, 0, 0, 0.60)` | Decorative scrim behind opaque `--bg-card` | Modal backdrop |
| `--shadow-modal` | `0 16px 40px rgba(17, 24, 39, 0.18)` | `0 16px 40px rgba(0, 0, 0, 0.55)` | Elevation cue (paired with `1px solid var(--border-subtle)`) | Modal dialog shadow |
| `--status-warn-border` | `#B56200` | `#F59E0B` | On `--bg-card`: `4.46:1` / `7.32:1`; on `--status-warn-bg`: `4.09:1` / `6.54:1` | Warning banner & discard-bar border |
| `--danger-hover-bg` | `#FAD8D8` | `#4C2226` | With `--status-failed-text`: `4.97:1` / `7.07:1` | Hover fill for destructive-secondary `저장하지 않고 닫기` button |

**Secondary button recipe** (`설정`, `찾아보기...`, `취소`, `계속 편집`):
- Idle: `background: var(--bg-card)`, `color: var(--text-primary)` (`17.74:1` / `14.29:1`), `border: 1px solid var(--border-control)` (`3.31:1` / `3.34:1`).
- Hover: `background: var(--bg-hover)` (`--text-primary` contrast `15.66:1` / `11.84:1`).
- Disabled: `background: var(--disabled-bg)`, `color: var(--disabled-text)` (`4.83:1` / `4.89:1`), `border-color: var(--border-subtle)`.

**Destructive-secondary button recipe** (`저장하지 않고 닫기`):
- Idle: `background: var(--status-failed-bg)`, `color: var(--status-failed-text)` (`5.76:1` / `8.13:1`), `border: 1px solid var(--status-failed-border)` (`4.23:1` / `5.58:1`).
- Hover: `background: var(--danger-hover-bg)` (`4.97:1` / `7.07:1`).

---

## 6. Centralized interface wording table

Add these stable keys to `src/text.ts` alongside the existing keys from [main-window.md Section 7](./main-window.md#7-centralized-interface-wording-table):

### Settings UI strings

| Key | Korean text | English gloss |
| --- | --- | --- |
| `header.settings` | `설정` | Header bar button that opens Settings |
| `settings.title` | `설정` | Settings modal `<h2>` title |
| `settings.closeAria` | `닫기` | Accessible label and tooltip for modal `×` button |
| `settings.loading` | `설정을 불러오는 중...` | Body text while `get_settings()` is pending |
| `settings.retryLoad` | `다시 불러오기` | Retry button on `get_settings()` failure (idle) |
| `settings.retryingLoad` | `불러오는 중...` | Retry button on `get_settings()` failure (pending) |
| `settings.group.storage` | `저장` | Section `<h3>` heading for storage settings |
| `settings.downloadRoot.label` | `저장 폴더` | Visible `<label>` for the download root field |
| `settings.downloadRoot.browse` | `찾아보기...` | Native folder picker button |
| *(셸 폴더 선택 창 제목, `src-tauri/src/commands.rs`)* | `저장 폴더 선택` | 네이티브 Windows 폴더 선택 대화상자 제목 |
| `settings.downloadRoot.scopeHelp` | `변경한 저장 폴더는 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 저장 폴더를 유지합니다.` | Persistent note explaining new-jobs-only scope |
| `settings.cancel` | `취소` | Secondary footer button to cancel/close |
| `settings.save` | `저장` | Primary footer button to save (idle) |
| `settings.saving` | `저장 중...` | Primary footer button while `update_settings()` is pending |
| `settings.discard.prompt` | `저장하지 않은 변경 사항이 있습니다.` | Inline footer prompt when closing with unsaved edits |
| `settings.discard.keepEditing` | `계속 편집` | Safe button to return to editing |
| `settings.discard.confirm` | `저장하지 않고 닫기` | Destructive button to discard edits and close |
| `settings.picker.failed` | `폴더 선택 창을 열지 못했습니다. 경로를 직접 입력해 주세요.` | Inline alert when `pick_download_root()` rejects |
| `sr.settingsSaved` | `설정이 저장되었습니다.` | Polite live announcement after Settings saves and closes |

### New `ErrorCode` and Settings error strings

| Key / `ErrorCode` | Korean text | English gloss |
| --- | --- | --- |
| `download_root_not_absolute` | `저장 폴더는 전체 경로여야 합니다. (예: C:\Downloads)` | Path is relative or lacks drive/UNC root |
| `download_root_not_a_folder` | `지정한 경로는 폴더가 아니라 파일입니다.` | Path points to an existing file |
| `download_root_unavailable` | `지정한 저장 폴더에 접근할 수 없습니다. 드라이브 연결 상태나 폴더 경로를 확인해 주세요.` | Drive/network path missing or inaccessible |
| `download_root_not_writable` | `지정한 저장 폴더에 파일을 쓸 수 없습니다. 폴더 권한이나 디스크 공간을 확인해 주세요.` | Directory exists but probe file could not be written/removed |
| `storage_error` *(Download Job wording, also in `main-window.md`)* | `앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` | SQLite / app data failure on a **Download Job** |
| `error.settings.storage` *(Settings override for `storage_error`)* | `설정을 읽거나 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` | SQLite / app data failure during `get_settings` or `update_settings` |
| `error.settings.loadUnknown` | `알 수 없는 오류로 설정을 불러오지 못했습니다.` | Fallback for unrecognized `ErrorCode` on `get_settings()` |
| `error.settings.saveUnknown` | `알 수 없는 오류로 설정을 저장하지 못했습니다.` | Fallback for unrecognized `ErrorCode` on `update_settings()` |

*(Frontend IPC failures in `get_settings()` and `update_settings()` reuse `error.ipc.unavailable`: `다운로더 서비스가 응답하지 않습니다.`)*

---

## 7. Wireframes

### Ready / editing state (with header `설정` button visible in background)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                              [ 설정 ] |
+----------------------------------------------------------------------------+
|                    (dimmed, inert main window behind)                      |
|         +--------------------------------------------------------+         |
|         | 설정                                               [X] |         |
|         +--------------------------------------------------------+         |
|         | 저장                                                   |         |
|         |                                                        |         |
|         | 저장 폴더                                              |         |
|         | +------------------------------------+ +-------------+ |         |
|         | | C:\Users\choi\Downloads\HentaiPaw  | | 찾아보기... | |         |
|         | +------------------------------------+ +-------------+ |         |
|         | 변경한 저장 폴더는 새로 추가하는 다운로드 작업부터     |         |
|         | 적용됩니다. 이미 추가된 작업은 기존 저장 폴더를        |         |
|         | 유지합니다.                                            |         |
|         +--------------------------------------------------------+         |
|         |                                     [ 취소 ]  [ 저장 ] |         |
|         +--------------------------------------------------------+         |
+----------------------------------------------------------------------------+
```

### Save rejection with `error.path`

```text
+--------------------------------------------------------+
| 설정                                               [X] |
+--------------------------------------------------------+
| 저장                                                   |
|                                                        |
| 저장 폴더                                              |
| +====================================+ +-------------+ |
| | Z:\Archive\HentaiPaw               | | 찾아보기... | |
| +====================================+ +-------------+ |
| 변경한 저장 폴더는 새로 추가하는 다운로드 작업부터     |
| 적용됩니다. 이미 추가된 작업은 기존 저장 폴더를        |
| 유지합니다.                                            |
|                                                        |
| |! 지정한 저장 폴더에 파일을 쓸 수 없습니다. 폴더 권한이나 |
| |  디스크 공간을 확인해 주세요.                            |
| |  문제 경로: [Z:\Archive\HentaiPaw]                   |
| |  download_root_not_writable · directory is read-only |
+--------------------------------------------------------+
|                                     [ 취소 ]  [ 저장 ] |
+--------------------------------------------------------+
```

### Unsaved changes confirmation (inline footer bar)

```text
+--------------------------------------------------------+
| 설정                                               [X] |
+--------------------------------------------------------+
| 저장                                                   |
|                                                        |
| 저장 폴더                                              |
| +------------------------------------+ +-------------+ |
| | D:\Comics\HentaiPaw                | | 찾아보기... | |
| +------------------------------------+ +-------------+ |
| 변경한 저장 폴더는 새로 추가하는 다운로드 작업부터     |
| 적용됩니다. 이미 추가된 작업은 기존 저장 폴더를        |
| 유지합니다.                                            |
+--------------------------------------------------------+
| 저장하지 않은 변경 사항이 있습니다.                    |
|                     [ 계속 편집 ]  [ 저장하지 않고 닫기 ] |
+--------------------------------------------------------+
```

### Loading and load-error states

```text
+------------------------------------+  +----------------------------------------------+
| 설정                           [X] |  | 설정                                     [X] |
+------------------------------------+  +----------------------------------------------+
|                                    |  | |! 설정을 읽거나 저장하지 못했습니다.        |
|      설정을 불러오는 중...         |  | |  앱 데이터 폴더의 권한이나 디스크 공간을   |
|                                    |  | |  확인해 주세요.                              |
|                                    |  | |  문제 경로: [C:\Users\...\state.sqlite]    |
|                                    |  | |  storage_error · database is locked        |
|                                    |  |                                              |
|                                    |  |             [ 다시 불러오기 ]                |
+------------------------------------+  +----------------------------------------------+
|                 [ 취소 ]  [ 저장 ] |  |                           [ 취소 ]  [ 저장 ] |
+------------------------------------+  +----------------------------------------------+
```

---

## 8. Backend contract usage

Extend `BackendAdapter` with the three fixed Settings commands:

- `getSettings(): Promise<{ downloadRoot: string }>` → wraps `get_settings()`.
- `updateSettings(settings: { downloadRoot: string }): Promise<{ downloadRoot: string }>` → wraps `update_settings({ settings })`. Rejects with `EngineError` (`download_root_not_absolute`, `download_root_not_a_folder`, `download_root_unavailable`, `download_root_not_writable`, `storage_error`, or unknown future code) or an IPC error.
- `pickDownloadRoot(): Promise<string | null>` → wraps `pick_download_root()`. Returns the chosen path or `null` when cancelled; saves nothing.
- **Late-response safety:** Track an open-session counter so if the user closes Settings during `loading` and reopens it, an older `get_settings()` settlement cannot overwrite the newer session's state.
- **Note on `pick_download_root()` arguments:** The fixed backend command takes no parameters, so the UI does not pass the unsaved draft path to the native folder dialog.

---

## 9. Observable behavior checklist (for Seam 2 tests)

Turn each item into an automated test driving `<App />` against an in-memory stateful `BackendAdapter`.

### Entry point, loading, and load failure
- [ ] The header renders a `설정` button that stays disabled during `booting` and `startup_error`, and becomes enabled once `listJobs` succeeds.
- [ ] Opening `설정` renders a modal dialog (`role="dialog"`, `aria-modal="true"`, named `설정`), marks the main window `inert`, shows `설정을 불러오는 중...` with `저장` disabled while `getSettings` is pending, and ignores a late `getSettings` settlement if the user closes the modal while loading.
- [ ] When `getSettings` succeeds, populates `#settings-download-root-input` with `downloadRoot`, moves focus to `#settings-download-root-input`, shows the permanent "new jobs only" scope caption, and keeps `저장` disabled until the path changes.
- [ ] When `getSettings` rejects with `storage_error` (including optional `path`) or an IPC error, displays the Korean error inside `role="alert"`, renders `문제 경로:` and `{code} · {message}` (`lang="en"`) outside the alert, focuses `다시 불러오기`, and retries `getSettings` (showing `불러오는 중...`) when clicked.

### Editing, folder picker, and saving
- [ ] Editing `#settings-download-root-input` to a different non-empty path enables `저장`; reverting to the saved path or clearing to whitespace disables `저장`.
- [ ] Clicking `찾아보기...` invokes `pickDownloadRoot`, sets `#settings-download-root-input` `readOnly` and disables buttons while pending, and never calls `updateSettings` automatically.
- [ ] When `pickDownloadRoot` returns a path, updates `#settings-download-root-input`, clears any prior error, moves focus to `#settings-download-root-input`, and enables `저장`; when it returns `null`, leaves the draft and error untouched and returns focus to `찾아보기...`; when it rejects, shows `폴더 선택 창을 열지 못했습니다. 경로를 직접 입력해 주세요.` in `role="alert"` and focuses `#settings-download-root-input`.
- [ ] Clicking `저장` or pressing `Enter` inside `#settings-download-root-input` (when not IME composing) trims the path, sets the input `readOnly`, changes the button to `저장 중...` with `aria-busy="true"`, ignores close triggers while pending, and on success closes the dialog, returns focus to `설정`, and announces `설정이 저장되었습니다.` in the single `role="status"` live region.
- [ ] Each of the five rejection codes (`download_root_not_absolute`, `download_root_not_a_folder`, `download_root_unavailable`, `download_root_not_writable`, `storage_error`), an unrecognized future code, and an IPC failure keeps the modal open with the draft text and focus in `#settings-download-root-input`, sets `aria-invalid="true"`, renders the exact Korean message in `role="alert"`, keeps the "new jobs only" scope caption visible, renders `문제 경로:` when `error.path` is present, renders `{code} · {message}` (`lang="en"`) outside the alert, and clears the error on `onChange`.
- [ ] A failed **Download Job** with `error.code === "storage_error"` displays `앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` on its queue row.

### Unsaved changes, focus trap, keyboard, and shared live region
- [ ] Attempting to close (`취소`, `×`, `Escape`, or backdrop click) when clean closes immediately and returns focus to `설정`.
- [ ] Attempting to close when dirty replaces the footer with `저장하지 않은 변경 사항이 있습니다.`, focuses `계속 편집`, and keeps the modal open; `계속 편집`, `Escape`, or editing the input returns to normal editing without losing the draft; `저장하지 않고 닫기` discards edits, closes the modal, and returns focus to `설정`; clicking the backdrop while confirmation is already shown does nothing.
- [ ] `Tab` and `Shift+Tab` cycle strictly within enabled controls inside the Settings dialog; pressing `Ctrl+L` while Settings is open does not move focus to `#article-url-input`.
- [ ] Pressing `Enter` or `Escape` during Korean IME composition (`isComposing: true`) neither saves nor closes.
- [ ] Background job progress ticks arriving while Settings is open are suppressed, and any terminal job completion/failure occurring while Settings is open is deferred until Settings closes (joined after `설정이 저장되었습니다.` on save) via the single `role="status"` node; routine job progress ticks are suppressed for `3` seconds after `설정이 저장되었습니다.`.
- [ ] If an in-flight `submitText` call rejects while Settings is open (including with an IPC failure), the single `role="status"` live region announces `URL 추가 실패: {message}` (for example, `URL 추가 실패: 다운로더 서비스가 응답하지 않습니다.`) rather than the bare error sentence, and closing Settings does not re-announce it.
- [ ] When initial `listJobs` returns already-`completed` or `failed` jobs persisted from an earlier session (alongside unfinished jobs restarting from `0`), those pre-existing finished jobs produce zero announcements on startup or on later unrelated snapshot updates.
