# Main window UX specification

- **Target ticket:** Issue #3 (Walking Skeleton)
- **Parent spec:** Issue #1
- **Platform:** Windows 10 and Windows 11 desktop (Tauri v2, React, TypeScript, Tailwind CSS)
- **Domain vocabulary:** Uses canonical terms from `GLOSSARY.md` (**Article**, **Slide**, **Slide Sequence**, **Listing**, **Listing Candidate**, **Download Job**, **Completed History**, **Clearance Session**, **Output Mode**, **Metadata Sidecar**)

This document has two parts. Implement everything in **Part 1** for Issue #3. Do not implement anything in **Part 2** now; Part 2 only reserves layout slots for later issues.

---

## Part 1: Build now (Issue #3)

The user pastes one **Article** URL, submits it, watches the **Download Job** progress, and learns where the **Slides** were saved. Do not display cover images, site imagery, pause, retry, cancel, remove, settings, or history controls in this part.

### 1. Window geometry and regions

#### Window chrome and dimensions

- **Chrome:** Use the native Windows title bar (`decorations: true`) with window title `HentaiPaw Downloader`. Native chrome provides Windows Snap Layouts, system DPI scaling, standard minimize and close controls, and `Alt+Space` keyboard access without custom title-bar defects.
- **Default size:** `860 x 620` logical pixels (DIPs). This fits inside a `1920 x 1080` display at 150% DPI scaling (`1280 x 680` usable area) while showing long titles, metadata, progress, and saved folder paths without cramping.
- **Minimum size:** `560 x 440` logical pixels. This fits inside a half-screen Snap Layout on a `1280`-wide logical display while keeping the input bar and **Download Job** rows readable.

#### Layout structure

Lock the document root (`html, body, #root`) to `height: 100vh` with `overflow: hidden` so the entire window never scrolls as one block. Stack three vertical regions inside a flex column:

1. **Header bar (fixed height `44px`, non-scrolling).**
   - Background: `--bg-card`. Bottom border: `1px solid var(--border-subtle)`.
   - Left side: `<h1>` with text `HentaiPaw Downloader` (`text-title`).
   - Right side: Empty flex container (`margin-left: auto`) reserved for Part 2 header controls. Render no placeholder buttons or empty labels here in Part 1.
2. **Input bar (auto height, non-scrolling).**
   - Background: `--bg-window`. Padding: `12px 16px`. Bottom border: `1px solid var(--border-subtle)`.
   - Contains the **Article** URL `<form>` with a visible label, a single-line text input (`flex: 1`, `min-width: 0`, `height: 36px`), a primary `Download` button (`height: 36px`, `min-width: 108px`), and one inline helper or validation-error line directly beneath the input.
3. **Main queue region (`flex: 1`, `min-height: 0`, vertically scrollable).**
   - Background: `--bg-window`. Scroll settings: `overflow-y: auto` and `scrollbar-gutter: stable`. Padding: `16px`.
   - Renders exactly one of four window states: initial loading, startup error, empty queue, or the **Download Job** list.

#### Resize and long-list behavior

- **Wide windows (`> 1152px` viewport width):** Keep backgrounds full-bleed and keep the vertical scrollbar at the right edge of the Main queue region. Center the inner content column of the Header bar, Input bar, and Main queue region at `max-width: 1120px` (`margin-inline: auto`). Centering prevents titles on the left and status badges on the right from drifting too far apart to scan on ultrawide monitors.
- **Narrow windows (`560px` to `680px`):** Keep the URL input and `Download` button on one horizontal line. Shrink the URL input (`min-width: 0`) while keeping the button at `108px` minimum width. Inside each **Download Job** row, wrap the metadata line naturally (`flex-wrap: wrap`) and let the progress readout stack neatly if needed, with zero horizontal overflow (`overflow-x: hidden` never hides text because all text children use `min-width: 0` and `overflow-wrap: anywhere`).
- **Long lists:** Keep the Header bar and Input bar pinned at the top while only the Main queue region scrolls. Place newly created **Download Jobs** at the top of the list (newest first).
- **Scroll preservation:** When the user submits a new URL and the backend accepts it, scroll the Main queue region to `scrollTop = 0` so the new **Download Job** is immediately visible. When background snapshot events update existing rows, never reset scroll position so inspecting older rows remains stable.

---

### 2. Submit interaction

#### Input configuration and validation boundary

- Render `<form noValidate>` containing `<input id="article-url-input" type="text" inputMode="url" spellCheck={false} autoComplete="off" autoCapitalize="off" />`. Use `type="text"` with `noValidate` instead of `type="url"` so WebView2 never shows inconsistent browser popup tooltips instead of our inline error region.
- **Client-side guard:** Trim leading and trailing whitespace before checking emptiness and before calling the backend submit command. When the trimmed string is empty, set `disabled` on the `Download` button and treat pressing `Enter` as a no-op with zero backend calls.
- **Backend-owned URL validation:** Do not check for `https://hentaipaw.com` or URL path regexes in the frontend. Send any non-empty trimmed string to the backend submit command. Issue #3 runs against a local test HTTP server, and later issues add multi-line and viewer URL extraction in the engine, so keeping URL validation in the backend prevents rejecting fixture URLs.

#### Mouse, keyboard, and focus rules

| Trigger or moment | Exact behavior | Reason |
| --- | --- | --- |
| Window finishes initial load (`empty` or `populated`) | Move focus to `#article-url-input`. | Users open the app to paste a URL, so `Ctrl+V` then `Enter` operates without mouse input. |
| Window enters startup error state | Move focus to `Retry connection` button. | Gives keyboard users immediate access to the only recovery control. |
| `Enter` inside `#article-url-input` | Submit the form if trimmed input is non-empty and no submit is pending. | Standard desktop single-field form submission. |
| Click `Download` button | Submit the form if trimmed input is non-empty and no submit is pending. | Primary pointer trigger. |
| `Ctrl+L` anywhere in the main window | Focus `#article-url-input` and select its current text (if not disabled). | Matches standard Windows URL-bar shortcut so users can jump back and replace text with one shortcut. |
| Edit `#article-url-input` (`onChange`) | Clear any visible inline submission error and remove `aria-invalid`. | Gives immediate confirmation that the user is correcting the rejected input. |
| `Escape` inside `#article-url-input` | Dismiss any visible inline submission error without clearing typed text. | Prevents accidental loss of a long pasted URL while still letting the user quiet an alert. |

