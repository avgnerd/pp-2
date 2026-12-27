# Settings UX specification

- **대상 티켓:** Issue #4 (재시작 간 대기열·설정·완료 기록 유지), Issue #10 (**Metadata Sidecar**: `ComicInfo.xml`과 `info.json`)
- **상위 명세:** Issue #1
- **Shared baseline:** [main-window.md](./main-window.md) — inherit its window chrome, typography, spacing, radius, motion, CJK rules, color tokens, and approved Korean glossary table without duplicating them here.
- **Platform:** Windows 10 and Windows 11 desktop (Tauri v2, React, TypeScript, Tailwind CSS)
- **화면 문구 규칙:** 한국어(`<html lang="ko">`)를 쓴다. 상태와 결과 설명은 `합니다체`(`-습니다`, `-입니다`)로 쓰고, 사용자가 할 일을 안내할 때는 `~해 주세요`를 쓴다. `~할 수 있습니다`는 실제 가능 여부나 선택 사항을 말할 때만 쓴다. 그 밖의 `해요체`(`-해요`, `-하세요`)와 `-하십시오`는 쓰지 않는다. 버튼·제목·상태는 짧은 명사형으로 쓰고, 치환 값 뒤에는 받침에 따라 달라지는 조사(`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`)를 붙이지 않는다. 오류 문구는 원인을 확신할 수 없으면 단정하지 않으며, 엔진 오류 문구와 오류 코드는 영어 그대로 둔다.
- **도메인 용어:** 본 문서의 설명에는 `GLOSSARY.md`의 영어 용어(**Download Job**, **Article**, **Metadata Sidecar**, **Output Mode**)를 쓰고, 화면 문구에는 [main-window.md](./main-window.md#korean-display-terminology-glossary-mapping)의 확정 한국어 표시 용어(`다운로드 작업`, `작품`, `완료 기록`, `저장 형식`, `메타데이터 파일` 등)와 `downloadRoot`의 확정 표시 용어 **`저장 폴더`**(개별 **Download Job**의 `저장 위치:` / `outputFolder`와 구분)를 쓴다.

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

### 확장 가능한 묶음 배치와 `560 × 440` 최소 창 검증

설정은 전용 묶음 컨테이너(`<section aria-labelledby="settings-group-storage">`) 안에 세로 스택으로 쌓아, 후속 항목이 들어와도 창 너비·머리글·바닥글이나 기존 항목 배치를 다시 짜지 않게 한다.

- **묶음 1 — `저장` (`<h3 id="settings-group-storage">`):**
  - 묶음 제목 바로 아래에 `저장` 묶음 전체에 적용되는 범위 안내 문구(`#settings-storage-scope-help`)를 한 번만 둔다.
  - `<form id="settings-form" noValidate>` 안에 항목을 `display: flex; flex-direction: column; gap: 16px` 세로 스택으로 배치한다.
    1. **구현됨 (#4):** **`저장 폴더`** (`downloadRoot`) — 경로 입력란, `찾아보기...` 버튼, `download_root_*`·폴더 선택기 오류 자리.
    2. **예약 자리 (#9, 지금은 만들지 않음):** `저장 경로 이름 규칙` (입력란과 경로 미리보기). `저장 폴더` 바로 아래에 끼워 경로 관련 항목을 나란히 묶는다.
    3. **구현됨 (#10):** **`메타데이터 파일 저장`** (`metadataSidecars`) — 체크 상자와 짧은 설명.
    4. **예약 자리 (#11, 지금은 만들지 않음):** `저장 형식` (**Output Mode**).
    5. **일반 저장 오류 자리:** `storage_error`·알 수 없는 코드·IPC 실패 시 폼 맨 아래에 표시한다.
- **향후 형제 묶음 (지금은 만들지 않음):** `완료 기록`(#12), `동시 다운로드`(#15), `네트워크`(#19) 등은 같은 스크롤 본문 안에 형제 `<section>`으로 아래에 이어 붙인다.
- **`560 × 440` 최소 창에서의 배치:**
  - 대화상자는 너비 `520px`(내부 본문 가용 폭 `486px`), 최대 높이 `408px`로 열리며, 머리글(`53px`)과 기본 바닥글(`61px`)을 뺀 본문 가용 높이는 `292px`(상하 패딩 `16px` 제외 콘텐츠 높이 `260px`)이다.
  - 기본 `ready` 상태(오류 없음)의 `저장` 묶음 총 높이는 약 `217–236px`(`저장` 제목 `26px` + 묶음 범위 안내 2줄 `54px` + `저장 폴더` `61px` + 항목 간격 `16px` + `메타데이터 파일 저장` 2–3줄 `60–79px`)이므로 `560 × 440` 창에서도 스크롤 없이 한 화면에 모두 들어온다.
  - 저장 오류 상자나 `confirmingDiscard` 바닥글이 열려 높이가 넘치거나, 추후 #9(`저장 경로 이름 규칙`)가 추가되어 세로로 길어지더라도 본문(`overflow-y: auto`)만 세로 스크롤되고 머리글(`설정`, `×`)과 바닥글(`취소`/`저장`)은 고정된다. 모든 플렉스 자식에 `min-width: 0`을 유지해 가로 스크롤이나 버튼 찌그러짐이 생기지 않는다.

---

## 2. Settings states and lifecycle

Every state inside the Settings modal is mutually exclusive (except `confirmingDiscard`, which swaps the footer while keeping the `ready` body visible so the user can still see what they edited):

| State | When active | Dialog body | Dialog footer | Close triggers (`×`, `취소`, `Escape`, backdrop) |
| --- | --- | --- | --- | --- |
| **`loading`** | Modal just opened and initial `get_settings()` is pending. | Centered muted line `설정을 불러오는 중...` (`aria-busy="true"`, `padding: 24px 0`). | `취소` enabled; `저장` disabled. | Close immediately; ignore any late `get_settings()` settlement. |
| **`load_error`** | `get_settings()` rejected (`EngineError` or IPC failure). | Inline error block with primary Korean message (`role="alert"`), optional `문제 경로:` when `error.path` is present, secondary technical detail (`lang="en"`, outside alert), and primary button `다시 불러오기` (`min-width: 112px`, changes to `불러오는 중...` and disables while retrying). | `취소` enabled; `저장` disabled. | Close immediately. |
| **`ready` (clean)** | `get_settings()`가 성공했고 `draftDownloadRoot.trim() === saved.downloadRoot`이며 `draftMetadataSidecars === saved.metadataSidecars`일 때. | `저장` 묶음(묶음 범위 안내, `#settings-download-root-input`·`찾아보기...`, `#settings-metadata-sidecars-input` 체크 상자·설명). | `취소` 활성, `저장` 비활성. | 즉시 닫기. |
| **`ready` (dirty, savable)** | `isDirty`가 참이고(`저장 폴더` 또는 `메타데이터 파일 저장` 중 하나 이상 변경) `draftDownloadRoot.trim().length > 0`일 때. | 위와 같음. 마지막 저장이 거부되었으면 해당 오류 상자(`#settings-download-root-error` 또는 `#settings-save-error`)를 함께 표시. | `취소` 활성, `저장` 활성. | 바닥글에 `confirmingDiscard` 인라인 확인 막대 표시. |
| **`ready` (dirty, empty path)** | `draftDownloadRoot.trim() === ""`일 때(`메타데이터 파일 저장` 변경 여부와 무관). | 위와 같음. 묶음 범위 안내는 그대로 유지. | `취소` 활성, `저장` 비활성(`Enter` 무시). | 바닥글에 `confirmingDiscard` 인라인 확인 막대 표시. |
| **`picking`** | 네이티브 Windows 폴더 선택 창이 열려 `pick_download_root()` 응답을 기다리는 동안. | `#settings-download-root-input`은 `readOnly`(절대 `disabled` 금지), `찾아보기...`와 `#settings-metadata-sidecars-input`은 `disabled`, 폼은 `aria-busy="true"`. | `취소`, `저장`, `×` 모두 비활성. | 무시(폴더 선택 창이 끝날 때까지 반응 없음). |
| **`saving`** | `update_settings()` 응답을 기다리는 동안. | `#settings-download-root-input`은 `readOnly`, `찾아보기...`와 `#settings-metadata-sidecars-input`은 `disabled`, 폼은 `aria-busy="true"`. | `취소`, `×` 비활성. `저장`은 `저장 중...`과 `12px` 스피너로 바꾸고 비활성. | 무시(`update_settings()`가 끝날 때까지 반응 없음). |
| **`confirmingDiscard`** | `isDirty`가 참인 상태에서(`메타데이터 파일 저장`만 바꾼 경우 포함) 닫기를 시도했을 때. | 본문은 그대로 보이고 조작 가능. `저장 폴더`를 편집하거나 `메타데이터 파일 저장`을 전환하면 즉시 `confirmingDiscard`에서 빠져나옴. | 바닥글이 경고 막대로 바뀜: `저장하지 않은 변경 사항이 있습니다.` + `계속 편집`(초점) + `저장하지 않고 닫기`. | `Escape`나 `계속 편집`은 확인을 취소하고 `#settings-download-root-input`에 초점. `저장하지 않고 닫기`는 모든 임시 변경을 버리고 닫기. 배경 클릭은 무시. |

---

## 3. 편집, 메타데이터 파일 저장, 폴더 선택, 저장 실패, 미저장 확인

### `저장` 묶음 구조와 공통 적용 범위 안내

`<section aria-labelledby="settings-group-storage">` 안의 배치 순서:

1. **묶음 제목:** `<h3 id="settings-group-storage" class="text-row-title">저장</h3>` (`margin-bottom: 4px`).
2. **묶음 공통 범위 안내 (`#settings-storage-scope-help`):** 묶음 제목 바로 아래에 한 번만 둔다(`margin-bottom: 16px`, `text-meta`, `--text-secondary`).
   - 문구: `변경한 저장 설정은 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 설정을 유지합니다.`
   - **중복 금지와 영구 표시:** 기존 `저장 폴더` 항목 아래에 있던 개별 적용 범위 안내(`settings.downloadRoot.scopeHelp`)는 제거하고 이 묶음 공통 안내 하나로 통합한다. `저장 폴더`와 `메타데이터 파일 저장`(그리고 추후 들어올 #9 `저장 경로 이름 규칙`, #11 `저장 형식`) 모두 작업을 추가할 때 값이 고정되므로, 묶음 상단에서 한 번만 분명히 알려 주고 오류 문구로 덮어쓰지 않는다.
3. **폼 (`<form id="settings-form" noValidate>`):** 세로 플렉스 스택(`display: flex; flex-direction: column; gap: 16px`)으로 항목을 배치한다.

#### 항목 1: `저장 폴더` (`downloadRoot`)

1. **레이블:** `<label htmlFor="settings-download-root-input">저장 폴더</label>` (`text-meta`, weight `500`, `--text-secondary`, `margin-bottom: 6px`, `display: block; width: fit-content`).
2. **입력 행:** 가로 플렉스(`gap: 8px`, `align-items: center`):
   - **경로 입력란:** `<input id="settings-download-root-input" type="text" dir="ltr" spellCheck={false} autoComplete="off" autoCapitalize="off" title={draftDownloadRoot} />` (`flex: 1`, `min-width: 0`, `height: 36px`, `font-family: var(--font-mono)`, `text-body`, `padding: 0 11px`, `border: 1px solid var(--border-control)`, `--radius-md`; `aria-invalid="true"`일 때 `border: 2px solid var(--status-failed-border)`, `padding: 0 10px`).
   - **폴더 선택 버튼:** 보조 버튼 `찾아보기...` (`type="button"`, `height: 36px`, `min-width: 92px`, `white-space: nowrap`, `flex-shrink: 0`).
3. **항목 오류 자리 (`#settings-download-root-error`, `download_root_*` 거부 또는 폴더 선택 실패 시에만 표시):** 입력 행 바로 아래(`margin-top: 8px`)에 [main-window.md](./main-window.md#3-window-states-and-download-job-row-states)의 표준 `.callout` 실패 상자로 표시한다.

#### 항목 2: `메타데이터 파일 저장` (`metadataSidecars`)

`저장 폴더` 아래(추후 #9 `저장 경로 이름 규칙`이 들어올 자리를 사이에 두고 그 아래)에 네이티브 체크 상자 항목을 둔다. 설정 대화상자는 `저장` 버튼을 눌러야 일괄 반영되는 지연 저장 폼이므로, 즉시 반영을 뜻하는 토글 스위치 대신 Windows 폼 표준인 네이티브 `<input type="checkbox">`를 쓴다.

- **배치:** 가로 플렉스(`display: flex; align-items: flex-start; gap: 10px`).
  - **왼쪽 체크 상자:** `<input id="settings-metadata-sidecars-input" type="checkbox" checked={draftMetadataSidecars} disabled={busy} aria-describedby="settings-metadata-sidecars-help" />`
    - 크기 `16 × 16px`, `flex-shrink: 0`, `margin-top: 2px`(`20px` 줄 높이의 레이블 첫 줄과 세로 중앙 정렬), `accent-color: var(--accent)`.
    - 기본값은 켜짐(`true`, 백엔드 `get_settings()` 응답을 그대로 반영).
    - `picking`·`saving` 중에는 HTML `disabled`를 설정한다(체크 상자는 `readOnly`로 전환을 막을 수 없다. `picking` 시 초점은 대화상자로, `saving` 시 초점은 `readOnly`인 `#settings-download-root-input`으로 옮기므로 초점이 유실되지 않는다).
  - **오른쪽 텍스트 열 (`flex: 1; min-width: 0`):**
    - **항목 이름:** `<label htmlFor="settings-metadata-sidecars-input">메타데이터 파일 저장</label>` (`display: block; width: fit-content; cursor: pointer`, `text-body` `13px`, weight `500`, `--text-primary`; `busy` 중에는 `cursor: default`, `--text-secondary`로 낮추되 대비 `>= 4.5:1` 유지). 파일 이름은 넣지 않는다.
    - **짧은 설명 (`#settings-metadata-sidecars-help`):** 레이블 바로 아래(`margin-top: 2px`, `text-meta`, `--text-secondary`, `<label>` 바깥에 두어 접근 가능한 이름을 간결하게 유지하고 파일 이름 복사를 허용).
      - 문구: `완료된 작품 폴더마다 제목과 작가 같은 작품 정보를 ComicInfo.xml과 info.json으로 저장합니다. 이 파일을 지원하는 만화 리더나 미디어 서버에서 작품 정보를 볼 수 있습니다.`

#### 일반 저장 오류 자리 (`#settings-save-error`)

`storage_error`, 알 수 없는 미래 `ErrorCode`, 프런트엔드 IPC 실패처럼 특정 입력란(`저장 폴더`)의 잘못이 아닌 저장 실패가 발생하면 `<form id="settings-form">` 맨 아래(`메타데이터 파일 저장` 아래)에 표준 `.callout` 실패 상자를 표시한다.

### 변경 감지(`isDirty`)와 저장 가능(`canSave`) 조건

- `normalizedDownloadRoot = draftDownloadRoot.trim()`
- `isDirty = normalizedDownloadRoot !== saved.downloadRoot || draftMetadataSidecars !== saved.metadataSidecars`
- `canSave = isDirty && normalizedDownloadRoot.length > 0 && !saving && !picking`
- **`메타데이터 파일 저장`만 바꿨을 때:**
  - 저장된 값과 다르고 `normalizedDownloadRoot`가 비어 있지 않으면 `isDirty === true`, `canSave === true`가 되어 `저장` 버튼이 활성화된다.
  - 다시 원래 저장된 값으로 되돌리면(`저장 폴더`도 그대로일 때) `isDirty === false`, `canSave === false`가 되어 `저장` 버튼이 다시 비활성화된다.
- **편집 시 상태 정리:**
  - `#settings-download-root-input`의 `onChange`: `draftDownloadRoot`를 갱신하고, 표시 중인 오류(`#settings-download-root-error`·`#settings-save-error`)와 `aria-invalid`를 지우며, `confirmingDiscard` 상태이면 빠져나온다.
  - `#settings-metadata-sidecars-input`의 `onChange`: `draftMetadataSidecars`를 갱신하고, `confirmingDiscard` 상태이면 빠져나오며(초점은 체크 상자에 유지), 일반 저장 오류(`#settings-save-error`)는 지운다. 단, `저장 폴더` 항목 오류(`#settings-download-root-error`, `download_root_*` 또는 폴더 선택 실패)는 경로를 고치기 전까지 지우지 않는다.

### Very long paths

Windows paths can exceed 150 characters (deep Korean/CJK folder trees or UNC paths such as `\\NAS-01\Media\Archive\...`).

- `#settings-download-root-input` uses `min-width: 0; flex: 1; dir="ltr"` so arbitrarily long paths scroll horizontally inside the field without stretching the modal or squeezing `찾아보기...` at `560 x 440`.
- Setting `title={draftDownloadRoot}` on the input exposes the complete path on hover.
- Whenever `pick_download_root()` returns a path, programmatically place the caret at the end of `#settings-download-root-input` (`setSelectionRange(len, len)` and `scrollLeft = scrollWidth`) so the meaningful leaf folder name is immediately visible rather than only `C:\Users\...`.
- Any `error.path` shown in a rejection callout uses `<code class="path">` (`--font-mono`, `user-select: all`, `word-break: break-all`, `overflow-wrap: anywhere`) so long paths wrap cleanly inside the modal with zero horizontal scroll.

### Native folder picker (`pick_download_root()`)

1. Clicking `찾아보기...` enters `picking` state and invokes `pick_download_root()`. It does **not** save anything.
2. **Resolved with a path (`string`):**
   - `draftDownloadRoot`만 반환된 경로로 바꾸고, `draftMetadataSidecars`는 사용자가 바꿔 둔 값을 그대로 유지한다.
   - Clear any existing save/picker error, `aria-invalid`, and `confirmingDiscard`.
   - Exit `picking`, focus `#settings-download-root-input`, and scroll the input caret to the end. (Moving focus to the input lets screen readers immediately read the newly selected path and lets keyboard users press `Enter` to save.)
3. **Resolved with `null` (user cancelled the OS dialog):**
   - Leave `draftDownloadRoot`, dirty state, and any existing error untouched.
   - Exit `picking` and return focus to `찾아보기...`.
4. **Rejected (OS picker or IPC failure):**
   - Leave `draftDownloadRoot` unchanged.
   - `picking` 상태를 끝내고 인라인 오류 상자(`settings.picker.failed`: `폴더 선택 창을 열지 못했습니다. 경로를 직접 입력해 주세요.`)를 표시한다. 한국어 문구에만 `role="alert"`를 붙이고 선택적 영문 기술 상세(`lang="en"`)는 alert 바깥에 두며, 사용자가 경로를 직접 입력할 수 있도록 `#settings-download-root-input`으로 초점을 옮긴다. (입력한 경로 자체가 거부된 것은 아니므로 입력란에 `aria-invalid="true"`를 설정하지 않는다.)

### 저장(`update_settings`)과 실패 처리

1. `저장` 버튼을 누르거나 `#settings-download-root-input`에서 `Enter`를 누르면(`canSave`가 참이고 IME 조합 중이 아닐 때) 초점을 `#settings-download-root-input`으로 옮기고(`저장`이 비활성화될 때 초점이 떨어지지 않게 함), `saving` 상태로 들어가 `update_settings({ settings: { downloadRoot: draftDownloadRoot.trim(), metadataSidecars: draftMetadataSidecars } })`를 호출한다.
2. **성공 시:**
   - 설정 모달을 즉시 닫는다.
   - 메인 창의 `inert`를 해제하고 헤더의 `설정` 버튼으로 초점을 되돌린다.
   - 단일 공유 polite 알림 영역으로 `sr.settingsSaved`(`설정이 저장되었습니다.`)를 발화한다(4절 참조).
3. **거부 시 (`EngineError` 또는 프런트엔드 IPC 실패):**
   - 모달을 `ready` 상태로 열어 두고, 사용자가 입력한 `draftDownloadRoot` 원문과 `draftMetadataSidecars` 값을 모두 그대로 유지한다. `saved` 값은 바꾸지 않으므로 `isDirty`·`canSave`는 참을 유지한다.
   - 오류 성격에 따라 표시 자리·`aria-invalid`·초점을 구분한다:
     - **`download_root_*` 오류** (`download_root_not_absolute`, `download_root_not_a_folder`, `download_root_unavailable`, `download_root_not_writable` — `메타데이터 파일 저장`만 바꿨더라도 기존 `저장 폴더`가 그사이 접근 불가·쓰기 불가로 바뀌었으면 백엔드가 이 코드로 거부할 수 있다):
       - `저장 폴더` 아래 `#settings-download-root-error` 자리에 `.callout`을 표시한다.
       - `#settings-download-root-input`에 `aria-invalid="true"`와 `aria-describedby="settings-download-root-error settings-storage-scope-help"`를 설정하고, 초점을 `#settings-download-root-input`으로 옮긴다.
     - **일반 저장 오류** (`storage_error`, 알 수 없는 미래 `ErrorCode`, 프런트엔드 IPC 실패):
       - 폼 맨 아래 `#settings-save-error` 자리에 `.callout`을 표시한다.
       - `#settings-download-root-input`이나 `#settings-metadata-sidecars-input`에 `aria-invalid="true"`를 붙이지 않는다(`메타데이터 파일 저장`만 바꿨을 때 건드리지 않은 `저장 폴더` 입력란이 빨간 테두리로 표시되지 않게 한다).
       - 초점을 다시 활성화된 `저장` 버튼으로 옮겨 키보드 사용자가 바로 재시도하거나 `Shift+Tab`으로 항목을 고칠 수 있게 한다.
   - `.callout` 내부 구성(두 자리 공통):
     - `<p key={errorId} id="settings-download-root-error 또는 settings-save-error" role="alert">` 안에는 `error.code`에 대응하는 **한국어 문구만** 넣는다(같은 오류가 반복되어도 다시 읽히도록 매 거부마다 `key`를 증가시킨다):
       - `download_root_not_absolute` → `저장 폴더는 전체 경로여야 합니다. (예: C:\Downloads)`
       - `download_root_not_a_folder` → `지정한 경로는 폴더가 아니라 파일입니다.`
       - `download_root_unavailable` → `지정한 저장 폴더에 접근할 수 없습니다. 드라이브 연결 상태나 폴더 경로를 확인해 주세요.`
       - `download_root_not_writable` → `지정한 저장 폴더에 파일을 쓸 수 없습니다. 폴더 권한이나 디스크 공간을 확인해 주세요.`
       - `storage_error` → `설정을 읽거나 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.`
       - 알 수 없는 미래 `ErrorCode` → `알 수 없는 오류로 설정을 저장하지 못했습니다.`
       - 프런트엔드 IPC 실패(`EngineError` 아님) → `다운로더 서비스가 응답하지 않습니다.`
     - `role="alert"` 바깥: `error.path`가 있으면 `문제 경로:`(`failed.pathLabel`)와 `<code class="path">`로 `error.path` 원문을 표시한다.
     - `role="alert"` 바깥: 보조 영문 기술 상세 줄(`lang="en"`, `text-tech`, `--font-mono`, `--text-muted`, `overflow-wrap: anywhere`): `{code} · {message}`(또는 비어 있지 않은 원시 IPC 메시지).

> **Download Job의 `storage_error` 문구:** `storage_error`는 `DownloadJob.error`에도 나타날 수 있으므로, [main-window.md](./main-window.md#backend-errorcode-strings-shared-job-codes-plus-unknown-fallbacks)의 공통 `ErrorCode` 표에 작업용 문구 `앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.`를 넣는다. 이렇게 하면 앱 SQLite·데이터 오류를 저장 폴더 오류인 `io_error`와 구분할 수 있다.

### Unsaved changes when closing

Never stack a second modal dialog on top of Settings. When a close attempt (`취소`, `×`, `Escape`, or backdrop click) occurs while `isDirty` is true and neither `saving` nor `picking`:

- Replace the standard footer actions with the inline confirmation strip (`background: var(--status-warn-bg)`, `border-top: 1px solid var(--status-warn-border)`, `padding: 12px 16px`, flex wrap row `gap: 8px 12px`, `align-items: center`, `justify-content: space-between`):
  - Left: `<p role="alert" class="text-meta font-medium text-warn-text">저장하지 않은 변경 사항이 있습니다.</p>`
  - Right (`display: flex; gap: 8px; flex-shrink: 0`):
    - Secondary button `계속 편집` (`min-width: 88px`) — receives focus immediately when the bar appears (safe default).
    - Destructive-secondary button `저장하지 않고 닫기` (`min-width: 132px`, `--status-failed-bg` fill, `--status-failed-text` label, `1px solid var(--status-failed-border)`, hover `--danger-hover-bg`).
- **Narrow `560px` behavior:** If the message and two buttons do not fit on one line, the message wraps onto line 1 and the two right-aligned buttons wrap cleanly onto line 2 (`flex-wrap: wrap`).
- **확인 막대 닫기:**
  - `계속 편집` 또는 `Escape`는 `취소` / `저장` 바닥글을 되돌리고 `#settings-download-root-input`으로 초점을 옮긴다(`draftDownloadRoot`와 `draftMetadataSidecars`는 모두 유지).
  - `#settings-download-root-input`을 편집하거나 `#settings-metadata-sidecars-input`을 전환하면 해당 컨트롤의 초점을 뺏지 않고 `취소` / `저장` 바닥글을 되돌린다(`메타데이터 파일 저장`만 바꾼 상태에서 원래 값으로 되돌리면 `isDirty`가 거짓이 되어 `저장`도 함께 비활성화된다).
  - `저장하지 않고 닫기`는 `downloadRoot`와 `metadataSidecars`의 모든 임시 변경을 버리고(`update_settings` 호출 없음) 모달을 닫은 뒤 헤더의 `설정` 버튼으로 초점을 되돌린다.
  - `confirmingDiscard`가 이미 열린 상태에서 배경을 클릭해도 아무 일도 일어나지 않는다(실수 더블클릭으로 변경이 버려지지 않게 함).

---

## 4. Accessibility, focus, keyboard, and live announcements

### Semantic structure and focus management

- Render the dialog with `role="dialog"`, `aria-modal="true"`, `aria-labelledby="settings-dialog-title"`, and `tabIndex={-1}`.
- While Settings is open, set `inert` (and `aria-hidden="true"`) on the main-window wrapper (`<div class="app-shell">`) so pointer clicks, Tab traversal, and screen-reader virtual cursors cannot reach the main window behind the modal.
- **Main-window Tab order update:** When Settings is closed and the main window is `ready`, the header `설정` button precedes `#article-url-input` in DOM/Tab order. Initial focus on app startup stays on `#article-url-input` (so `Ctrl+V` → `Enter` remains instant; `Shift+Tab` from `#article-url-input` reaches `설정` in one keystroke).
- **항목별 ARIA 이름·상태·설명:**
  - `#settings-download-root-input`: `<label htmlFor="settings-download-root-input">저장 폴더</label>`로 이름 연결. `aria-describedby`는 기본 `"settings-storage-scope-help"`, `#settings-download-root-error`가 보일 때는 `"settings-download-root-error settings-storage-scope-help"`로 설정해 대화상자가 열릴 때 묶음 공통 범위 안내가 바로 읽히게 한다.
  - `#settings-metadata-sidecars-input`: 네이티브 `<input type="checkbox">`와 `<label htmlFor="settings-metadata-sidecars-input">메타데이터 파일 저장</label>`을 연결해 화면 읽기 프로그램에 역할(`체크 상자`), 접근 가능한 이름(`메타데이터 파일 저장`), 상태(`선택됨` / `선택 안 됨`, `busy` 중 `사용 불가`)를 전달한다. `aria-describedby="settings-metadata-sidecars-help"`로 짧은 설명(`ComicInfo.xml`, `info.json` 안내)을 연결하며, 묶음 공통 범위 안내는 중복 낭독을 피하기 위해 다시 붙이지 않는다.
- **초점 전환:**
  1. 모달 열기 (`loading`) → 대화상자 요소(`tabIndex={-1}`).
  2. `get_settings()` 성공 (`ready`) → `#settings-download-root-input`.
  3. `get_settings()` 실패 (`load_error`) → `다시 불러오기`.
  4. `pick_download_root()` 경로 반환 → `#settings-download-root-input`(커서를 끝으로 이동); `null` 반환 → `찾아보기...`; 거부 → `#settings-download-root-input`.
  5. `update_settings()` 시작 (`saving`) → `#settings-download-root-input`(`readOnly` 유지).
  6. `update_settings()` 거부 → `download_root_*` 오류이면 `#settings-download-root-input`, 일반 저장 오류(`storage_error`, 알 수 없는 코드, IPC 실패)이면 `저장` 버튼.
  7. 변경이 있는 상태에서 닫기 시도 (`confirmingDiscard`) → `계속 편집`.
  8. 모달 닫힘(저장, 취소, 버리기) → 메인 창의 `inert`를 해제하고 헤더의 `설정` 버튼으로 동기 복귀.
- **초점 가두기(Focus trap):** `Tab`은 마지막 활성 컨트롤에서 첫 컨트롤(`×`)로, `Shift+Tab`은 첫 컨트롤에서 마지막으로 순환한다.
  - `ready` 상태 Tab 순서: `×` (`닫기`) → `#settings-download-root-input` → `찾아보기...` → `#settings-metadata-sidecars-input` (`메타데이터 파일 저장`) → `취소` → `저장`(비활성일 때 건너뜀).
  - `confirmingDiscard` 상태 Tab 순서: `×` (`닫기`) → `#settings-download-root-input` → `찾아보기...` → `#settings-metadata-sidecars-input` (`메타데이터 파일 저장`) → `계속 편집` → `저장하지 않고 닫기`.
  - `saving` 상태 Tab 순서: `#settings-download-root-input`만 활성(나머지 버튼과 체크 상자는 모두 `disabled`).
  - `load_error` 상태 Tab 순서: `×` (`닫기`) → `다시 불러오기` → `취소`.
- **열린 동안 전역 단축키 억제:** 설정이 열린 동안 메인 창의 `Ctrl+L`은 동작하지 않는다.

### 키보드 규칙 (한국어 IME 포함)

`Enter`와 `Escape` 핸들러는 기존처럼 `if (event.nativeEvent.isComposing || event.key === 'Process' || event.keyCode === 229) return`으로 보호해 한국어 조합 중 조기 저장·닫기를 막는다.

| 키 | 위치 | 동작 |
| --- | --- | --- |
| `Space` | `#settings-metadata-sidecars-input` | 체크 상태를 전환한다(네이티브 체크 상자 동작). `isDirty`·`canSave`를 즉시 갱신하고 `confirmingDiscard`나 일반 저장 오류를 해제한다. |
| `Enter` | `#settings-metadata-sidecars-input` | 아무 동작도 하지 않는다(브라우저 기본 동작인 폼 제출을 막아, 체크 전환 의도로 `Enter`를 눌렀을 때 의도치 않게 저장되는 일을 막는다). |
| `Enter` | `#settings-download-root-input` | `canSave`가 참(`메타데이터 파일 저장`만 바꾼 경우 포함)이고 IME 조합 중이 아니면 제출·저장한다. 그 외에는 무시한다. |
| `Escape` | 대화상자 안 어디서나(`#settings-metadata-sidecars-input` 포함) | `saving`, `picking`, IME 조합 중에는 무시. `confirmingDiscard`이면 확인을 취소하고 `#settings-download-root-input`에 초점. `isDirty`가 참이면 `confirmingDiscard`로 들어가 `계속 편집`에 초점. 그 외에는 닫고 `설정`에 초점. |
| `Tab` / `Shift+Tab` | 대화상자 안 어디서나 | 대화상자 안 활성 컨트롤 사이를 순환한다(초점 가두기). |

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

- **Windows 고대비 (`@media (forced-colors: active)`):**
  - Backdrop uses `background: Canvas; opacity: 0.75` (or solid scrim behind dialog) and dialog surface sets `border: 2px solid CanvasText` so modal boundaries stay unmistakable.
  - All buttons (`설정`, `×`, `찾아보기...`, `취소`, `저장`, `계속 편집`, `저장하지 않고 닫기`) keep `1px solid ButtonText`, and `:focus-visible` uses `2px solid Highlight`.
  - `#settings-metadata-sidecars-input`은 네이티브 `<input type="checkbox">`이므로 Windows 고대비 시스템 색(`ButtonText` / `Highlight`)과 체크 표시를 그대로 따른다(강제 테두리로 네이티브 체크 표시를 가리지 않도록 주의한다).
  - Inline discard confirmation bar uses `border-top: 2px solid CanvasText` and `background: Canvas`.
- **모션 감소 (`@media (prefers-reduced-motion: reduce)`):**
  - Backdrop and modal appear immediately (`--duration-fast: 0ms`); no scale/fade animation.
  - `저장 중...` spinner does not rotate (label stays visible).
  - 체크 상자 전환에는 별도 애니메이션을 넣지 않으므로 추가 규칙이 필요 없다.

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

**체크 상자 (`메타데이터 파일 저장`, Issue #10):**
- 새 CSS 토큰을 추가하지 않는다. 기존 `--accent`(밝음 `#005FB8` / 어두움 `#60A5FA`, `--bg-card` 대비 `6.31:1` / `6.19:1`), `--text-primary`(`17.74:1` / `14.29:1`), `--text-secondary`(`7.56:1` / `8.57:1`), `--focus-ring`을 그대로 사용한다.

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
| `settings.storage.scopeHelp` *(기존 `settings.downloadRoot.scopeHelp` 대체)* | `변경한 저장 설정은 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 설정을 유지합니다.` | `저장` 묶음 상단의 공통 적용 범위 안내 |
| `settings.downloadRoot.label` | `저장 폴더` | Visible `<label>` for the download root field |
| `settings.downloadRoot.browse` | `찾아보기...` | Native folder picker button |
| *(셸 폴더 선택 창 제목, `src-tauri/src/commands.rs`)* | `저장 폴더 선택` | 네이티브 Windows 폴더 선택 대화상자 제목 |
| `settings.metadataSidecars.label` | `메타데이터 파일 저장` | **Metadata Sidecar** 체크 상자 `<label>` |
| `settings.metadataSidecars.help` | `완료된 작품 폴더마다 제목과 작가 같은 작품 정보를 ComicInfo.xml과 info.json으로 저장합니다. 이 파일을 지원하는 만화 리더나 미디어 서버에서 작품 정보를 볼 수 있습니다.` | 체크 상자 아래 짧은 설명(`aria-describedby`) |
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

### 기본 `ready` / 편집 상태 (`560 × 440` 최소 창에서도 스크롤 없이 한 화면에 표시)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                                              [ 설정 ] |
+----------------------------------------------------------------------------+
|                    (dimmed, inert main window behind)                      |
|         +--------------------------------------------------------+         |
|         | 설정                                               [X] |         |
|         +--------------------------------------------------------+         |
|         | 저장                                                   |         |
|         | 변경한 저장 설정은 새로 추가하는 다운로드 작업부터     |         |
|         | 적용됩니다. 이미 추가된 작업은 기존 설정을 유지합니다. |         |
|         |                                                        |         |
|         | 저장 폴더                                              |         |
|         | +------------------------------------+ +-------------+ |         |
|         | | C:\Users\choi\Downloads\HentaiPaw  | | 찾아보기... | |         |
|         | +------------------------------------+ +-------------+ |         |
|         |                                                        |         |
|         | [v] 메타데이터 파일 저장                               |         |
|         |     완료된 작품 폴더마다 제목과 작가 같은 작품 정보를  |         |
|         |     ComicInfo.xml과 info.json으로 저장합니다.          |         |
|         |     이 파일을 지원하는 만화 리더나 미디어 서버에서     |         |
|         |     작품 정보를 볼 수 있습니다.                        |         |
|         +--------------------------------------------------------+         |
|         |                                     [ 취소 ]  [ 저장 ] |         |
|         +--------------------------------------------------------+         |
+----------------------------------------------------------------------------+
```

### 저장 실패: `download_root_*` 오류(왼쪽) vs 일반 저장 오류 `storage_error`·IPC(오른쪽)

```text
+--------------------------------------------------+  +--------------------------------------------------+
| 설정                                         [X] |  | 설정                                         [X] |
+--------------------------------------------------+  +--------------------------------------------------+
| 저장                                             |  | 저장                                             |
| 변경한 저장 설정은 새로 추가하는 다운로드        |  | 변경한 저장 설정은 새로 추가하는 다운로드        |
| 작업부터 적용됩니다. 이미 추가된 작업은 기존     |  | 작업부터 적용됩니다. 이미 추가된 작업은 기존     |
| 설정을 유지합니다.                               |  | 설정을 유지합니다.                               |
|                                                  |  |                                                  |
| 저장 폴더                                        |  | 저장 폴더                                        |
| +==============================+ +-------------+ |  | +------------------------------+ +-------------+ |
| | Z:\Archive\HentaiPaw         | | 찾아보기... | |  | | C:\Downloads\HentaiPaw       | | 찾아보기... | |
| +==============================+ +-------------+ |  | +------------------------------+ +-------------+ |
| |! 지정한 저장 폴더에 파일을 쓸 수 없습니다.     |  |                                                  |
| |  폴더 권한이나 디스크 공간을 확인해 주세요.    |  | [ ] 메타데이터 파일 저장                         |
| |  문제 경로: [Z:\Archive\HentaiPaw]             |  |     완료된 작품 폴더마다 제목과 작가 같은      |
| |  download_root_not_writable · read-only        |  |     작품 정보를 ComicInfo.xml과 info.json...   |
|                                                  |  |                                                  |
| [v] 메타데이터 파일 저장                         |  | |! 설정을 읽거나 저장하지 못했습니다. 앱 데이터  |
|     완료된 작품 폴더마다 제목과 작가 같은 ...  |  | |  폴더의 권한이나 디스크 공간을 확인해 주세요.  |
|                                                  |  | |  문제 경로: [C:\Users\...\state.sqlite]        |
|                                                  |  | |  storage_error · database is locked            |
+--------------------------------------------------+  +--------------------------------------------------+
|                               [ 취소 ]  [ 저장 ] |  |                               [ 취소 ]  [ 저장 ] |
+--------------------------------------------------+  +--------------------------------------------------+
```

### 저장하지 않은 변경 확인 (인라인 바닥글 막대 — `메타데이터 파일 저장`만 바꾼 경우 포함)

```text
+--------------------------------------------------------+
| 설정                                               [X] |
+--------------------------------------------------------+
| 저장                                                   |
| 변경한 저장 설정은 새로 추가하는 다운로드 작업부터     |
| 적용됩니다. 이미 추가된 작업은 기존 설정을 유지합니다. |
|                                                        |
| 저장 폴더                                              |
| +------------------------------------+ +-------------+ |
| | C:\Users\choi\Downloads\HentaiPaw  | | 찾아보기... | |
| +------------------------------------+ +-------------+ |
|                                                        |
| [ ] 메타데이터 파일 저장                               |
|     완료된 작품 폴더마다 제목과 작가 같은 작품 정보를  |
|     ComicInfo.xml과 info.json으로 저장합니다.          |
|     이 파일을 지원하는 만화 리더나 미디어 서버에서     |
|     작품 정보를 볼 수 있습니다.                        |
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

`Settings`는 `{ downloadRoot: string; metadataSidecars: boolean }`이며 `BackendAdapter`의 세 설정 명령을 그대로 사용한다.

- `getSettings(): Promise<Settings>` → `get_settings()`를 호출한다. 기본값은 `metadataSidecars: true`다.
- `updateSettings(settings: Settings): Promise<Settings>` → `update_settings({ settings })`를 호출한다. 두 필드를 항상 함께 보낸다. 거부 시 `EngineError`(`download_root_not_absolute`, `download_root_not_a_folder`, `download_root_unavailable`, `download_root_not_writable`, `storage_error`, 알 수 없는 미래 코드) 또는 IPC 오류를 반환한다.
- `pickDownloadRoot(): Promise<string | null>` → `pick_download_root()`를 호출한다. 선택한 경로 또는 취소 시 `null`을 돌려주며, 아무것도 저장하지 않는다.
- **늦은 응답 보호:** 설정을 여는 세션을 구분해 `loading` 중에 닫고 다시 열었을 때 이전 `get_settings()` 응답이 새 세션 상태를 덮어쓰지 않게 한다.
- **`pick_download_root()` 인자:** 백엔드 명령은 인자를 받지 않으므로 UI는 저장하지 않은 임시 경로를 폴더 선택 창에 넘기지 않는다.

---

## 9. Observable behavior checklist (for Seam 2 tests)

Turn each item into an automated test driving `<App />` against an in-memory stateful `BackendAdapter`.

### Entry point, loading, and load failure
- [ ] The header renders a `설정` button that stays disabled during `booting` and `startup_error`, and becomes enabled once `listJobs` succeeds.
- [ ] Opening `설정` renders a modal dialog (`role="dialog"`, `aria-modal="true"`, named `설정`), marks the main window `inert`, shows `설정을 불러오는 중...` with `저장` disabled while `getSettings` is pending, and ignores a late `getSettings` settlement if the user closes the modal while loading.
- [ ] `getSettings`가 성공하면 `#settings-download-root-input`에 `downloadRoot`를 채우고 `#settings-metadata-sidecars-input` 체크 상자(`메타데이터 파일 저장`)에 `metadataSidecars` 값을 반영하며, `저장` 묶음 상단에 공통 범위 안내(`변경한 저장 설정은 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 설정을 유지합니다.`)를 한 번만 표시한다. 초점은 `#settings-download-root-input`으로 옮기고, 변경 전까지 `저장`은 비활성 상태로 둔다.
- [ ] When `getSettings` rejects with `storage_error` (including optional `path`) or an IPC error, displays the Korean error inside `role="alert"`, renders `문제 경로:` and `{code} · {message}` (`lang="en"`) outside the alert, focuses `다시 불러오기`, and retries `getSettings` (showing `불러오는 중...`) when clicked.

### 편집, 폴더 선택, 저장
- [ ] Editing `#settings-download-root-input` to a different non-empty path enables `저장`; reverting to the saved path or clearing to whitespace disables `저장`.
- [ ] `메타데이터 파일 저장` 체크 상자는 접근 가능한 이름 `메타데이터 파일 저장`과 `aria-describedby` 설명(`완료된 작품 폴더마다 제목과 작가 같은 작품 정보를 ComicInfo.xml과 info.json으로 저장합니다. 이 파일을 지원하는 만화 리더나 미디어 서버에서 작품 정보를 볼 수 있습니다.`)을 노출한다.
- [ ] `메타데이터 파일 저장`만 바꿨을 때(`Space` 또는 클릭): `저장`이 활성화되고, 다시 원래 값으로 되돌리면(`저장 폴더` 미변경 시) `저장`이 다시 비활성화된다. `저장 폴더`가 공백이면 체크 상자를 바꿔도 `저장`은 비활성이다.
- [ ] `메타데이터 파일 저장` 체크 상자에 초점이 있을 때 `Enter`를 눌러도 체크 상태가 바뀌거나 저장되지 않는다. 반대로 체크 상자만 바꾼 뒤 `#settings-download-root-input`에서 `Enter`를 누르면 변경된 `metadataSidecars`와 함께 저장된다.
- [ ] Clicking `찾아보기...` invokes `pickDownloadRoot`, sets `#settings-download-root-input` `readOnly` and disables buttons and `#settings-metadata-sidecars-input` while pending, and never calls `updateSettings` automatically.
- [ ] `pickDownloadRoot`가 경로를 돌려주면 `#settings-download-root-input`을 갱신하면서 사용자가 바꿔 둔 `metadataSidecars` 임시 값은 그대로 유지하고, 이전 오류를 지우며 `#settings-download-root-input`으로 초점을 옮기고 `저장`을 활성화한다. `null`을 돌려주면 입력값·체크 상태·오류를 그대로 두고 `찾아보기...`로 초점을 되돌린다. 거부되면 `role="alert"` 안에 `폴더 선택 창을 열지 못했습니다. 경로를 직접 입력해 주세요.`를 표시하고 `#settings-download-root-input`으로 초점을 옮긴다.
- [ ] `저장` 클릭 또는 `#settings-download-root-input`에서 `Enter`(IME 비조합)로 저장하면(`메타데이터 파일 저장`만 바꾼 경우 포함) 경로를 `trim()`하고 두 필드를 함께 `updateSettings`로 보내며, 대기 중 `#settings-download-root-input`은 `readOnly`, 버튼과 `#settings-metadata-sidecars-input`은 `disabled`, 폼은 `aria-busy="true"`, 닫기 입력은 무시한다. 성공 시 모달을 닫고 `설정`으로 초점을 되돌리며 단일 `role="status"`로 `설정이 저장되었습니다.`를 알린다. 다시 열면 저장된 `metadataSidecars`가 반영되어 있다.
- [ ] `download_root_*` 4종(`download_root_not_absolute`, `download_root_not_a_folder`, `download_root_unavailable`, `download_root_not_writable`) 거부 시(`메타데이터 파일 저장`만 바꾼 상태에서 기존 폴더가 실패한 경우 포함) 모달을 열고 `draftDownloadRoot`와 `draftMetadataSidecars`를 모두 유지하며, `#settings-download-root-input`에 `aria-invalid="true"`와 초점을 두고 `role="alert"`에 한국어 문구, 바깥에 `문제 경로:`(있을 때)와 `{code} · {message}`(`lang="en"`)를 표시한다. 묶음 공통 범위 안내는 그대로 유지된다. `메타데이터 파일 저장`을 전환해도 이 경로 오류는 유지되고, `#settings-download-root-input`을 편집하면 지워진다.
- [ ] 일반 저장 오류(`storage_error`, 알 수 없는 미래 코드, 프런트엔드 IPC 실패)로 거부 시(`메타데이터 파일 저장`만 바꾼 경우 포함) 모달을 열고 두 필드의 임시 값을 모두 유지하며, `#settings-download-root-input`에 `aria-invalid`를 붙이지 않고 폼 하단 `.callout`(`role="alert"`)에 한국어 문구와 바깥의 `문제 경로:`·영문 상세를 표시한다. `저장` 버튼은 활성 상태를 유지하며 초점을 받아 바로 재시도할 수 있고, 같은 오류가 반복되면 `role="alert"` 요소가 새로 마운트되어 다시 읽히며, 어느 항목이든 편집하면 오류를 지운다.
- [ ] `error.code === "storage_error"`로 실패한 **Download Job**은 대기열 행에 `앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.`를 표시한다.

### 미저장 확인, 초점 가두기, 키보드, 공유 알림 영역
- [ ] Attempting to close (`취소`, `×`, `Escape`, or backdrop click) when clean closes immediately and returns focus to `설정`.
- [ ] `메타데이터 파일 저장`만 바꾼 경우를 포함해 `isDirty`가 참일 때 닫기를 시도(`취소`, `×`, `Escape`, 배경 클릭)하면 바닥글을 `저장하지 않은 변경 사항이 있습니다.`로 바꾸고 `계속 편집`에 초점을 두며 모달을 유지한다. `계속 편집`·`Escape`는 임시 값을 유지한 채 `#settings-download-root-input`으로 초점을 돌리고, `#settings-download-root-input` 편집이나 `#settings-metadata-sidecars-input` 전환은 초점을 뺏지 않고 확인 막대를 닫는다. `저장하지 않고 닫기`는 `updateSettings`를 부르지 않고 모든 임시 변경을 버린 뒤 닫고 `설정`으로 초점을 되돌린다. 확인 막대가 열린 상태에서 배경 클릭은 무시한다.
- [ ] `Tab`과 `Shift+Tab`은 대화상자 안 활성 컨트롤(`×` → `#settings-download-root-input` → `찾아보기...` → `#settings-metadata-sidecars-input` → `취소` → `저장` / `계속 편집` → `저장하지 않고 닫기`) 안에서만 순환하며, `saving` 중에는 `#settings-download-root-input`에 머문다. 설정이 열린 동안 `Ctrl+L`은 `#article-url-input`으로 초점을 옮기지 않는다.
- [ ] Pressing `Enter` or `Escape` during Korean IME composition (`isComposing: true`) neither saves nor closes.
- [ ] Background job progress ticks arriving while Settings is open are suppressed, and any terminal job completion/failure occurring while Settings is open is deferred until Settings closes (joined after `설정이 저장되었습니다.` on save) via the single `role="status"` node; routine job progress ticks are suppressed for `3` seconds after `설정이 저장되었습니다.`.
- [ ] If an in-flight `submitText` call rejects while Settings is open (including with an IPC failure), the single `role="status"` live region announces `URL 추가 실패: {message}` (for example, `URL 추가 실패: 다운로더 서비스가 응답하지 않습니다.`) rather than the bare error sentence, and closing Settings does not re-announce it.
- [ ] When initial `listJobs` returns already-`completed` or `failed` jobs persisted from an earlier session (alongside unfinished jobs restarting from `0`), those pre-existing finished jobs produce zero announcements on startup or on later unrelated snapshot updates.