- **No auto-submit on paste:** Pasting into `#article-url-input` inserts text without submitting automatically. Requiring `Enter` or `Download` prevents accidental downloads from an unintended clipboard paste.
- **Snapshot isolation:** Incoming background snapshot events update the **Download Job** list only. They never overwrite `#article-url-input` or dismiss an active inline submission error.

#### Pending submission state

While the submit command promise is unresolved:

- Keep the typed URL visible in `#article-url-input` and set `readOnly` (do not set `disabled`). Keeping the input `readOnly` prevents WebView2 from dropping focus to `<body>` while the request runs.
- Disable the `Download` button, set `aria-busy="true"` on the form, and change the button label to `Adding...` with a `12px` inline spinner (omit spinner rotation under reduced motion). Keep `min-width: 108px` so the button never changes width.
- Ignore duplicate clicks or `Enter` presses until the pending submit settles.

#### Outcome handling

- **On submit success:**
  1. Clear `#article-url-input` to `""`.
  2. Clear any inline submission error and `aria-invalid`.
  3. Keep focus in `#article-url-input` so the user can paste another **Article** URL immediately.
  4. Apply the returned state snapshot (ignoring it if a newer snapshot event arrived while submit was pending; see Backend requests).
  5. Scroll the Main queue region to `scrollTop = 0`.
  6. Trigger the screen-reader live announcement `sr.jobAdded`.
- **On submit failure (rejected URL or backend error during submit):**
  1. Keep the user's exact typed text inside `#article-url-input` without wiping it.
  2. Keep focus in `#article-url-input` without altering cursor position so the user can edit a typo or press `Ctrl+A` then `Ctrl+V` to replace it.
  3. Set `aria-invalid="true"` on `#article-url-input` and style its border with `2px solid var(--status-failed-border)`.
  4. Replace the helper caption directly beneath the input with the inline error message (`role="alert"`, `--status-failed-text`). Display the backend's returned error message verbatim; if the backend returns an empty error message, display `error.submitFallback` from the wording table.

---

### 3. Window states and Download Job row states

#### Window-level states

Every startup and runtime window state is mutually exclusive inside the Main queue region:

| Window state | When active | What is shown | What the user can do next |
| --- | --- | --- | --- |
| **Initial loading** (`booting`) | App mounted and initial list command is pending. | Header bar is visible. Input bar is disabled (`#article-url-input` and `Download` both disabled). Main queue region shows a centered muted status line: `Loading Download Jobs...` (`aria-busy="true"`). | Wait for the initial list response to resolve. |
| **Backend unreachable at start** (`startup_error`) | Initial list command fails or rejects. | Header bar is visible. Input bar stays disabled. Main queue region shows a centered bordered card (`max-width: 440px`, `role="alert"`) with heading `Could not connect to the downloader`, body `The background service did not respond at startup.`, optional returned error detail in a subtle monospace block (`--bg-subtle`), and primary button `Retry connection` (changes to `Retrying...` and disables while re-running the initial list command). | Click `Retry connection` (or press `Enter`) to re-attempt startup load, or close the window. |
| **Empty queue** (`empty`) | Initial load succeeded and snapshot contains 0 **Download Jobs**. | Header bar and enabled, focused Input bar. Main queue region shows a centered card (`max-width: 440px`, `--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`, `padding: 24px`) with heading `No Download Jobs yet` and body `Paste an Article URL above and select Download to save its Slides to a folder.` If the backend supplies a default download root (see Backend request 1), show one muted monospace line beneath it: `Saves to <path>`. | Paste an **Article** URL and press `Enter` or select `Download`. |
| **Populated queue** (`populated`) | Snapshot contains 1 or more **Download Jobs**. | Header bar and enabled Input bar. Inside the Main queue region: a `32px` section header strip showing `Download Jobs` (`<h2>`) plus total count (such as `3`) on the left and non-zero status counts joined by `, ` on the right (`{count} active` for `queued`, `resolving`, and `downloading` combined; `{count} completed`; `{count} failed`), directly above a rounded card container (`--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`) holding `<ul role="list">` of **Download Job** rows separated by `1px solid var(--border-subtle)`. | Watch progress, copy saved folder paths from completed rows, scroll the list, or submit another **Article** URL. |

#### Download Job row layout and metadata selection

Each **Download Job** renders as a `<li role="listitem">` with `padding: 12px 16px` and three compact vertical rows:

1. **Row 1 (Title and status):** Left side holds the **Article** title (`text-row-title`, `flex: 1`, `min-width: 0`). Title priority is: (1) trimmed `metadata.title`, (2) `Article #{id}` if `articleId` is known, (3) submitted URL if known, (4) the status fallback title from the wording table. Right side holds the explicit status badge (`text-badge`, `flex-shrink: 0`).
2. **Row 2 (Secondary metadata):** Horizontal wrapping strip (`gap: 6px 8px`, `margin-top: 4px`, `text-meta`) showing artist text, a middot separator (`·`, `aria-hidden="true"`), the compact language pill, and the numeric **Article** ID (`#123456`, tabular numerals) when available.
   - **Displayed metadata:** Show `title`, `artists` (falling back to `groups`), and `language`.
   - **Omitted metadata:** Do not show `parodies`, `characters`, `tags`, `category`, or `groups` (when `artists` is non-empty) inside queue rows. Issue #3 parses those fields for naming templates and **Metadata Sidecars** in later issues; omitting them from queue rows keeps rows dense and scannable.
3. **Row 3 (Progress or outcome):** Full-width strip (`margin-top: 8px`) tailored to the job status.

#### All five Download Job row states

| Status | Status badge (colors) | Row 1 (Title) | Row 2 (Metadata) | Row 3 (Progress or outcome) | What the user can do next |
| --- | --- | --- | --- | --- | --- |
| **`queued`** | `Queued` (`--status-queued-bg` / `--status-queued-text`) | Resolved **Article** title if already present; otherwise `Article #<id>`, submitted URL, or `Pending Article`. | Resolved metadata if present; otherwise `Waiting to fetch Article metadata` (`--text-muted`). | Empty `4px` progress track (`--progress-track`, 0% fill) paired with right-aligned text `Waiting in queue` (`--text-muted`). | Wait for the job to start, or submit another URL. |
| **`resolving`** | `Resolving` (`--status-active-bg` / `--status-active-text`) | Resolved title if present; otherwise `Article #<id>`, submitted URL, or `Resolving Article`. | Resolved metadata if present; otherwise `Fetching Article metadata and Slide Sequence...` (`--text-secondary`). | `4px` indeterminate progress bar (sliding `--progress-fill` on `--progress-track`; static stripe under reduced motion) paired with right-aligned text `Resolving Article...`. | Wait while metadata and the **Slide Sequence** resolve, or submit another URL. |
| **`downloading` (total unknown)** | `Downloading` (`--status-active-bg` / `--status-active-text`) | Resolved **Article** title (or pre-resolution fallback). | Artist, language pill, and `#<id>`. | `4px` indeterminate progress bar paired with right-aligned tabular text: `Starting download...` when 0 **Slides** completed, `1 Slide downloaded` when 1, or `{completed} Slides downloaded` when 2 or more. Never show `0 / 0`, `0%`, or `NaN%`. | Watch **Slides** increment, or submit another URL. |
| **`downloading` (total known)** | `Downloading` (`--status-active-bg` / `--status-active-text`) | Resolved **Article** title. | Artist, language pill, and `#<id>`. | `4px` determinate progress bar (`width: {percent}%`, `--progress-fill` on `--progress-track`) paired with right-aligned tabular text (`min-width: 148px`): `{completed} / {total} Slides · {percent}%` (singular `1 / 1 Slide · 100%` when total is 1). Clamp `completed` to `[0, total]` and compute `percent = Math.floor((completed / total) * 100)` so `99 / 100` never displays `100%` prematurely. | Watch live progress toward completion, or submit another URL. |
| **`completed`** | `Completed` (`--status-done-bg` / `--status-done-text`) | Resolved **Article** title. | Artist, language pill, and `#<id>`. | Replace the progress bar with a two-part outcome strip. Left side (`flex: 1`, `min-width: 0`): `Saved to` label (`--text-secondary`) plus full unmodified folder path inside `<code class="saved-path">` (`--bg-subtle`, `padding: 2px 6px`, `--radius-sm`, `user-select: all`, `overflow-wrap: anywhere`) so one click selects the exact path for `Ctrl+C`. Fallback if backend omits destination path: `Saved to default downloads folder` in `--text-secondary`. Right side (`flex-shrink: 0`): `{count} Slides` (singular `1 Slide`), tabular numerals, `--text-secondary`. | Click the path and press `Ctrl+C` to open it in File Explorer, or submit another URL. |
| **`failed`** | `Failed` (`--status-failed-bg` / `--status-failed-text`) | Resolved **Article** title if available; otherwise `Article #<id>`, submitted URL, or `Unresolved Article`. | Resolved metadata if available; otherwise submitted URL (if different from Row 1) or omitted. | Inline callout box (`background: var(--status-failed-bg)`, `border-left: 3px solid var(--status-failed-border)`, `padding: 6px 10px`, `--radius-sm`): plain-language error message in `--status-failed-text` (`weight: 500`), trailing monospace error code pill (`--bg-card`, `1px solid var(--status-failed-border)`, `--status-failed-text`, omitted when code is empty), and partial progress note when `completed > 0` (`Stopped after {completed} of {total} Slides` when total known; `Stopped after 1 Slide` or `Stopped after {completed} Slides` when total unknown). | Read the failure reason and submit the URL again later if the cause is transient. (No Retry or Remove buttons in Part 1.) |

---

### 4. Content edge cases

- **Long titles:** Cap visible title lines to 2 (`display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden`) with `overflow-wrap: anywhere` and `dir="auto"`. Put the complete unmodified title string in the HTML `title` attribute for hover inspection; screen readers still read the complete DOM text. Two lines keep bracketed CJK anthology prefixes from hiding the real title while bounding row height.
- **Missing or many artists:** Follow the spec hierarchy (`Artists` to `Groups` to `Unknown`) using English interface wording:
  1. Filter empty or whitespace-only names.
  2. If `artists` has 1 or 2 names, join with `, `.
  3. If `artists` has more than 2 names, show the first 2 joined by `, ` followed by ` (+{n} more)` (for example, `Artist A, Artist B (+3 more)`), and place the full comma-separated list in the `title` attribute.
  4. If `artists` is empty and `groups` is non-empty, display `groups` using the same rule, with `title="Group: <full list>"`.
  5. If both `artists` and `groups` are empty, display `Unknown artist` in `--text-muted`.
- **Language mapping and unrecognized language:** Normalize language codes case-insensitively before lookup:
  1. Map the 12 core BCP 47 primary codes from Issue #1 directly: `ja` to `Japanese`, `en` to `English`, `zh` to `Chinese`, `ko` to `Korean`, `es` to `Spanish`, `ru` to `Russian`, `pt` to `Portuguese`, `fr` to `French`, `th` to `Thai`, `vi` to `Vietnamese`, `it` to `Italian`, `de` to `German`.
  2. For other valid BCP 47 codes (such as `pl`, `id`, `zh-TW`, `pt-BR`), resolve with `new Intl.DisplayNames(["en"], { type: "language" }).of(code)` inside a `try` block.
  3. If the language is missing, empty, `und`, `unknown`, or fails BCP 47 resolution (or `Intl.DisplayNames` returns the raw code unchanged), display `Unknown` inside the neutral language pill (`--bg-subtle`, `1px solid var(--border-subtle)`, `--text-secondary`). When a non-empty unrecognized value was supplied, attach `title="Unrecognized language: <raw>"` and `aria-label="Language: Unknown (<raw>)"` so no raw malformed string widens the badge while keeping diagnostic info accessible.
- **Korean, Japanese, and Chinese text:**
  - Append native Windows CJK UI fonts (`"Malgun Gothic"`, `"Yu Gothic UI"`, `"Microsoft YaHei UI"`) right after `"Segoe UI Variable Text", "Segoe UI"` in both UI and monospace font stacks so Korean Hangul, Japanese Kana/Kanji, and Chinese Hanzi never fall back to mismatched bitmap glyphs.
  - Set `line-height: 21px` (`1.5`) on `text-row-title` (`14px`) and `line-height: 18px` (`1.5`) on `text-meta` (`12px`) so Hangul bottom consonants and tall Kanji glyphs never clip vertically inside 2-line truncation.
  - Use `word-break: normal; overflow-wrap: anywhere;` so space-free Japanese and Chinese titles wrap smoothly at character boundaries while Korean and English titles prefer breaking at spaces first.
  - Set `lang={validBcp47Code}` on the title element whenever `language` is a valid BCP 47 tag so DirectWrite selects the locale-appropriate CJK glyph variant and screen readers pick the right pronunciation table.
  - Set `dir="auto"` on the title and artist elements so stray bidirectional characters in metadata cannot reorder adjacent badges or **Slide** counts.

---

### 5. Accessibility (WCAG 2.1 AA)

#### Semantic structure and focus order

- Use one `<header>` (`<h1>`), one `<main>`, one `<section aria-label="Add Article URL">` containing the submission `<form>`, and one `<section aria-labelledby="queue-heading">` (`<h2 id="queue-heading">`). When the window is in `booting`, `startup_error`, or `empty` states, keep `<h2 id="queue-heading" class="sr-only">Download Jobs</h2>` in the DOM so heading levels never jump from `h1` to `h3`.
- **Tab sequence in `empty` and `populated` states:**
  1. `#article-url-input` (labeled by visible `<label htmlFor="article-url-input">Article URL</label>`)
  2. `Download` button (automatically skipped when disabled)
  3. Main queue scroll container (`tabIndex={0}`, `aria-label="Download Jobs list"`, present only in `populated` state so keyboard users can scroll long lists with arrow keys, `PageUp`, and `PageDown`)
- **Tab sequence in `startup_error` state:**
  1. `Retry connection` button
- **Focus indicator:** Never suppress focus outlines. Apply `:focus-visible { outline: 2px solid var(--focus-ring); outline-offset: 2px; }` on inputs, buttons, and the scrollable list container.

#### ARIA labels and live announcements

- Link `#article-url-input` via `aria-describedby` to the helper caption id when valid, or to the inline error id (`role="alert"`) when invalid, toggling `aria-invalid="true"` on rejection.
- On every progress bar (`queued`, `resolving`, `downloading`), set `role="progressbar"` and `aria-label="Download progress for <title or fallback>"`:
  - **Determinate (`queued` and known-total `downloading`):** set `aria-valuemin="0"`, `aria-valuemax={total || 100}`, `aria-valuenow={clampedCompleted}`, and `aria-valuetext` (for example, `"18 of 45 Slides, 40%"`).
  - **Indeterminate (`resolving` and unknown-total `downloading`):** omit `aria-valuenow`, `aria-valuemin`, and `aria-valuemax`, and set `aria-valuetext` (for example, `"Resolving Article"` or `"12 Slides downloaded, total unknown"`).
- **Live region throttling:** Never put `aria-live` on the **Download Job** list or on visible progress numbers, because `4` to `10 Hz` snapshot updates would flood NVDA and Windows Narrator. Use **one visually hidden polite live region** (`role="status"`, `aria-live="polite"`, `aria-atomic="true"`) with these exact rules:
  1. **Immediate (never throttled):** Job added on submit (`sr.jobAdded`), job enters `completed` (`sr.completedOne`, `sr.completedMany`, or `sr.completedNoCount`), job enters `failed` (`sr.failed`).
  2. **Throttled known-total progress:** Announce per job only when crossing `25%`, `50%`, or `75%` AND at least `10 seconds` have elapsed since the previous progress announcement for that job (`sr.progressKnownOne` or `sr.progressKnownMany`).
  3. **Throttled unknown-total progress:** Announce per job at most once every `15 seconds` when `completed` has increased since the last announcement (`sr.progressUnknownOne` or `sr.progressUnknownMany`).
  4. **Silent micro-transitions:** Do not announce transitions between `queued`, `resolving`, and `downloading` at 0%.
- Keep `role="alert"` exclusively for immediate error events: rejected URL submission and startup backend-unreachable card.

#### High contrast and reduced motion

- **Non-color state cues:** Every status uses an explicit English word badge; `failed` rows add a `3px` left border and dedicated error callout box; `completed` rows show the saved location text.
- **Windows Forced Colors (`@media (forced-colors: active)`):** Preserve `1px solid ButtonText` on inputs, buttons, badges, and progress tracks, and paint the progress fill and `:focus-visible` outline with `Highlight`.
- **Reduced motion (`@media (prefers-reduced-motion: reduce)`):**
  - Set `--duration-fast: 0ms` and `--duration-normal: 0ms`.
  - Stop spinner rotation on `Adding...` (text remains visible).
  - Replace the animated indeterminate progress bar with a static `45deg` diagonal stripe pattern (`repeating-linear-gradient(45deg, var(--progress-fill) 0 6px, var(--progress-track) 6px 12px)`) so indeterminate state remains visually distinct from 0% and 100% with zero motion.

---

### 6. Visual direction and design tokens

Follow the Windows system light or dark preference automatically with `color-scheme: light dark` on `:root` and `@media (prefers-color-scheme: dark)` overrides. Do not add a manual theme toggle in Part 1. Aim for a calm, dense, native Windows 11 utility with restrained blue accents and zero decorative imagery.

#### Typography tokens

- `--font-sans`: `"Segoe UI Variable Text", "Segoe UI", "Malgun Gothic", "Yu Gothic UI", "Microsoft YaHei UI", sans-serif`
- `--font-mono`: `"Cascadia Mono", "Consolas", "Malgun Gothic", "Yu Gothic UI", "Microsoft YaHei UI", monospace`

| Token | Size | Line height | Weight | Extra | Usage |
| --- | --- | --- | --- | --- | --- |
| `text-title` | `15px` (`0.9375rem`) | `20px` | `600` | `letter-spacing: -0.01em` | Header app title (`<h1>`) |
| `text-row-title` | `14px` (`0.875rem`) | `21px` | `600` | `-webkit-line-clamp: 2` | **Article** title in row; card headings |
| `text-body` | `13px` (`0.8125rem`) | `18px` | `400` (`500` on buttons) | `font-family: var(--font-sans)` | URL input, buttons, empty and error body |
| `text-meta` | `12px` (`0.75rem`) | `18px` | `400` (`500` on errors) | `font-variant-numeric: tabular-nums` | Labels, helper text, artist, counts, saved path, error message |
| `text-badge` | `11px` (`0.6875rem`) | `16px` | `600` | `letter-spacing: 0.01em` | Status badges, language pills, error code tags |

#### Spacing, radius, and motion tokens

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
| `--text-secondary` | `#4B5563` | `#B8C0CC` | On `--bg-card`: `7.56:1` / `8.57:1`; on `--bg-window`: `6.87:1` / `9.49:1` | Artists, language pill text, helper text, counts |
| `--text-muted` | `#596370` | `#939DAB` | On `--bg-card`: `6.10:1` / `5.73:1`; on `--bg-window`: `5.54:1` / `6.34:1` | Placeholder text, `Unknown artist`, `#id`, queued hint |
| `--border-subtle` | `#E2E6EC` | `#313744` | Structural divider (decorative) | Row dividers, header divider, card outlines |
| `--border-control` | `#858E9B` | `#6B7485` | On `--bg-card`: `3.31:1` / `3.34:1`; on `--bg-window`: `3.01:1` / `3.70:1` | Text input border (meets WCAG 1.4.11 non-text `>= 3.0:1`) |
| `--accent` | `#005FB8` | `#60A5FA` | With `--accent-text`: `6.31:1` / `7.36:1` | Primary `Download` and `Retry connection` buttons |
| `--accent-hover` | `#004E98` | `#7CB7FF` | With `--accent-text`: `8.26:1` / `8.98:1` | Primary button hover state |
| `--accent-text` | `#FFFFFF` | `#0B1220` | On `--accent`: `6.31:1` / `7.36:1` | Text inside filled primary buttons |
| `--focus-ring` | `#005FB8` | `#7CB7FF` | On `--bg-card`: `6.31:1` / `7.54:1`; on `--bg-window`: `5.73:1` / `8.35:1` | `2px` `:focus-visible` outline |
| `--progress-track` | `#DFE4EC` | `#343B48` | Track background | Progress bar background track |
| `--progress-fill` | `#005FB8` | `#60A5FA` | On `--progress-track`: `4.94:1` / `4.43:1`; on `--bg-card`: `6.31:1` / `6.19:1` | Active determinate and indeterminate progress fill |
| `--status-queued-bg` | `#ECEFF3` | `#2D323D` | Badge background | `Queued` badge fill |
| `--status-queued-text` | `#374151` | `#D1D5DB` | On `--status-queued-bg`: `8.94:1` / `8.72:1` | `Queued` badge text |
| `--status-active-bg` | `#E8F2FC` | `#1A2B42` | Badge background | `Resolving` and `Downloading` badge fill |
| `--status-active-text` | `#004B91` | `#93C5FD` | On `--status-active-bg`: `7.68:1` / `7.93:1` | `Resolving` and `Downloading` badge text |
| `--status-done-bg` | `#E6F4EA` | `#163024` | Badge background | `Completed` badge fill |
| `--status-done-text` | `#136535` | `#6EE7A8` | On `--status-done-bg`: `6.29:1` / `9.21:1` | `Completed` badge text |
| `--status-failed-bg` | `#FDECEC` | `#3B1B1E` | Badge and callout background | `Failed` badge and row error callout background |
| `--status-failed-text` | `#B42318` | `#FCA5A5` | On `--status-failed-bg`: `5.76:1` / `8.13:1`; on `--bg-window`: `5.97:1` / `9.17:1` | `Failed` badge, inline submit error, row error text |
| `--status-failed-border` | `#D92D20` | `#F87171` | On `--bg-card`: `4.83:1` / `5.69:1`; on `--status-failed-bg`: `4.23:1` / `5.58:1` | Invalid input border and `3px` failed-row callout accent |
| `--disabled-bg` | `#E5E7EB` | `#2B303A` | Disabled button fill | Disabled primary button background |
| `--disabled-text` | `#5B6472` | `#949EAE` | On `--disabled-bg`: `4.83:1` / `4.89:1` | Disabled primary button label |

*(Reserved for Part 2 hold banners: `--status-warn-bg` `#FEF4E2` / `#382914` and `--status-warn-text` `#8A4B00` / `#FCD34D`, contrast `6.24:1` / `9.74:1`.)*

---

### 7. Centralized interface wording table

Keep all user-visible and screen-reader strings in one TypeScript module matching these exact English keys and templates so future localization touches only one file.

| Key | Where shown | Exact English text |
| --- | --- | --- |
| `app.title` | Window title bar and header `<h1>` | `HentaiPaw Downloader` |
| `input.label` | Visible label above URL input | `Article URL` |
| `input.placeholder` | URL input placeholder | `https://hentaipaw.com/articles/123456` |
| `input.helper` | Helper caption below URL input when valid | `Paste an Article URL and press Enter to start a Download Job.` |
| `input.submit` | Primary submit button (idle) | `Download` |
| `input.submitting` | Primary submit button (pending submit) | `Adding...` |
| `boot.loading` | Main region while initial list command runs | `Loading Download Jobs...` |
| `boot.error.title` | Startup error card heading | `Could not connect to the downloader` |
| `boot.error.body` | Startup error card body | `The background service did not respond at startup.` |
| `boot.error.retry` | Startup error recovery button (idle) | `Retry connection` |
| `boot.error.retrying` | Startup error recovery button (pending retry) | `Retrying...` |
| `empty.title` | Empty state card heading | `No Download Jobs yet` |
| `empty.body` | Empty state card body | `Paste an Article URL above and select Download to save its Slides to a folder.` |
| `empty.saveRootHint` | Empty state hint (only when backend supplies default folder) | `Saves to {path}` |
| `queue.heading` | Queue section `<h2>` | `Download Jobs` |
| `queue.summaryActive` | Queue header summary segment (when active > 0) | `{count} active` |
| `queue.summaryCompleted` | Queue header summary segment (when completed > 0) | `{count} completed` |
| `queue.summaryFailed` | Queue header summary segment (when failed > 0) | `{count} failed` |
| `queue.listAriaLabel` | Scrollable queue list `aria-label` | `Download Jobs list` |
| `status.queued` | Status badge | `Queued` |
| `status.resolving` | Status badge | `Resolving` |
| `status.downloading` | Status badge | `Downloading` |
| `status.completed` | Status badge | `Completed` |
| `status.failed` | Status badge | `Failed` |
| `row.articleIdFallback` | Row 1 title before metadata resolves (when ID known) | `Article #{id}` |
| `row.pendingTitle` | Row 1 title when `queued` with no ID or URL | `Pending Article` |
| `row.resolvingTitle` | Row 1 title when `resolving` with no ID or URL | `Resolving Article` |
| `row.downloadingTitle` | Row 1 title when `downloading` with no title, ID, or URL | `Downloading Article` |
| `row.completedTitle` | Row 1 title when `completed` with no title, ID, or URL | `Completed Article` |
| `row.unresolvedFailedTitle` | Row 1 title when `failed` with no ID or URL | `Unresolved Article` |
| `row.queuedMeta` | Row 2 text when `queued` before metadata resolves | `Waiting to fetch Article metadata` |
| `row.resolvingMeta` | Row 2 text when `resolving` before metadata resolves | `Fetching Article metadata and Slide Sequence...` |
| `row.artistUnknown` | Row 2 artist when both `artists` and `groups` are empty | `Unknown artist` |
| `row.artistOverflow` | Row 2 artist suffix when more than 2 names exist | `{first}, {second} (+{remaining} more)` |
| `row.groupTooltip` | `title` attribute when falling back to `groups` | `Group: {groups}` |
| `row.languageUnknown` | Row 2 language pill when missing or unrecognized | `Unknown` |
| `row.languageUnknownTooltip` | `title` attribute when a raw unrecognized language exists | `Unrecognized language: {raw}` |
| `progress.ariaLabel` | Progress bar `aria-label` | `Download progress for {title}` |
| `progress.queued` | Row 3 text when `queued` | `Waiting in queue` |
| `progress.resolving` | Row 3 text when `resolving` | `Resolving Article...` |
| `progress.starting` | Row 3 text when `downloading`, total unknown, 0 Slides | `Starting download...` |
| `progress.unknownOne` | Row 3 text when `downloading`, total unknown, 1 Slide | `1 Slide downloaded` |
| `progress.unknownMany` | Row 3 text when `downloading`, total unknown, >= 2 Slides | `{completed} Slides downloaded` |
| `progress.knownOne` | Row 3 text when `downloading`, total === 1 | `{completed} / 1 Slide · {percent}%` |
| `progress.knownMany` | Row 3 text when `downloading`, total >= 2 | `{completed} / {total} Slides · {percent}%` |
| `completed.savedLabel` | Row 3 prefix on `completed` row when path is known | `Saved to` |
| `completed.savedFallback` | Row 3 text on `completed` row when backend omits path | `Saved to default downloads folder` |
| `completed.slidesOne` | Row 3 count on `completed` row when count === 1 | `1 Slide` |
| `completed.slidesMany` | Row 3 count on `completed` row when count !== 1 | `{count} Slides` |
| `failed.stoppedKnown` | Row 3 partial count on `failed` row when completed > 0 and total known | `Stopped after {completed} of {total} Slides` |
| `failed.stoppedUnknownOne` | Row 3 partial count on `failed` row when completed === 1 and total unknown | `Stopped after 1 Slide` |
| `failed.stoppedUnknownMany` | Row 3 partial count on `failed` row when completed >= 2 and total unknown | `Stopped after {completed} Slides` |
| `failed.fallbackMessage` | Row 3 error summary when backend error message is blank | `Download failed with an unexpected error.` |
| `error.submitFallback` | Inline submit error when backend rejection message is blank | `Could not add this URL. Check the link and try again.` |
| `sr.jobAdded` | Polite live region on submit success | `Download Job added.` |
| `sr.progressKnownOne` | Polite live region on throttled milestone when total === 1 | `{title}: {completed} of 1 Slide, {percent}%.` |
| `sr.progressKnownMany` | Polite live region on throttled milestone when total >= 2 | `{title}: {completed} of {total} Slides, {percent}%.` |
| `sr.progressUnknownOne` | Polite live region on unknown-total interval when completed === 1 | `{title}: 1 Slide downloaded.` |
| `sr.progressUnknownMany` | Polite live region on unknown-total interval when completed >= 2 | `{title}: {completed} Slides downloaded.` |
| `sr.completedOne` | Polite live region on transition to `completed` when count === 1 | `Download completed: {title}, 1 Slide saved.` |
| `sr.completedMany` | Polite live region on transition to `completed` when count >= 2 | `Download completed: {title}, {count} Slides saved.` |
| `sr.completedNoCount` | Polite live region on transition to `completed` when count is 0 or unknown | `Download completed: {title}.` |
| `sr.failed` | Polite live region on transition to `failed` | `Download failed: {title}. {message}` |

---

### 8. Wireframes

#### Empty window (initial state after load)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                            [_][O][X]  |
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                                       |
+----------------------------------------------------------------------------+
| Article URL                                                                |
| +---------------------------------------------------------+ +------------+ |
| | https://hentaipaw.com/articles/123456                   | |  Download  | |
| +---------------------------------------------------------+ +------------+ |
| Paste an Article URL and press Enter to start a Download Job.              |
+----------------------------------------------------------------------------+
|                                                                            |
|                                                                            |
|                  +--------------------------------------+                  |
|                  |         No Download Jobs yet         |                  |
|                  |                                      |                  |
|                  |  Paste an Article URL above and      |                  |
|                  |  select Download to save its Slides  |                  |
|                  |  to a folder.                        |                  |
|                  +--------------------------------------+                  |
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
| Article URL                                                                |
| +=========================================================+ +------------+ |
| | https://example.com/not-an-article                      | |  Download  | |
| +=========================================================+ +------------+ |
| ! Invalid Article URL: expected /articles/{id}.                            |
+----------------------------------------------------------------------------+
| Download Jobs  6                          3 active, 1 completed, 1 failed  |
| +------------------------------------------------------------------------+ |
| | Article #984210                                             [ Queued ] | |
| | Waiting to fetch Article metadata                                      | |
| | [............................................]        Waiting in queue | |
| +------------------------------------------------------------------------+ |
| | Article #984209                                          [ Resolving ] | |
| | Fetching Article metadata and Slide Sequence...                        | |
| | [========....................................]    Resolving Article... | |
| +------------------------------------------------------------------------+ |
| | Sample Title With Unknown Total                        [ Downloading ] | |
| | Artist A, Artist B (+3 more) · [Japanese] · #984195                    | |
| | [.............========.......................]     7 Slides downloaded | |
| +------------------------------------------------------------------------+ |
| | 봄날의 스케치북 (Korean Long Title Example)            [ Downloading ] | |
| | Unknown artist · [Korean] · #984188                                    | |
| | [##################..........................]  18 / 45 Slides · 40%   | |
| +------------------------------------------------------------------------+ |
| | Quiet Harbor Sketches                                    [ Completed ] | |
| | Studio North · [Unknown] · #984102                                     | |
| | Saved to [C:\Downloads\[Studio North] Quiet Harbor...]       32 Slides | |
| +------------------------------------------------------------------------+ |
| | Broken Mirror Anthology                                     [ Failed ] | |
| | Artist C · [English] · #984077                                         | |
| | |! Server returned HTTP 404. [NOT_FOUND]                               | |
| | |  Stopped after 12 of 45 Slides                                       | |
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
| Article URL                                                                |
| +---------------------------------------------------------+ +------------+ |
| | (disabled)                                              | |  Download  | |
| +---------------------------------------------------------+ +------------+ |
| Paste an Article URL and press Enter to start a Download Job.              |
+----------------------------------------------------------------------------+
|                                                                            |
|                 +----------------------------------------+                 |
|                 |  Could not connect to the downloader   |                 |
|                 |                                        |                 |
|                 |  The background service did not        |                 |
|                 |  respond at startup.                   |                 |
|                 |                                        |                 |
|                 |  [ backend IPC unavailable           ] |                 |
|                 |                                        |                 |
|                 |          [ Retry connection ]          |                 |
|                 +----------------------------------------+                 |
|                                                                            |
+----------------------------------------------------------------------------+
```

---

### 9. Backend requests

The Part 1 backend data contract covers job status, **Slide** progress, failure code and message, and resolved **Article** metadata. Adding the four items below improves the Part 1 experience; each lists an exact fallback so the frontend runs even if the backend ships without it.

1. **Resolved destination folder path on each Download Job (and optional default download root on initial list).**
   - **Why:** Part 1 requires telling the user where the **Slides** were saved, and folder naming rules change in Issue #9, so the UI must never construct paths client-side.
   - **Fallback without it:** On `completed` rows, display `Saved to default downloads folder` (`completed.savedFallback`). On the empty screen, omit `empty.saveRootHint`.
2. **Stable job identifier, numeric `articleId` (or submitted URL), and deterministic newest-first ordering from job creation.**
   - **Why:** Unresolved `queued`, `resolving`, and early `failed` rows need an identifiable label before **Article** metadata loads, and React needs a stable list key across snapshot updates.
   - **Fallback without it:** Keep a transient client-side correlation between the last submitted URL and a newly added row when submit returns; display `Pending Article`, `Resolving Article`, or `Unresolved Article` when neither ID nor URL is present, and render rows in the snapshot's native array order.
3. **Monotonic snapshot `revision` on list responses, submit responses, and snapshot events.**
   - **Why:** Prevents a slower `submit` command response from overwriting a fresher snapshot event emitted concurrently.
   - **Fallback without it:** Track a local counter incremented on every snapshot event; if an event arrives while `submit` is pending, discard the `submit` response payload and keep the event's snapshot.
4. **Structured machine-readable error codes on submit rejections (in addition to failed jobs).**
   - **Why:** Lets the UI keep wording consistent across invalid URLs, unsupported URL types, and duplicate submissions while still surfacing raw details.
   - **Fallback without it:** Render the backend's rejection message string verbatim inside the inline error alert, falling back to `error.submitFallback` only when the string is empty.

---

### 10. Observable behavior checklist (for Seam 2 tests)

Turn each item into an automated test driving `<App />` against an in-memory stateful `BackendAdapter`.

#### Startup and empty state
- [ ] Shows `Loading Download Jobs...` and disables the URL input and `Download` button while the initial list command is pending.
- [ ] On initial list failure, renders `Could not connect to the downloader`, shows the error detail, focuses `Retry connection`, and keeps the URL input disabled.
- [ ] Clicking `Retry connection` disables the button (`Retrying...`), re-invokes the list command, and on success transitions to the empty or populated state and moves focus to `#article-url-input`.
- [ ] When initial load returns zero jobs, displays `No Download Jobs yet` and focuses `#article-url-input`.

#### Submission flow
- [ ] `Download` button stays disabled when `#article-url-input` is empty or contains only whitespace; pressing `Enter` makes zero submit calls.
- [ ] Any non-empty trimmed string (including local test server URLs such as `http://127.0.0.1:8080/articles/1`) is passed trimmed to the backend submit command without client-side hostname rejection.
- [ ] Submitting by clicking `Download` or pressing `Enter` keeps the input `readOnly`, changes the button to `Adding...`, disables duplicate submissions while pending, and sets `aria-busy="true"` on the form.
- [ ] On submit success, clears `#article-url-input`, preserves focus in `#article-url-input`, displays the new **Download Job** at the top of the list, scrolls the queue region to the top, and announces `Download Job added.` in the polite live region.
- [ ] On submit rejection, keeps the typed text in `#article-url-input`, keeps focus in `#article-url-input`, sets `aria-invalid="true"`, renders the backend error message in `role="alert"` linked via `aria-describedby`, does not clear the error when unrelated snapshot events arrive, and clears the error on the next edit (`onChange`) or `Escape`.
- [ ] Pasting text into `#article-url-input` does not trigger submission automatically.
- [ ] Pressing `Ctrl+L` focuses `#article-url-input` and selects its text when the input is enabled.

#### Download Job states and progress
- [ ] Renders `Queued`, `Resolving`, `Downloading`, `Completed`, and `Failed` badges and updates rows live when snapshot events arrive.
- [ ] While `resolving` or `downloading` with unknown total, renders an indeterminate `role="progressbar"` with no `aria-valuenow` and displays `Resolving Article...`, `Starting download...`, `1 Slide downloaded`, or `{completed} Slides downloaded` (never `0 / 0`, `0%`, or `NaN%`).
- [ ] While `downloading` with known total, renders a determinate `role="progressbar"` with `aria-valuenow` and `aria-valuemax`, computes percentage with `Math.floor` (so `99 / 100` shows `99%`), and displays `{completed} / {total} Slides · {percent}%`.
- [ ] On `completed`, removes the progress bar, displays the Slide count, and shows either `Saved to <full path>` (unmodified selectable text) or `Saved to default downloads folder` when the backend omits the path.
- [ ] On `failed`, renders the error message, error code, and partial progress (`Stopped after {completed} of {total} Slides`) when `completed > 0`, with no Retry or Remove buttons.

#### Content edge cases and accessibility
- [ ] Displays up to 2 artists joined by `, `, appends `(+N more)` when more than 2 artists exist, falls back to `groups` when `artists` is empty, and shows `Unknown artist` when both are empty.
- [ ] Maps known BCP 47 codes (`ja`, `ko`, `en`, `zh`, and other valid BCP 47 tags via `Intl.DisplayNames`) to English names, and displays `Unknown` with `title="Unrecognized language: <raw>"` when a raw unrecognized value is supplied.
- [ ] Renders Korean, Japanese, and Chinese titles without clipping or horizontal overflow, sets `lang` on the title element for valid BCP 47 codes, and exposes the complete untruncated title in the `title` attribute.
- [ ] Rapid `4` to `10 Hz` progress snapshots update visible numbers immediately without emitting per-tick screen-reader announcements, announcing only on submit, throttled milestones (`25%`, `50%`, `75%` with `>= 10s` spacing or `>= 15s` when unknown), completion, and failure.

---

## Part 2: Keep room for (later issues)

Do not build any of the items below in Issue #3. Keep the Part 1 container hierarchy intact so each later feature drops into an existing slot without reworking layout structure.

### Layout attachment map

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader        [ Clearance: Ready ] [ Watch: OFF ] [Settings] |
|                             ^-- Header right slot (#5, #20, #4)            |
+----------------------------------------------------------------------------+
| Article URL (multi-line text and browser drop target in #13)               |
| [ Paste Article or Listing URLs...                        ] [  Download  ] |
+----------------------------------------------------------------------------+
| [!] Clearance required: Verify to resume. [ Verify ]  <-- Banner slot (#8) |
+----------------------------------------------------------------------------+
| [All] [Active / Queued] [Completed] [Failed] [Search...] [Clear]  (#14,#12)|
| +------------------------------------------------------------------------+ |
| | [Thumb] Title of Article                            [Status] [Actions] | |
| | [48x68] Artist · [Language] · #123456                                  | |
| | ^-- #14 local cover thumbnail                      #7, #14 actions --^ | |
| |         [===============......................]  18 / 45 Slides · 40%  | |
| +------------------------------------------------------------------------+ |
+----------------------------------------------------------------------------+
| Modal dialog layer: Settings (#4,#9,#10,#11,#15,#19),                      |
| Listing selection window (#16,#17,#18), Duplicate prompt (#12)             |
+----------------------------------------------------------------------------+
```

### Placement rules by feature

| Later feature | Issues | Where it attaches | Structural guardrail for Part 1 |
| --- | --- | --- | --- |
| **Header status badges** | #5, #20 | Right-aligned flex group inside the fixed `44px` Header bar: **Clearance Session** badge, Clipboard Watch ON/OFF toggle, and Settings button. | Keep the right side of the Header bar as an open flex slot; do not center the `<h1>` title. |
| **Queue-level banners** | #8 | Dedicated non-scrolling banner stack directly between the Input bar and the Main queue region (shows `Clearance required` and `Network blocked` holds). | Keep Input bar and Main queue region as separate flex siblings so banners insert cleanly between them without overlapping rows. |
| **Status tabs and search** | #14, #12 | Replaces the `32px` queue header strip directly above the **Download Job** card container: status filter tabs (`All`, `Active / Queued`, `Completed`, `Failed`) on the left, local search input and `Clear Completed List` button on the right. | Keep the queue header strip as its own container outside the `<ul role="list">` card. |
| **Row actions (and thumbnails)** | #7, #14 | Compact horizontal icon-button slot at the right end of Row 1 beside the status badge (`Open Folder/File`, `Copy Source URL`, `Pause/Resume`, `Retry` or `Start over`, `Cancel`, `Remove from List`). A `48 x 68px` local cover thumbnail inserts on the far left of the row flex container in Issue #14. | Structure each `<li>` as a horizontal flex container wrapping the 3-line text column (`flex: 1; min-width: 0`) so left thumbnails and right action buttons attach without rewriting row internals. |
| **Settings** | #4, #9, #10, #11, #15, #19 | Opened from the far-right Header bar button as a modal dialog above the main window. | Never add a sidebar or left navigation rail; keep the single-window queue layout intact. |
| **Listing selection window** | #16, #17, #18 | Triggered automatically when a **Listing** URL is submitted in the top Input bar (or dropped onto the window in #13); opens as a large modal dialog centered over the main window (the same modal layer also hosts the #12 duplicate `Skip` vs `Force Re-download` dialog). | Keep submission routing in the backend adapter response so a single submit action can later open a modal without changing the input bar structure. |
