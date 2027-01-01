# Settings UX specification

- **대상 티켓:** Issue #4 (재시작 간 대기열·설정·완료 기록 유지), Issue #9 (저장 경로 이름 규칙과 실시간 경로 미리보기), Issue #10 (**Metadata Sidecar**: `ComicInfo.xml`과 `info.json`), Issue #11 (**Output Mode**: 폴더만 · `.cbz` 파일만 · 둘 다), Issue #15 (동시 다운로드 한도 설정 — 확정(#15, 2026-12-31)), Issue #17 (목록 한 번에 불러올 페이지 수 설정 — 확정(#17, 2026-12-31)), **Issue #19 (프록시 설정 — 확정(#19, 2027-01-01))**
- **상위 명세:** Issue #1
- **Shared baseline:** [main-window.md](./main-window.md) — inherit its window chrome, typography, spacing, radius, motion, CJK rules, color tokens, and approved Korean glossary table without duplicating them here.
- **Platform:** Windows 10 and Windows 11 desktop (Tauri v2, React, TypeScript, Tailwind CSS)
- **화면 문구 규칙:** 한국어(`<html lang="ko">`)를 쓴다. 상태와 결과 설명은 `합니다체`(`-습니다`, `-입니다`)로 쓰고, 사용자가 할 일을 안내할 때는 `~해 주세요`를 쓴다. `~할 수 있습니다`는 실제 가능 여부나 선택 사항을 말할 때만 쓴다. 그 밖의 `해요체`(`-해요`, `-하세요`)와 `-하십시오`는 쓰지 않는다. 버튼·제목·상태는 짧은 명사형으로 쓰고, 치환 값 뒤에는 받침에 따라 달라지는 조사(`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`)를 붙이지 않는다. 오류 문구는 원인을 확신할 수 없으면 단정하지 않으며, 엔진 오류 문구와 오류 코드는 영어 그대로 둔다.
- **도메인 용어:** 본 문서의 설명에는 `GLOSSARY.md`의 영어 용어(**Download Job**, **Article**, **Slide**, **Listing**, **Clearance Session**, **Metadata Sidecar**, **Output Mode**)를 쓰고, 화면 문구에는 [main-window.md](./main-window.md#korean-display-terminology-glossary-mapping)의 확정 한국어 표시 용어(`다운로드 작업`, `작품`, `이미지`, `목록`, `완료 기록`, `보안 인증`, `저장 형식`, `메타데이터 파일` 등)와 `downloadRoot`의 확정 표시 용어 **`저장 폴더`**(개별 **Download Job**의 `저장 위치:` / `outputFolder`와 구분)를 쓴다.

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

설정은 `저장` 버튼으로 함께 저장하는 묶음과 즉시 실행하는 관리 묶음을 구조로 분명히 나누어, 후속 항목이 들어와도 창 너비·머리글·바닥글이나 기존 항목 배치를 다시 짜지 않게 한다.

- **저장 대상 폼 (`<form id="settings-form" noValidate>`):** 바닥글 `저장` 버튼(`form="settings-form"`)으로 함께 저장하고 미저장 확인(`isDirty`, `confirmingDiscard`)을 함께 받는 묶음은 모두 단일 `<form id="settings-form" noValidate>` 안에 `<section>`으로 쌓는다. 두 번째 묶음부터 위쪽에 `1px solid var(--border-subtle)` 구분선(`margin-top: 20px; padding-top: 20px`)을 둔다.
  - **묶음 1 — `저장` (`<section aria-labelledby="settings-group-storage">`):**
    - 묶음 제목(`<h3 id="settings-group-storage">`) 바로 아래에 `저장` 묶음 전체에 적용되는 범위 안내 문구(`#settings-storage-scope-help`)를 한 번만 둔다.
    - 내부 항목을 `display: flex; flex-direction: column; gap: 16px` 세로 스택으로 배치한다.
      1. **구현됨 (#4):** **`저장 폴더`** (`downloadRoot`) — 경로 입력란, `찾아보기...` 버튼, `download_root_*`·폴더 선택기 오류 자리.
      2. **구현됨 (#9):** **`저장 경로 이름 규칙`** (`outputTemplate`) — 규칙 입력란, `기본값으로 되돌리기`, 도움말, 8개 토큰 삽입 막대, 예시 작품 저장 경로 미리보기·오류 자리. `저장 폴더` 바로 아래에 두어 경로 관련 설정을 나란히 묶는다.
      3. **확정됨 (#11):** **`저장 형식`** (`outputMode`) — 세 선택지(`폴더만`, `.cbz 파일만`, `폴더와 .cbz 둘 다`)의 네이티브 라디오 버튼 묶음. `예시 작품 저장 경로` 바로 아래에 두어 형식을 바꿀 때 미리보기 변화와 경로 길이 오류를 스크롤 없이 바로 확인하게 한다.
      4. **구현됨 (#10, #11에서 설명 갱신):** **`메타데이터 파일 저장`** (`metadataSidecars`) — 체크 상자와 짧은 설명. `저장 형식` 바로 아래에 두어 선택한 형식(폴더·`.cbz` 파일)과 자연스럽게 이어지게 한다.
  - **묶음 2 — `동시 다운로드` (`<section aria-labelledby="settings-group-concurrency">`, 확정(#15, 2026-12-31)):**
    - `저장` 묶음 바로 아래에 구분선을 두고 `<form id="settings-form">` 안에 배치한다. 묶음 제목(`<h3 id="settings-group-concurrency">`) 바로 아래에 즉시 적용·감소 시 비중단·요청 제한 안내(`#settings-concurrency-scope-help`)를 두고, 세 네이티브 `<select>` 항목(`동시에 받는 다운로드 작업 수`, `작업마다 동시에 받는 이미지 수`, `앱 전체 동시 요청 수`)을 `gap: 16px` 세로 스택으로 쌓는다. 엔진이 동시 다운로드 범위 오류로 거부했을 때의 오류 자리(`#settings-concurrency-error`)를 세 번째 항목 아래에 둔다.
  - **묶음 3 — `목록` (`<section aria-labelledby="settings-group-listing">`, 확정(#17, 2026-12-31)):**
    - `동시 다운로드` 묶음 바로 아래에 구분선을 두고 `<form id="settings-form">` 안에 배치한다. `저장`·`동시 다운로드`와 적용 시점이 다르므로(**Listing**에서 새로 시작하는 불러오기부터 적용) 별도 묶음으로 나눈다. 묶음 제목(`<h3 id="settings-group-listing">`) 아래에 네이티브 `<select>` 항목 1개(`한 번에 불러올 페이지 수`, `1~50`, 기본 `10`)와 엔진 범위 오류 자리(`#settings-listing-batch-pages-error`)를 둔다.
  - **묶음 4 — `프록시` (`<section aria-labelledby="settings-group-proxy">`, 확정(#19, 2027-01-01)):**
    - `목록` 묶음 바로 아래에 구분선을 두고 `<form id="settings-form">` 안에 배치한다. 묶음 제목(`<h3 id="settings-group-proxy">`) 바로 아래에 저장 시 즉시 적용·진행 중 요청 재전송·인증 창 닫힘·재인증 가능성 안내(`#settings-proxy-scope-help`)를 두고, `연결 방식` 네이티브 라디오 버튼 4개(`시스템 기본값`, `직접 연결`, `HTTP`, `SOCKS5`)를 세로로 쌓는다. `HTTP`나 `SOCKS5`를 골랐을 때만 바로 아래에 `프록시 주소` 입력란(`호스트:포트` 한 칸), 형식 도움말(`#settings-proxy-address-help`), 엔진 거부 오류 자리(`#settings-proxy-address-error`)를 표시한다.
  - **일반 저장 오류 자리 (`#settings-save-error`):** `storage_error`·알 수 없는 코드·IPC 실패 시 `<form id="settings-form">` 맨 아래(마지막 저장 대상 묶음 바로 아래, `margin-top: 16px`)에 표시한다.
- **`<form id="settings-form">` 바깥의 즉시 관리 묶음:** `저장` 버튼과 무관하게 즉시 실행하는 관리 묶음은 `<form id="settings-form">` 바깥 아래쪽에 구분선(`margin-top: 20px; padding-top: 20px`)을 두고 형제 `<section>`으로 붙인다. `완료 기록`(#12)은 [redownload.md 4절](./redownload.md#4-완료-기록-초기화-설정-모달-완료-기록-묶음)(확정(#12, 2026-12-28))에 명세되어 있으며 `<form id="settings-form">` 바로 아래 `<section aria-labelledby="settings-group-history">`로 붙는다.
- **`560 × 440` 최소 창과 `860 × 620` 기본 창에서의 배치:**
  - `560 × 440` 최소 창에서 대화상자는 너비 `520px`(세로 스크롤바가 나타날 때 본문 가용 폭 약 `469px`), 최대 높이 `408px`로 열리며, 머리글(`53px`)과 기본 바닥글(`61px`)을 뺀 본문 가용 높이는 `292px`다.
  - `저장` 묶음 네 항목(#4 + #9 + #11 + #10)의 기본 총 콘텐츠 높이는 약 `615–645px`(상하 패딩 `32px` 포함 `647–677px`), `동시 다운로드` 묶음(#15, 구분선·제목·공통 안내·세 행)은 약 `275–285px`, `목록` 묶음(#17, 구분선·제목·한 행)은 약 `105–115px`, `프록시` 묶음(#19, 구분선·제목·공통 안내·라디오 4개)은 `시스템 기본값`·`직접 연결`에서 약 `285–305px`, `HTTP`·`SOCKS5`(주소 입력란·도움말 포함)에서 약 `405–425px`다. 기본 창(`860 × 620`, 본문 가용 높이 `474px`)과 최소 창(`560 × 440`, 본문 가용 높이 `292px`) 모두에서 본문(`overflow-y: auto`)만 세로 스크롤되고 머리글(`설정`, `×`)과 바닥글(`취소`/`저장`)은 고정된다.
  - `저장 형식`을 `예시 작품 저장 경로` 바로 아래(`16px` 간격)에 두었으므로, 미리보기 상자(`약 60–86px`)와 `저장 형식` 라디오 묶음(`약 155–185px`)의 합계 높이는 `약 231–287px`다. 최소 창(`560 × 440`, 본문 가용 높이 `292px`)에서도 두 영역이 한 화면에 함께 들어와, 라디오를 바꿀 때 위쪽 미리보기 변화를 곧바로 볼 수 있다.
  - `동시 다운로드` 묶음(`약 275–285px`)과 `목록` 묶음(`약 105–115px`) 모두 각 행이 왼쪽 텍스트 열(`flex: 1; min-width: 0`, 가용 폭 약 `373px`)과 오른쪽 `<select>`(`min-width: 84px; flex-shrink: 0`) 사이 `12px` 간격으로 놓여, `560 × 440`에서도 레이블과 선택 상자가 겹치거나 가로 스크롤이 생기지 않는다.
  - `프록시` 묶음에서 `HTTP`·`SOCKS5`를 고르면 주소 입력란(`width: 100%; min-width: 0; dir="ltr"`)이 본문 가용 폭(`약 469px`)을 온전히 써서 IPv6 주소(`[::1]:7890` 등)나 긴 호스트 이름도 가로 스크롤 없이 입력할 수 있으며, `560 × 440`에서도 아래 두 라디오(`HTTP`·`SOCKS5`)와 주소 입력란·도움말·오류 상자가 한 화면(`292px`) 안에 함께 들어온다.
  - 모든 플렉스 자식에 `min-width: 0`을 유지하고, 토큰 막대는 `flex-wrap: wrap`, 라디오·체크 상자·동시 다운로드 텍스트 열은 `min-width: 0; flex: 1`, 미리보기 경로는 `.path`(`word-break: break-all; overflow-wrap: anywhere`)로 줄바꿈해 `560 × 440`에서도 가로 스크롤이나 버튼 찌그러짐이 생기지 않는다.

---

## 2. Settings states and lifecycle

Every state inside the Settings modal is mutually exclusive (except `confirmingDiscard`, which swaps the footer while keeping the `ready` body visible so the user can still see what they edited):

| State | When active | Dialog body | Dialog footer | Close triggers (`×`, `취소`, `Escape`, backdrop) |
| --- | --- | --- | --- | --- |
| **`loading`** | Modal just opened and initial `get_settings()` is pending. | Centered muted line `설정을 불러오는 중...` (`aria-busy="true"`, `padding: 24px 0`). | `취소` enabled; `저장` disabled. | Close immediately; ignore any late `get_settings()` settlement. |
| **`load_error`** | `get_settings()` rejected (`EngineError` or IPC failure). | Inline error block with primary Korean message (`role="alert"`), optional `문제 경로:` when `error.path` is present, secondary technical detail (`lang="en"`, outside alert), and primary button `다시 불러오기` (`min-width: 112px`, changes to `불러오는 중...` and disables while retrying). | `취소` enabled; `저장` disabled. | Close immediately. |
| **`ready` (clean)** | `get_settings()`가 성공했고 `저장` 묶음 네 항목(`downloadRoot`, `outputTemplate`, `outputMode`, `metadataSidecars`), `동시 다운로드` 묶음 세 항목(`maxConcurrentJobs`, `maxConcurrentSlidesPerJob`, `maxConcurrentRequests`), `목록` 묶음 한 항목(`listingBatchPages`), `프록시` 묶음(`proxy` — `HTTP`·`SOCKS5`일 때 주소 포함)이 모두 `saved`와 같을 때. | `<form id="settings-form">` 안의 `저장`, `동시 다운로드`, `목록`, `프록시` 묶음(및 폼 바깥의 `완료 기록` 묶음). | `취소` 활성, `저장` 비활성. | 즉시 닫기. |
| **`ready` (dirty, savable)** | `isDirty`가 참이고(아홉 항목 중 하나 이상 변경) `draftDownloadRoot.trim().length > 0`, `draftOutputTemplate.trim().length > 0`이며, `HTTP`·`SOCKS5` 프록시일 때 `draftProxyAddress.trim().length > 0`일 때. | 위와 같음. 실시간 미리보기나 마지막 저장이 거부되었으면 해당 오류 자리(`#settings-download-root-error`, `#settings-output-template-error`, `#settings-concurrency-error`, `#settings-listing-batch-pages-error`, `#settings-proxy-address-error`, `#settings-save-error`)를 함께 표시. | `취소` 활성, `저장` 활성. | 바닥글에 `confirmingDiscard` 인라인 확인 막대 표시. |
| **`ready` (dirty, empty required)** | `draftDownloadRoot.trim() === ""`, `draftOutputTemplate.trim() === ""`, 또는 `(draftProxyMode === 'http' || draftProxyMode === 'socks5') && draftProxyAddress.trim() === ""`일 때(다른 항목 변경 여부와 무관). | 위와 같음. `저장 폴더`가 비면 미리보기 자리에 중립 안내를, 이름 규칙이 비면 `#settings-output-template-error`를 표시한다. 묶음 범위 안내는 그대로 유지. | `취소` 활성, `저장` 비활성(`Enter` 무시). | 바닥글에 `confirmingDiscard` 인라인 확인 막대 표시. |
| **`picking`** | 네이티브 Windows 폴더 선택 창이 열려 `pick_download_root()` 응답을 기다리는 동안. | `#settings-download-root-input`, `#settings-output-template-input`, (표시 중일 때) `#settings-proxy-address-input`은 `readOnly`(절대 `disabled` 금지), `찾아보기...`·`기본값으로 되돌리기`·토큰 버튼 8개·`저장 형식` 라디오 버튼 3개·`#settings-metadata-sidecars-input`·`동시 다운로드` `<select>` 3개·`#settings-listing-batch-pages-input`·`프록시` 라디오 버튼 4개는 `disabled`, 폼은 `aria-busy="true"`. | `취소`, `저장`, `×` 모두 비활성. | 무시(폴더 선택 창이 끝날 때까지 반응 없음). |
| **`saving`** | `update_settings()` 응답을 기다리는 동안. | `#settings-download-root-input`, `#settings-output-template-input`, (표시 중일 때) `#settings-proxy-address-input`은 `readOnly`, `찾아보기...`·`기본값으로 되돌리기`·토큰 버튼 8개·`저장 형식` 라디오 버튼 3개·`#settings-metadata-sidecars-input`·`동시 다운로드` `<select>` 3개·`#settings-listing-batch-pages-input`·`프록시` 라디오 버튼 4개는 `disabled`, 폼은 `aria-busy="true"`. | `취소`, `×` 비활성. `저장`은 `저장 중...`과 `12px` 스피너로 바꾸고 비활성. | 무시(`update_settings()`가 끝날 때까지 반응 없음). |
| **`confirmingDiscard`** | `isDirty`가 참인 상태에서(아홉 항목 중 하나만 바꾼 경우 포함) 닫기를 시도했을 때. | 본문은 그대로 보이고 조작 가능. 아홉 항목 중 어느 것이든 편집·전환·선택하거나 토큰 삽입·기본값 되돌리기를 실행하면 즉시 `confirmingDiscard`에서 빠져나옴. | 바닥글이 경고 막대로 바뀜: `저장하지 않은 변경 사항이 있습니다.` + `계속 편집`(초점) + `저장하지 않고 닫기`. | `Escape`나 `계속 편집`은 확인을 취소하고 `#settings-download-root-input`에 초점. `저장하지 않고 닫기`는 모든 임시 변경을 버리고 닫기. 배경 클릭은 무시. |

---

## 3. 편집, 저장 경로 이름 규칙, 저장 형식, 메타데이터 파일 저장, 동시 다운로드, 목록, 프록시, 폴더 선택, 저장 실패, 미저장 확인

### `저장` 묶음 구조와 공통 적용 범위 안내

`<form id="settings-form" noValidate>` 안의 첫 번째 `<section aria-labelledby="settings-group-storage">` 배치 순서:

1. **묶음 제목:** `<h3 id="settings-group-storage" class="text-row-title">저장</h3>` (`margin-bottom: 4px`).
2. **묶음 공통 범위 안내 (`#settings-storage-scope-help`):** 묶음 제목 바로 아래에 한 번만 둔다(`margin-bottom: 16px`, `text-meta`, `--text-secondary`).
   - 문구: `변경한 저장 설정은 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 설정을 유지합니다.`
   - **중복 금지와 영구 표시:** `저장 폴더`, `저장 경로 이름 규칙`, `저장 형식`, `메타데이터 파일 저장` 모두 작업을 추가할 때 값이 고정되므로, 묶음 상단에서 한 번만 분명히 알려 주고 각 항목 아래에 되풀이하거나 오류 문구로 덮어쓰지 않는다.
3. **항목 스택:** `display: flex; flex-direction: column; gap: 16px` 세로 스택으로 아래 네 항목을 배치한다.

#### 항목 1: `저장 폴더` (`downloadRoot`)

1. **레이블:** `<label htmlFor="settings-download-root-input">저장 폴더</label>` (`text-meta`, weight `500`, `--text-secondary`, `margin-bottom: 6px`, `display: block; width: fit-content`).
2. **입력 행:** 가로 플렉스(`gap: 8px`, `align-items: center`):
   - **경로 입력란:** `<input id="settings-download-root-input" type="text" dir="ltr" spellCheck={false} autoComplete="off" autoCapitalize="off" title={draftDownloadRoot} />` (`flex: 1`, `min-width: 0`, `height: 36px`, `font-family: var(--font-mono)`, `text-body`, `padding: 0 11px`, `border: 1px solid var(--border-control)`, `--radius-md`; `aria-invalid="true"`일 때 `border: 2px solid var(--status-failed-border)`, `padding: 0 10px`).
   - **폴더 선택 버튼:** 보조 버튼 `찾아보기...` (`type="button"`, `height: 36px`, `min-width: 92px`, `white-space: nowrap`, `flex-shrink: 0`).
3. **항목 오류 자리 (`#settings-download-root-error`, `download_root_*` 거부 또는 폴더 선택 실패 시에만 표시):** 입력 행 바로 아래(`margin-top: 8px`)에 [main-window.md](./main-window.md#3-window-states-and-download-job-row-states)의 표준 `.callout` 실패 상자로 표시한다.

#### 항목 2: `저장 경로 이름 규칙` (`outputTemplate`)

`저장 폴더` 바로 아래에 두어 경로 설정을 한눈에 편집하고 결과를 확인하게 한다. 엔진의 기본 규칙은 `[{artist}] {title} ({id})`다.

1. **레이블 행:** 가로 플렉스(`display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; margin-bottom: 6px`):
   - **왼쪽 레이블:** `<label htmlFor="settings-output-template-input">저장 경로 이름 규칙</label>` (`text-meta`, weight `500`, `--text-secondary`).
   - **오른쪽 기본값 버튼:** `<button id="settings-output-template-reset" type="button">기본값으로 되돌리기</button>` (`height: 24px`, `padding: 0 6px`, `--radius-sm`, `text-meta`, weight `500`, `white-space: nowrap`, `color: var(--accent)`, 호버 `background: var(--bg-hover)`, 비활성 `color: var(--disabled-text)`).
     - `draftOutputTemplate === "[{artist}] {title} ({id})"`이거나 `busy`(`picking`·`saving`)일 때 `disabled`다.
     - 누르면 **즉시 저장하지 않고** 임시 값(`draftOutputTemplate`)만 `[{artist}] {title} ({id})`로 바꾼 뒤, 미리보기를 디바운스 없이 즉시 다시 계산하고 초점을 `#settings-output-template-input` 끝으로 옮긴다(버튼이 곧바로 비활성화되어도 초점이 떨어지지 않는다).
2. **규칙 입력란:** `<input id="settings-output-template-input" type="text" dir="ltr" spellCheck={false} autoComplete="off" autoCapitalize="off" title={draftOutputTemplate} readOnly={busy} />`
   - `#settings-download-root-input`과 같은 크기와 테두리 규칙(`width: 100%`, `min-width: 0`, `height: 36px`, `--font-mono`, `text-body`, `padding: 0 11px`, `border: 1px solid var(--border-control)`, `--radius-md`; `aria-invalid="true"`일 때 `border: 2px solid var(--status-failed-border)`, `padding: 0 10px`).
   - 기본값 버튼을 입력 행 옆이 아니라 레이블 행에 두어, `520px` 모달에서도 입력란이 가로 전체 폭(`469–486px`)을 써서 긴 규칙과 하위 폴더(`/`)가 덜 잘리게 한다.
3. **도움말 (`#settings-output-template-help`):** 입력란 바로 아래(`margin-top: 6px`, `text-meta`, `--text-secondary`).
   - 문구: `아래 항목을 누르면 커서 위치에 들어갑니다. /를 쓰면 하위 폴더로 나뉩니다.`
4. **토큰 삽입 막대 (`role="toolbar"`, `aria-label="이름에 넣을 항목"`):** 도움말 바로 아래(`margin-top: 8px`), 8개 토큰을 `display: flex; flex-wrap: wrap; gap: 6px`로 두 줄 안팎에 간결하게 배치한다.
   - 각 항목은 `<button type="button">` 칩(`height: 26px`, `padding: 0 8px`, `--radius-sm`, `background: var(--bg-subtle)`, `border: 1px solid var(--border-control)`, 호버 `background: var(--bg-hover)`, 비활성 `--disabled-bg`·`--disabled-text`·`--border-subtle`, `white-space: nowrap`, `display: inline-flex; align-items: center; gap: 4px`)이며, 왼쪽에 고정폭 토큰(`<code dir="ltr" class="font-mono text-meta text-primary">`), 오른쪽에 한국어 뜻(`<span class="text-meta text-secondary">`)을 나란히 보여 준다.

   | 순서 | 토큰 | 한국어 뜻 | 순서 | 토큰 | 한국어 뜻 |
   | --- | --- | --- | --- | --- | --- |
   | 1 | `{artist}` | `작가` | 5 | `{parody}` | `원작` |
   | 2 | `{title}` | `제목` | 6 | `{character}` | `캐릭터` |
   | 3 | `{id}` | `작품 번호` | 7 | `{language}` | `언어` |
   | 4 | `{group}` | `그룹` | 8 | `{category}` | `분류` |

   - **삽입 규칙:** 토큰 칩을 누르거나 키보드로 실행하면 `#settings-output-template-input`의 마지막 커서·선택 위치에 해당 토큰 문자열만 그대로 삽입한다(앞뒤 공백이나 `/`를 자동으로 붙이지 않는다). 사용자가 입력란에 커서를 둔 적이 없으면 문자열 끝에 덧붙인다. 삽입 직후 초점을 `#settings-output-template-input`으로 되돌리고 커서를 방금 넣은 토큰 바로 뒤에 두며, 미리보기를 디바운스 없이 즉시 다시 계산한다.
   - `busy` 중에는 8개 버튼 모두 `disabled`다.
5. **예시 작품 저장 경로 미리보기 / 단일 오류 자리 (`margin-top: 8px`):**
   - 이 자리는 **예시 작품 미리보기 상자(`#settings-output-template-preview`)** 또는 **규칙·길이 오류 상자(`#settings-output-template-error`)** 가운데 **하나만** 표시한다. 입력하는 중의 오류와 `저장`을 눌러 거부된 오류를 같은 자리에 하나로 통합해, 같은 오류가 두 번 보이지 않게 한다.
   - **정상 미리보기 상자 (`.path-preview`):** `background: var(--bg-subtle)`, `border: 1px solid var(--border-subtle)`, `border-radius: var(--radius-sm)`, `padding: 8px 10px`, `min-height: 60px`.
     - 상단 행(`display: flex; align-items: center; justify-content: space-between; gap: 8px`): 왼쪽에 `예시 작품 저장 경로`(`text-meta`, weight `500`, `--text-secondary`)를 고정 표시해 실제 다운로드 경로가 아닌 예시 **Article** 기준임을 분명히 한다. 오른쪽에는 계산이 `150ms` 이상 걸릴 때만 `계산 중...`(`text-meta`, `--text-muted`)을 표시한다.
     - 본문 행(`margin-top: 4px`): 엔진이 돌려준 경로를 `<code dir="ltr" class="path block text-meta text-primary">`로 표시한다. `.path`의 `word-break: break-all; overflow-wrap: anywhere; user-select: all`로 긴 경로도 가로 스크롤 없이 여러 줄로 접히고 한 번 클릭해 복사할 수 있다. (엔진 계약상 미리보기는 디스크를 읽지 않으므로 겹치는 이름의 접미사는 표시하지 않는다.)
     - **저장 형식별 표시 (Issue #11):**
       - **`folder` (`폴더만`):** 엔진이 돌려준 폴더 경로만 그대로 표시한다.
       - **`cbz` (`.cbz 파일만`):** 엔진이 돌려준 `.cbz`로 끝나는 파일 경로만 그대로 표시한다.
       - **`folderAndCbz` (`폴더와 .cbz 둘 다`):** 엔진이 돌려준 폴더 경로를 `<code class="path">`로 표시하고, 바로 아래(`margin-top: 4px`, `text-meta`, `--text-secondary`)에 보조 문구 `같은 위치에 같은 이름의 .cbz 파일도 함께 저장됩니다.`(`settings.outputTemplate.previewBothNote`)를 덧붙인다. 프런트엔드가 임의로 문자열을 이어 두 번째 경로를 만들지 않고, 긴 경로가 두 번 반복되어 상자 높이가 크게 튀는 것을 막는다. 이 안내는 방금 고른 라디오가 아니라 지금 화면에 보이는 예시 경로의 응답과 함께 바뀐다.
   - **깜박임과 높이 튐 방지:**
     - **디바운스와 즉시 갱신:** `저장 폴더`나 `저장 경로 이름 규칙`을 키보드로 타이핑할 때는 `150ms` 디바운스 뒤에 미리보기를 요청한다. 반면 초기 `get_settings()` 완료, `pick_download_root()` 경로 반환, 토큰 삽입, `기본값으로 되돌리기`, **`저장 형식` 변경**에서는 디바운스 없이 즉시 요청한다(형식에 따라 `.cbz` 경로 전환 및 `.cbz`·`.cbz.part`를 포함한 `output_path_too_long` 검사가 즉시 반영되어야 한다).
     - **이전 결과 유지:** 새 미리보기를 계산하는 동안 직전에 표시하던 경로와 안내(또는 오류)를 빈 상자로 비우거나 먼저 바꾸지 않고 그대로 유지한다. 아직 표시할 결과가 없는 최초 계산 중에만 본문 행에 `계산 중...`(`--text-muted`)을 둔다.
     - **지연 상태 표시:** 보통 수 밀리초 안에 끝나는 로컬 호출에서 `계산 중...`이 깜박이지 않도록, 요청 시작 후 `150ms`가 지날 때까지 응답이 없을 때만 상단 오른쪽에 `계산 중...`을 표시한다.
     - **최소 높이 고정:** `.path-preview`에 `min-height: 60px`를 두어 최초 대기·1줄 경로·오류 상자 사이를 오갈 때 아래 `저장 형식` 항목이 위아래로 튀지 않게 한다(2줄 이상 경로와 `folderAndCbz` 보조 문구에서는 자연스럽게 늘어난다).
     - **늦은 응답 차단과 중복 요청 생략:** 미리보기 요청마다 단조 증가하는 `previewRequestId`를 붙이고, 최신 `previewRequestId`와 같고 대화상자가 열려 있을 때만 결과를 반영한다. `(draftDownloadRoot.trim(), draftOutputTemplate.trim(), draftOutputMode)` 조합이 직전 요청과 같으면(`메타데이터 파일 저장` 전환 등) 다시 호출하지 않는다.
   - **저장 폴더 때문에 미리보기를 만들 수 없을 때:**
     - `draftDownloadRoot.trim() === ""`이면 엔진 미리보기를 호출하지 않고, `.path-preview` 중립 상자 본문에 `저장 폴더를 입력하면 예시 경로를 표시합니다.`(`--text-muted`)를 표시한다.
     - 엔진 미리보기가 `download_root_*`(주로 디스크를 읽지 않는 `download_root_not_absolute`)로 거부되면, 규칙 입력란에 `aria-invalid`나 빨간 오류 상자를 띄우지 않고 `.path-preview` 중립 상자 본문에 `저장 폴더가 올바르지 않아 예시 경로를 표시할 수 없습니다.`(`--text-muted`)를 표시한다. 이렇게 하면 `저장`을 눌러 `#settings-download-root-error`가 떴을 때도 같은 저장 폴더 오류가 두 번 보이지 않는다.
   - **규칙·길이 오류 (`output_template_unknown_token`, `output_template_invalid_path`, `output_path_too_long`) 및 미리보기 실패:**
     - `.path-preview` 자리에 표준 `.callout`(`#settings-output-template-error`)을 표시한다.
     - 세 규칙·길이 오류는 `#settings-output-template-input`에 `aria-invalid="true"`를 설정한다. 미리보기 전용 알 수 없는 코드(`error.settings.previewUnknown`)나 IPC 실패(`error.ipc.unavailable`)는 입력값이 잘못된 것이 아니므로 `aria-invalid`를 설정하지 않는다.
     - **입력 중과 저장 거부의 구분:** 미리보기에서 난 오류는 `role="alert"`를 붙이지 않아(`FailureCallout`의 `alertId` 생략) 타이핑마다 화면 낭독기를 방해하지 않는다. 같은 오류가 `저장` 시 `update_settings()`에서 거부되면 바로 이 같은 자리에 `role="alert"`와 증가한 `alertId`를 붙여 한 번만 알리고 `#settings-output-template-input`으로 초점을 옮긴다.

#### 항목 3: `저장 형식` (`outputMode`, Issue #11)

`저장 경로 이름 규칙`의 미리보기 상자 바로 아래에 네이티브 라디오 버튼 묶음을 둔다.

- **컨트롤 선택 이유:** 선택지가 정확히 3개이고 처음 보는 사용자도 `.cbz`의 뜻과 `폴더와 .cbz 둘 다`의 저장 공간 영향을 클릭 전에 바로 읽을 수 있어야 한다. 드롭다운(`<select>`)은 선택지와 설명을 숨기고, 가로 분할 버튼(segmented control)은 선택지별 설명을 함께 보여 주기 어렵다. `<fieldset>`·`<legend>`와 세로 네이티브 `<input type="radio">`는 Windows 설정 폼 표준이며, 바로 아래 `메타데이터 파일 저장` 체크 상자와 같은 시각 구조·고대비 동작을 공유한다.
- **배치:** `<fieldset>` (기본 테두리·여백 제거: `border: 0; margin: 0; padding: 0`):
  - **제목:** `<legend class="mb-1.5 text-meta font-medium text-secondary">저장 형식</legend>` (`settings.outputMode.label`).
  - **선택지 스택 (`display: flex; flex-direction: column; gap: 8px`):** 각 선택지는 가로 플렉스(`display: flex; align-items: flex-start; gap: 10px`)로 구성한다.
    - **왼쪽 라디오 버튼:** `<input id="settings-output-mode-{folder|cbz|folderAndCbz}-input" name="output-mode" type="radio" value="{folder|cbz|folderAndCbz}" checked={draftOutputMode === value} disabled={busy} aria-describedby="settings-output-mode-{folder|cbz|folderAndCbz}-help" />`
      - 크기 `16 × 16px`, `flex-shrink: 0`, `margin-top: 2px`(`20px` 줄 높이의 레이블 첫 줄과 세로 중앙 정렬), `accent-color: var(--accent)`.
      - 기본값은 `folder`(`폴더만`, 백엔드 `get_settings()` 응답을 그대로 반영).
      - `picking`·`saving` 중에는 HTML `disabled`를 설정한다(라디오 버튼은 `readOnly`로 전환을 막을 수 없다. `picking` 시 초점은 대화상자로, `saving` 시 초점은 `readOnly`인 `#settings-download-root-input`으로 옮기므로 초점이 유실되지 않는다).
    - **오른쪽 텍스트 열 (`flex: 1; min-width: 0`):**
      - **선택지 이름:** `<label htmlFor="settings-output-mode-{folder|cbz|folderAndCbz}-input">` (`display: block; width: fit-content; cursor: pointer`, `text-body` `13px`, weight `500`, `--text-primary`; `busy` 중에는 `cursor: default`, `--text-secondary`로 낮추되 대비 `>= 4.5:1` 유지).
      - **짧은 설명 (`#settings-output-mode-{folder|cbz|folderAndCbz}-help`):** 레이블 바로 아래(`margin-top: 2px`, `text-meta`, `--text-secondary`, `<label>` 바깥에 두어 접근 가능한 이름을 간결하게 유지).

| 값 (`outputMode`) | DOM `id` | 선택지 이름 | 짧은 설명 |
| --- | --- | --- | --- |
| `folder` *(기본)* | `settings-output-mode-folder-input` | `폴더만` | `이미지를 작품 폴더에 그대로 저장합니다.` |
| `cbz` | `settings-output-mode-cbz-input` | `.cbz 파일만` | `이미지를 만화 리더에서 열 수 있는 .cbz 파일 하나로 묶어 저장합니다.` |
| `folderAndCbz` | `settings-output-mode-folderAndCbz-input` | `폴더와 .cbz 둘 다` | `작품 폴더와 .cbz 파일을 함께 저장합니다. 저장 공간을 약 두 배 사용합니다.` |

- **`.cbz` 설명과 디스크 공간 안내 판단:**
  - `.cbz`는 처음 보는 사용자도 용도를 바로 알 수 있도록, 이미 `메타데이터 파일 저장`에서 쓰는 표현(`만화 리더`)을 이어 **`만화 리더에서 열 수 있는 .cbz 파일 하나`**로 풀어 쓴다.
  - `.cbz`는 압축 없는(`Stored`) ZIP이므로 `폴더와 .cbz 둘 다`를 고르면 폴더와 `.cbz`가 영구적으로 거의 같은 용량을 차지한다. 별도 경고 배너로 과장하지 않고, 해당 선택지 설명에 **`저장 공간을 약 두 배 사용합니다.`**를 차분히 밝혀 사용자가 용량 차이를 알고 고르게 한다.

#### 항목 4: `메타데이터 파일 저장` (`metadataSidecars`)

`저장 형식` 아래에 네이티브 체크 상자 항목을 둔다. 설정 대화상자는 `저장` 버튼을 눌러야 일괄 반영되는 지연 저장 폼이므로, 즉시 반영을 뜻하는 토글 스위치 대신 Windows 폼 표준인 네이티브 `<input type="checkbox">`를 쓴다.

- **배치:** 가로 플렉스(`display: flex; align-items: flex-start; gap: 10px`).
  - **왼쪽 체크 상자:** `<input id="settings-metadata-sidecars-input" type="checkbox" checked={draftMetadataSidecars} disabled={busy} aria-describedby="settings-metadata-sidecars-help" />`
    - 크기 `16 × 16px`, `flex-shrink: 0`, `margin-top: 2px`(`20px` 줄 높이의 레이블 첫 줄과 세로 중앙 정렬), `accent-color: var(--accent)`.
    - 기본값은 켜짐(`true`, 백엔드 `get_settings()` 응답을 그대로 반영).
    - `picking`·`saving` 중에는 HTML `disabled`를 설정한다(체크 상자는 `readOnly`로 전환을 막을 수 없다. `picking` 시 초점은 대화상자로, `saving` 시 초점은 `readOnly`인 `#settings-download-root-input`으로 옮기므로 초점이 유실되지 않는다).
  - **오른쪽 텍스트 열 (`flex: 1; min-width: 0`):**
    - **항목 이름:** `<label htmlFor="settings-metadata-sidecars-input">메타데이터 파일 저장</label>` (`display: block; width: fit-content; cursor: pointer`, `text-body` `13px`, weight `500`, `--text-primary`; `busy` 중에는 `cursor: default`, `--text-secondary`로 낮추되 대비 `>= 4.5:1` 유지). 파일 이름은 넣지 않는다.
    - **짧은 설명 (`#settings-metadata-sidecars-help`):** 레이블 바로 아래(`margin-top: 2px`, `text-meta`, `--text-secondary`, `<label>` 바깥에 두어 접근 가능한 이름을 간결하게 유지하고 파일 이름 복사를 허용).
      - 문구 *(Issue #11에서 갱신)*: `완료된 작품의 폴더나 .cbz 파일 안에 제목과 작가 같은 작품 정보를 ComicInfo.xml과 info.json으로 함께 저장합니다. 이 파일을 지원하는 만화 리더나 미디어 서버에서 작품 정보를 볼 수 있습니다.`

### `동시 다운로드` 묶음 구조와 세 항목 (확정(#15, 2026-12-31))

`<form id="settings-form" noValidate>` 안에서 `저장` 묶음 바로 아래에 구분선(`border-top: 1px solid var(--border-subtle); margin-top: 20px; padding-top: 20px`)을 두고 두 번째 `<section aria-labelledby="settings-group-concurrency">`로 배치한다. 세 값은 바닥글 `저장` 버튼으로 `저장` 묶음과 함께 저장되며, 미저장 변경 확인(`confirmingDiscard`)도 함께 받는다.

- **컨트롤 선택 이유 (네이티브 `<select>`):**
  1. 세 값의 허용 범위가 `1~5`(5개), `1~10`(10개), `8~12`(5개)로 모두 좁은 정수 목록이다. 네이티브 `<select>`를 쓰면 빈 값, 소수, 숫자가 아닌 글자, 범위를 벗어난 값을 **아예 고를 수 없어** 저장 전 클라이언트 오류 상태가 생기지 않고, 허용 범위도 목록과 설명에서 바로 확인된다.
  2. `<input type="number">`는 세로 스크롤되는 설정 본문에서 마우스 휠로 값이 의도치 않게 바뀌는 문제가 있고, `-`/`+` 스테퍼는 Tab 정류장을 불필요하게 늘리며 `1`에서 `10`까지 여러 번 눌러야 한다. 라디오·분할 버튼은 선택지 `10개`가 `560 × 440` 폭에 좁다.
  3. 네이티브 `<select>`는 항목당 Tab 정류장 1개만 차지하고, 화살표·`Home`/`End`·숫자 입력·`Space`/`Alt+ArrowDown`으로 키보드만으로 빠르게 고를 수 있다. 기존 입력란·보조 버튼과 같은 높이(`36px`), 테두리, 모서리 반경, 색 토큰(`color-scheme: light dark` 포함)과 Windows 고대비 동작을 그대로 이어 쓴다.
- **묶음 상단 배치:**
  1. **묶음 제목:** `<h3 id="settings-group-concurrency" class="text-row-title">동시 다운로드</h3>` (`margin-bottom: 4px`).
  2. **묶음 공통 안내 (`#settings-concurrency-scope-help`):** 묶음 제목 바로 아래에 한 번만 둔다(`margin-bottom: 16px`, `text-meta`, `--text-secondary`). `저장` 묶음의 "새로 추가하는 작업부터 적용"과 헷갈리지 않게 즉시 적용 범위와 감소 시 비중단, 요청 제한 가능성을 한곳에 차분히 안내한다(속도 향상은 약속하지 않는다).
     - 문구: `저장하면 이미 추가된 다운로드 작업에도 바로 적용됩니다. 값을 낮춰도 이미 받고 있는 것은 끊기지 않습니다. 값을 많이 높이면 사이트에서 요청을 제한할 수 있습니다.`
- **세 항목 스택 (`display: flex; flex-direction: column; gap: 16px`):**
  - 각 항목은 가로 플렉스 행(`display: flex; align-items: flex-start; justify-content: space-between; gap: 12px`)으로 배치한다.
  - **왼쪽 텍스트 열 (`flex: 1; min-width: 0`):**
    - **항목 이름:** `<label htmlFor="...">` (`display: block; width: fit-content; cursor: pointer`, `text-body` `13px`, weight `500`, `--text-primary`; `busy` 중에는 `cursor: default`, `--text-secondary`, 대비 `>= 4.5:1` 유지).
    - **짧은 설명 (`#settings-concurrency-{jobs|slides|requests}-help`):** 레이블 바로 아래(`margin-top: 2px`, `text-meta`, `--text-secondary`, `<label>` 바깥에 두어 접근 가능한 이름을 간결하게 유지).
  - **오른쪽 선택 상자 (`flex-shrink: 0`):**
    - `<select id="settings-concurrency-{jobs|slides|requests}-input" disabled={busy} ...>` — 크기 `height: 36px`, `min-width: 84px`, `padding: 0 10px`, `text-body` `13px`, `font-variant-numeric: tabular-nums`, `background: var(--bg-card)`, `color: var(--text-primary)`, `border: 1px solid var(--border-control)`, `--radius-md`; 호버 `background: var(--bg-hover)`; 비활성 `background: var(--disabled-bg)`, `color: var(--disabled-text)`, `border-color: var(--border-subtle)`; `aria-invalid="true"`일 때 `border: 2px solid var(--status-failed-border)`, `padding: 0 9px`.
    - 각 `<option value="{n}">{n}</option>`은 허용 범위 안의 정수만 순서대로 채운다(레이블이 모두 `... 수`로 끝나고 작업·이미지·요청의 단위 충돌을 피하기 위해 숫자만 표시한다).
    - `picking`·`saving`·`완료 기록 초기화` 진행 중(`busy`)에는 HTML `disabled`를 설정한다(`<select>`는 `readOnly`를 지원하지 않는다. `picking` 시 초점은 대화상자로, `saving` 시 초점은 `readOnly`인 `#settings-download-root-input`으로 옮기므로 초점이 유실되지 않는다).
  - **계약 범위 밖 항목 금지:** 동시 다운로드용 `기본값으로 되돌리기` 버튼, 추천 값 배지, 속도 측정 UI, `저장` 없이 즉시 반영하는 동작은 넣지 않는다.

| 항목 | DOM `id` | 기본값 | 선택지 (`<option>`) | 레이블 | 짧은 설명 (`aria-describedby`) |
| --- | --- | --- | --- | --- | --- |
| 동시에 받는 **Download Job** 수 (`maxConcurrentJobs`) | `settings-concurrency-jobs-input` | `2` | `1`~`5` | `동시에 받는 다운로드 작업 수` | `한 번에 함께 진행할 다운로드 작업 수입니다. (1~5)` |
| 작업마다 동시에 받는 **Slide** 수 (`maxConcurrentSlidesPerJob`) | `settings-concurrency-slides-input` | `4` | `1`~`10` | `작업마다 동시에 받는 이미지 수` | `진행 중인 작업 하나에서 동시에 받는 이미지 수입니다. (1~10)` |
| 앱 전체의 동시 요청 수 (`maxConcurrentRequests`) | `settings-concurrency-requests-input` | `8` | `8`~`12` | `앱 전체 동시 요청 수` | `앱 전체에서 동시에 보내는 요청의 최대 수입니다. 위 두 값을 높여도 이 한도를 넘지 않으며, 이미지뿐 아니라 표지와 목록을 불러오는 요청도 함께 셉니다. (8~12)` |

- **묶음 범위 오류 자리 (`#settings-concurrency-error`, 엔진 범위 오류 거부 시에만 표시):** 세 번째 항목(`앱 전체 동시 요청 수`) 바로 아래(`margin-top: 8px`)에 표준 `.callout` 실패 상자로 표시한다.

### `목록` 묶음 구조와 항목 (확정(#17, 2026-12-31))

`<form id="settings-form" noValidate>` 안에서 `동시 다운로드` 묶음 바로 아래에 구분선(`border-top: 1px solid var(--border-subtle); margin-top: 20px; padding-top: 20px`)을 두고 세 번째 `<section aria-labelledby="settings-group-listing">`으로 배치한다. 바닥글 `저장` 버튼으로 `저장`·`동시 다운로드` 묶음과 함께 저장되며, 미저장 변경 확인(`confirmingDiscard`)도 함께 받는다.

- **새 묶음(`목록`)을 두는 이유:** `저장` 묶음(새로 추가하는 다운로드 작업부터 적용)이나 `동시 다운로드` 묶음(이미 추가된 작업에 즉시 적용, 동시 요청 한도)과 성격·적용 시점이 모두 다르므로, 확정 표시 용어 `목록`을 제목으로 하는 독립 묶음으로 분리한다.
- **컨트롤 선택 이유 (네이티브 `<select>`, `1`~`50`):**
  1. 허용 범위(`1~50` 정수)만 `<option>`으로 채워 **범위를 벗어난 값·빈 값·0·소수·문자를 아예 고를 수 없게** 만든다.
  2. 바로 위 `동시 다운로드` 세 항목과 같은 행 모양(왼쪽 텍스트 열 + 오른쪽 `36px` `<select>`)·키보드 조작(화살표·`Home`/`End`·숫자 입력·`Space`/`Alt+ArrowDown`)·고대비 스타일을 그대로 이어 써 이질감이 없고, `<input type="number">`의 스크롤 휠 오동작을 막는다.
- **배치:**
  - **묶음 제목:** `<h3 id="settings-group-listing" class="text-row-title">목록</h3>` (`margin-bottom: 12px`; 항목이 하나이므로 별도 묶음 공통 안내를 중복 두지 않고 항목 설명에 적용 시점을 함께 적는다).
  - **항목 행 (`display: flex; align-items: flex-start; justify-content: space-between; gap: 12px`):**
    - 왼쪽 텍스트 열(`flex: 1; min-width: 0`): `<label htmlFor="settings-listing-batch-pages-input">한 번에 불러올 페이지 수</label>` + 짧은 설명 `<p id="settings-listing-batch-pages-help">목록 선택 창에서 한 번에 불러오는 최대 페이지 수입니다. 저장한 뒤 새로 시작하는 불러오기부터 적용됩니다. (1~50)</p>`.
    - 오른쪽 선택 상자(`flex-shrink: 0`): `<select id="settings-listing-batch-pages-input" disabled={busy}>` (`동시 다운로드` `<select>`와 동일한 크기·테두리·색 토큰, `<option value="1">1</option>`~`<option value="50">50</option>`, 기본값 `10`).
  - **범위 오류 자리 (`#settings-listing-batch-pages-error`, 엔진 범위 오류 거부 시에만 표시):** 항목 행 바로 아래(`margin-top: 8px`)에 표준 `.callout` 실패 상자로 표시한다.

| 항목 | DOM `id` | 기본값 | 선택지 (`<option>`) | 레이블 | 짧은 설명 (`aria-describedby`) |
| --- | --- | --- | --- | --- | --- |
| 한 묶음의 쪽 수 (`listingBatchPages`) | `settings-listing-batch-pages-input` | `10` | `1`~`50` | `한 번에 불러올 페이지 수` | `목록 선택 창에서 한 번에 불러오는 최대 페이지 수입니다. 저장한 뒤 새로 시작하는 불러오기부터 적용됩니다. (1~50)` |

### `프록시` 묶음 구조와 항목 (확정(#19, 2027-01-01))

`<form id="settings-form" noValidate>` 안에서 `목록` 묶음 바로 아래에 구분선(`border-top: 1px solid var(--border-subtle); margin-top: 20px; padding-top: 20px`)을 두고 네 번째 `<section aria-labelledby="settings-group-proxy">`로 배치한다. 바닥글 `저장` 버튼으로 `저장`·`동시 다운로드`·`목록` 묶음과 함께 저장되며, 미저장 변경 확인(`confirmingDiscard`)도 함께 받는다.

- **컨트롤 선택 이유 (세로 네이티브 라디오 4개 + 조건부 주소 입력란):**
  1. 선택지가 `시스템 기본값`, `직접 연결`, `HTTP`, `SOCKS5` 네 가지로 적고, `시스템 기본값`의 실제 범위(Windows 수동 프록시와 예외 목록 적용, 자동 프록시 설정 미지원)와 `직접 연결`의 차이를 사용자가 고르기 전에 한눈에 읽을 수 있어야 한다.
  2. `저장` 묶음의 `저장 형식`(`outputMode`)과 같은 `<fieldset>`·`<legend>` + 세로 네이티브 `<input type="radio">` 패턴을 재사용해 시각 구조, 키보드 조작(Tab 정류장 1개, 화살표 순환), Windows 고대비 동작을 일관되게 유지한다.
  3. `시스템 기본값`과 `직접 연결`에서는 주소를 쓰지 않으므로 `프록시 주소` 입력란을 DOM에서 숨겨 불필요한 입력·혼동과 스크롤 높이를 줄인다.
- **묶음 상단 배치:**
  1. **묶음 제목:** `<h3 id="settings-group-proxy" class="text-row-title">프록시</h3>` (`margin-bottom: 4px`).
  2. **묶음 공통 안내 (`#settings-proxy-scope-help`):** 묶음 제목 바로 아래에 한 번만 둔다(`margin-bottom: 16px`, `text-meta`, `--text-secondary`). 저장했을 때 진행 중 요청이 끊기지 않고 새 설정으로 다시 나간다는 점과 열려 있던 인증 창이 닫히고 **Clearance Session**을 다시 거쳐야 할 수 있다는 점을 미리 알려, 사용자가 실패나 오작동으로 오해하지 않게 한다. (프록시와 무관한 설정만 저장할 때는 연결과 인증 창을 건드리지 않는다는 점도 `"프록시 설정을 바꿔 저장하면"`에 자연스럽게 담는다.)
     - 문구: `프록시 설정을 바꿔 저장하면 바로 적용되며, 진행 중인 요청은 새 설정으로 다시 보냅니다. 열려 있던 인증 창은 닫히고, 보안 인증이 다시 필요할 수 있습니다.`
- **항목 1: `연결 방식` 라디오 묶음 (`<fieldset aria-describedby="settings-proxy-scope-help">`):**
  - 기본 테두리·여백을 제거(`border: 0; margin: 0; padding: 0; min-width: 0`)하고, `<legend class="mb-1.5 text-meta font-medium text-secondary">연결 방식</legend>` 아래에 `display: flex; flex-direction: column; gap: 8px`로 네 선택지를 쌓는다.
  - 각 선택지는 `저장 형식`과 동일한 가로 플렉스(`16 × 16px` 네이티브 `<input type="radio" name="proxy-mode">`, `margin-top: 2px`, `accent-color: var(--accent)`, `disabled={busy}`) + 오른쪽 텍스트 열(`flex: 1; min-width: 0`, `<label>` + `system`·`direct`에만 `<label>` 바깥의 짧은 설명 `<p id="settings-proxy-mode-{system|direct}-help">`)로 구성한다. `HTTP`와 `SOCKS5`는 이름 자체가 분명하므로 짧은 설명을 두지 않고 `aria-describedby`도 붙이지 않는다.

| 값 (`proxy.mode`) | DOM `id` | 선택지 이름 | 짧은 설명 (`aria-describedby`) |
| --- | --- | --- | --- |
| `system` *(기본)* | `settings-proxy-mode-system-input` | `시스템 기본값` | `Windows에 수동으로 설정한 프록시와 예외 목록을 따릅니다. 자동 프록시 설정은 지원하지 않습니다.` |
| `direct` | `settings-proxy-mode-direct-input` | `직접 연결` | `시스템 프록시 설정을 무시하고 사이트에 직접 연결합니다.` |
| `http` | `settings-proxy-mode-http-input` | `HTTP` | 없음 (`aria-describedby` 생략) |
| `socks5` | `settings-proxy-mode-socks5-input` | `SOCKS5` | 없음 (`aria-describedby` 생략) |

- **항목 2: `프록시 주소` 입력란 (`HTTP` 또는 `SOCKS5` 선택 시에만 표시, `margin-top: 16px`):**
  - **레이블:** `<label htmlFor="settings-proxy-address-input">프록시 주소</label>` (`text-meta`, weight `500`, `--text-secondary`, `margin-bottom: 6px`, `display: block; width: fit-content`).
  - **입력란:** `<input id="settings-proxy-address-input" type="text" dir="ltr" spellCheck={false} autoComplete="off" autoCapitalize="off" placeholder="127.0.0.1:7890" title={draftProxyAddress} readOnly={busy} />`
    - `#settings-output-template-input`과 같은 전체 폭 단일 줄 입력란(`width: 100%`, `min-width: 0`, `height: 36px`, `--font-mono`, `text-body`, `padding: 0 11px`, `border: 1px solid var(--border-control)`, `--radius-md`; `aria-invalid="true"`일 때 `border: 2px solid var(--status-failed-border)`, `padding: 0 10px`).
    - `picking`·`saving`·`완료 기록 초기화` 중에는 `readOnly`를 유지한다(절대 `disabled` 금지).
  - **형식 도움말 (`#settings-proxy-address-help`):** 입력란 바로 아래(`margin-top: 6px`, `text-meta`, `--text-secondary`)에 영구 표시한다.
    - 문구: `호스트:포트 형식으로 입력해 주세요. (예: 127.0.0.1:7890, IPv6는 [::1]:7890) 계정이 필요한 프록시는 지원하지 않습니다.`
  - **항목 오류 자리 (`#settings-proxy-address-error`, `proxy_*` 거부 시에만 표시):** 도움말 바로 아래(`margin-top: 8px`)에 표준 `.callout` 실패 상자로 표시한다.
- **선택지를 바꿨다가 돌아올 때 입력하던 주소 유지 규칙:**
  - 대화상자가 열려 있는 동안 임시 주소(`draftProxyAddress`)는 `HTTP`와 `SOCKS5`가 함께 쓰는 단일 문자열로 유지하며, `시스템 기본값`이나 `직접 연결`로 바꿨다가 돌아와도 지우지 않는다.
    - `HTTP`에 주소를 입력하다가 `SOCKS5`로 바꿔도 주소를 다시 칠 필요 없이 포트만 고치거나 그대로 쓸 수 있다.
    - 원래 `HTTP`·`SOCKS5`로 저장되어 있던 상태에서 실수로 `시스템 기본값`·`직접 연결`을 눌렀다가 원래 선택지로 돌아오면 저장된 주소가 그대로 남아 `isDirty`가 자동으로 `false`로 돌아간다.
  - 반대로 `시스템 기본값`이나 `직접 연결`이 선택되어 있는 동안에는 숨겨 보관 중인 `draftProxyAddress`를 `isDirty`와 `canSave`에서 무시하고, `update_settings` 페이로드에서는 `proxy.address`를 빈 문자열(`""`)로 보낸다.
  - 대화상자를 닫고(저장·취소·버리기) 다시 열면 모달의 임시 상태는 초기화되어 `get_settings()`가 돌려준 저장 값으로 다시 채워진다(`system`·`direct`로 저장되어 있으면 빈 문자열 `""`).
- **계약 범위 밖 항목 금지:** 계정(아이디·비밀번호) 입력란, 자동 구성 스크립트(PAC)·자동 검색(WPAD) 설정, HTTPS 프록시·SOCKS4 선택지, 사이트별 프록시, 저장 전 연결 시험 버튼은 넣지 않는다.

#### 일반 저장 오류 자리 (`#settings-save-error`)

`storage_error`, 알 수 없는 미래 `ErrorCode`, 프런트엔드 IPC 실패처럼 특정 항목(`저장 폴더`, `저장 경로 이름 규칙`, `동시 다운로드`, `목록`, `프록시`)의 잘못이 아닌 저장 실패가 발생하면 `<form id="settings-form">` 맨 아래(`프록시` 묶음 아래, `완료 기록` 묶음 위, `margin-top: 16px`)에 표준 `.callout` 실패 상자를 표시한다.

### 변경 감지(`isDirty`)와 저장 가능(`canSave`) 조건

- `normalizedDownloadRoot = draftDownloadRoot.trim()`
- `normalizedOutputTemplate = draftOutputTemplate.trim()`
- `needsProxyAddress = draftProxyMode === 'http' || draftProxyMode === 'socks5'`
- `normalizedProxyAddress = draftProxyAddress.trim()`
- `proxyDirty = draftProxyMode !== savedProxyMode || (needsProxyAddress && normalizedProxyAddress !== savedProxyAddress)` (`system`·`direct` 선택 중에는 숨겨 보관 중인 `draftProxyAddress`를 비교하지 않는다.)
- `isDirty = normalizedDownloadRoot !== saved.downloadRoot || normalizedOutputTemplate !== saved.outputTemplate || draftOutputMode !== saved.outputMode || draftMetadataSidecars !== saved.metadataSidecars || draftMaxConcurrentJobs !== saved.maxConcurrentJobs || draftMaxConcurrentSlidesPerJob !== saved.maxConcurrentSlidesPerJob || draftMaxConcurrentRequests !== saved.maxConcurrentRequests || draftListingBatchPages !== saved.listingBatchPages || proxyDirty`
- `canSave = isDirty && normalizedDownloadRoot.length > 0 && normalizedOutputTemplate.length > 0 && (!needsProxyAddress || normalizedProxyAddress.length > 0) && !busy` (네 `<select>`는 항상 허용 범위 안의 정수 값을 가지므로 별도 빈 값·범위 검사가 필요 없다. `저장 폴더`, `저장 경로 이름 규칙`, 또는 `HTTP`·`SOCKS5` 선택 시 `프록시 주소`가 공백이면 다른 항목을 바꿔도 `저장`은 비활성이다. `시스템 기본값`이나 `직접 연결`에서는 숨겨진 임시 주소가 비어 있어도 `저장`을 막지 않는다.)
- **`저장` 버튼과 실시간 미리보기의 관계:** `canSave`는 비동기 미리보기 응답에 묶지 않는다. 필수 입력란이 모두 비어 있지 않고 아홉 항목 중 변경이 있으면 `저장`이 활성 상태를 유지해, 타이핑 중 버튼이 깜박이지 않으며 `저장`을 눌렀을 때 엔진이 확정한 오류를 `role="alert"`로 바로 들을 수 있다. 어느 항목이든 바꿨다가 원래 저장된 값으로 되돌리면(다른 항목 미변경 시) `isDirty === false`가 되어 `저장`이 다시 비활성화된다.
- **편집 시 상태 정리:**
  - `#settings-download-root-input`의 `onChange`: `draftDownloadRoot`를 갱신하고, `#settings-download-root-error`·`#settings-save-error`와 저장 거부 `role="alert"` 상태 및 `confirmingDiscard`를 해제한 뒤, 디바운스 미리보기를 예약한다.
  - `#settings-output-template-input`의 `onChange`(및 토큰 삽입·`기본값으로 되돌리기`): `draftOutputTemplate`을 갱신하고, `#settings-output-template-error`의 저장 거부 `role="alert"` 상태·`#settings-save-error`·`confirmingDiscard`를 해제한 뒤 미리보기를 갱신한다. 단, `저장 폴더` 항목 오류(`#settings-download-root-error`), `#settings-concurrency-error`, `#settings-listing-batch-pages-error`, `#settings-proxy-address-error`는 해당 값을 고치기 전까지 유지한다.
  - `저장 형식` 라디오의 `onChange`: `draftOutputMode`를 갱신하고, `#settings-output-template-error`의 저장 거부 `role="alert"` 상태·`#settings-save-error`·`confirmingDiscard`를 해제한 뒤 **디바운스 없이 즉시 미리보기를 다시 요청**한다. 단, `#settings-download-root-error`·`#settings-concurrency-error`·`#settings-listing-batch-pages-error`·`#settings-proxy-address-error`는 해당 값을 고치기 전까지 유지한다.
  - `#settings-metadata-sidecars-input`의 `onChange`: `draftMetadataSidecars`를 갱신하고, `confirmingDiscard`와 `#settings-save-error`를 해제한다. 다른 항목 오류는 유지하며 미리보기를 다시 호출하지 않는다.
  - `동시 다운로드` `<select>` 3개의 `onChange`: 해당 임시 값을 갱신하고, `confirmingDiscard`·`#settings-concurrency-error`·`#settings-save-error`를 해제한다. 다른 항목 오류는 유지하며 미리보기를 다시 호출하지 않는다.
  - `#settings-listing-batch-pages-input`의 `onChange`: `draftListingBatchPages`를 갱신하고, `confirmingDiscard`·`#settings-listing-batch-pages-error`·`#settings-save-error`를 해제한다. 다른 항목 오류는 유지하며 미리보기를 다시 호출하지 않는다.
  - `프록시` 연결 방식 라디오 4개의 `onChange`: `draftProxyMode`를 갱신하고(`draftProxyAddress`는 유지), `confirmingDiscard`·`#settings-proxy-address-error`·`#settings-save-error`를 해제한다. 초점은 방금 고른 라디오에 그대로 두고 `#settings-proxy-address-input`으로 옮기지 않는다(화살표 키 탐색 유지). 다른 항목 오류는 유지하며 미리보기를 다시 호출하지 않는다.
  - `#settings-proxy-address-input`의 `onChange`: `draftProxyAddress`를 갱신하고, `confirmingDiscard`·`#settings-proxy-address-error`·`#settings-save-error`를 해제한다. 다른 항목 오류는 유지하며 미리보기를 다시 호출하지 않는다.

### Very long paths

Windows paths can exceed 150 characters (deep Korean/CJK folder trees or UNC paths such as `\\NAS-01\Media\Archive\...`).

- `#settings-download-root-input` uses `min-width: 0; flex: 1; dir="ltr"` so arbitrarily long paths scroll horizontally inside the field without stretching the modal or squeezing `찾아보기...` at `560 x 440`.
- Setting `title={draftDownloadRoot}` on the input exposes the complete path on hover.
- Whenever `pick_download_root()` returns a path, programmatically place the caret at the end of `#settings-download-root-input` (`setSelectionRange(len, len)` and `scrollLeft = scrollWidth`) so the meaningful leaf folder name is immediately visible rather than only `C:\Users\...`.
- Any `error.path` shown in a rejection callout uses `<code class="path">` (`--font-mono`, `user-select: all`, `word-break: break-all`, `overflow-wrap: anywhere`) so long paths wrap cleanly inside the modal with zero horizontal scroll.

### Native folder picker (`pick_download_root()`)

1. Clicking `찾아보기...` enters `picking` state and invokes `pick_download_root()`. It does **not** save anything.
2. **경로가 반환된 경우 (`string`):**
   - `draftDownloadRoot`만 반환된 경로로 바꾸고, `draftOutputTemplate`·`draftOutputMode`·`draftMetadataSidecars`와 `동시 다운로드` 세 임시 값, `draftListingBatchPages`, `프록시` 임시 값(`draftProxyMode`·`draftProxyAddress`)은 사용자가 바꿔 둔 값을 그대로 유지한다.
   - 표시 중인 저장·폴더 선택 오류, `aria-invalid`, `confirmingDiscard`를 지우고, 새 `downloadRoot`와 현재 `draftOutputTemplate`·`draftOutputMode`로 미리보기를 즉시 다시 요청한다.
   - `picking` 상태를 끝내고 `#settings-download-root-input`으로 초점을 옮겨 커서를 끝으로 스크롤한다(화면 낭독기가 새로 고른 경로를 바로 읽고, 키보드 사용자가 `Enter`로 저장할 수 있게 함).
3. **Resolved with `null` (user cancelled the OS dialog):**
   - Leave `draftDownloadRoot`, dirty state, and any existing error untouched.
   - Exit `picking` and return focus to `찾아보기...`.
4. **Rejected (OS picker or IPC failure):**
   - Leave `draftDownloadRoot` unchanged.
   - `picking` 상태를 끝내고 인라인 오류 상자(`settings.picker.failed`: `폴더 선택 창을 열지 못했습니다. 경로를 직접 입력해 주세요.`)를 표시한다. 한국어 문구에만 `role="alert"`를 붙이고 선택적 영문 기술 상세(`lang="en"`)는 alert 바깥에 두며, 사용자가 경로를 직접 입력할 수 있도록 `#settings-download-root-input`으로 초점을 옮긴다. (입력한 경로 자체가 거부된 것은 아니므로 입력란에 `aria-invalid="true"`를 설정하지 않는다.)

### 저장(`update_settings`)과 실패 처리

1. `저장` 버튼을 누르거나 `#settings-download-root-input`·`#settings-output-template-input`·`#settings-proxy-address-input`에서 `Enter`를 누르면(`canSave`가 참이고 IME 조합 중이 아닐 때) 진행 중인 미리보기 디바운스·요청을 무효화(`previewRequestId` 증가)하고 초점을 `#settings-download-root-input`으로 옮긴 뒤(`저장`이 비활성화될 때 초점이 떨어지지 않게 함), `saving` 상태로 들어가 `저장` 묶음 네 값(`downloadRoot.trim()`, `outputTemplate.trim()`, `outputMode`, `metadataSidecars`), `동시 다운로드` 세 값(`maxConcurrentJobs`, `maxConcurrentSlidesPerJob`, `maxConcurrentRequests`), `목록` 한 값(`listingBatchPages`), `프록시` 값(`proxy: { mode, address }` — `system`·`direct`는 `address`를 빈 문자열(`""`)로, `http`·`socks5`는 `draftProxyAddress.trim()`으로 보냄)을 모두 함께 `update_settings({ settings })`로 호출한다.
2. **성공 시:**
   - 설정 모달을 즉시 닫는다.
   - 메인 창의 `inert`를 해제하고 헤더의 `설정` 버튼으로 초점을 되돌린다.
   - 단일 공유 polite 알림 영역으로 `sr.settingsSaved`(`설정이 저장되었습니다.`)를 발화한다(4절 참조). 프록시 설정 변경으로 열려 있던 인증 창이 닫히거나 대기열 보류가 풀려 배경 상태가 바뀌면 4절과 [clearance.md](./clearance.md#4-키보드-초점-화면-읽기-wcag-21-aa)·[main-window.md](./main-window.md#5-accessibility-wcag-21-aa)의 기존 지연 알림 순서를 그대로 따른다.
3. **거부 시 (`EngineError` 또는 프런트엔드 IPC 실패):**
   - 모달을 `ready` 상태로 열어 두고, 사용자가 입력·선택한 아홉 항목의 임시 값을 모두 그대로 유지한다. `saved` 값은 바꾸지 않으므로 `isDirty`·`canSave`는 참을 유지한다.
   - 오류 성격에 따라 여섯 자리 중 **정확히 한 곳**에만 표시하고 `aria-invalid`·초점을 구분한다:
     - **`download_root_*` 오류** (`download_root_not_absolute`, `download_root_not_a_folder`, `download_root_unavailable`, `download_root_not_writable` — 다른 항목만 바꿨더라도 기존 `저장 폴더`가 그사이 접근 불가·쓰기 불가로 바뀌었으면 백엔드가 이 코드로 거부할 수 있다):
       - `저장 폴더` 아래 `#settings-download-root-error` 자리에 `.callout`을 표시한다.
       - `#settings-download-root-input`에 `aria-invalid="true"`와 `aria-describedby="settings-download-root-error settings-storage-scope-help"`를 설정하고, 초점을 `#settings-download-root-input`으로 옮긴다. `download_root_not_absolute`일 때 미리보기 자리는 중립 안내만 유지해 오류를 중복 표시하지 않는다.
     - **이름 규칙·경로 길이 오류** (`output_template_unknown_token`, `output_template_invalid_path`, `output_path_too_long`):
       - `저장 경로 이름 규칙` 아래 `#settings-output-template-error` 자리에 `.callout`을 표시한다(기존 미리보기나 입력 중 오류를 이 한 자리로 교체해 두 번 보이지 않게 한다).
       - `#settings-output-template-input`에 `aria-invalid="true"`와 `aria-describedby="settings-output-template-error settings-output-template-help"`를 설정하고, 초점을 `#settings-output-template-input`으로 옮긴다.
     - **동시 다운로드 범위 오류** (`max_concurrent_jobs_out_of_range`, `max_concurrent_slides_per_job_out_of_range`, `max_concurrent_requests_out_of_range`):
       - `동시 다운로드` 묶음 맨 아래(`앱 전체 동시 요청 수` 아래) `#settings-concurrency-error` 자리에 `.callout`을 표시한다.
       - 항목마다 오류가 따로 오므로 대응하는 `<select>`(`#settings-concurrency-jobs-input` / `#settings-concurrency-slides-input` / `#settings-concurrency-requests-input`)에만 `aria-invalid="true"`를 설정하고 `aria-describedby` 맨 앞에 `settings-concurrency-error`를 붙인 뒤 그 `<select>`로 초점을 옮긴다.
     - **목록 페이지 수 범위 오류** (`listing_batch_pages_out_of_range`, 확정(#17, 2026-12-31)):
       - `목록` 묶음 항목 아래 `#settings-listing-batch-pages-error` 자리에 `.callout`을 표시한다.
       - `#settings-listing-batch-pages-input`에 `aria-invalid="true"`와 `aria-describedby="settings-listing-batch-pages-error settings-listing-batch-pages-help"`를 설정하고, 초점을 `#settings-listing-batch-pages-input`으로 옮긴다.
     - **프록시 주소 오류** (`proxy_address_invalid`, `proxy_port_invalid`, `proxy_credentials_unsupported`, 확정(#19, 2027-01-01)):
       - `프록시 주소` 도움말 바로 아래 `#settings-proxy-address-error` 자리에 `.callout`을 표시한다.
       - `#settings-proxy-address-input`에 `aria-invalid="true"`와 `aria-describedby="settings-proxy-address-error settings-proxy-address-help"`를 설정하고, 초점을 `#settings-proxy-address-input`으로 옮긴다.
       - **계정 정보 비노출:** 한국어 오류 문구와 화면 낭독기 알림에 사용자가 입력한 `draftProxyAddress` 문자열을 그대로 끼워 넣지 않는다(엔진도 `proxy_credentials_unsupported`의 영문 상세에 계정 정보를 싣지 않는다).
     - **일반 저장 오류** (`storage_error`, 알 수 없는 미래 `ErrorCode`, 프런트엔드 IPC 실패):
       - 폼 맨 아래 `#settings-save-error` 자리에 `.callout`을 표시한다.
       - 어떤 입력란·`<select>`에도 `aria-invalid="true"`를 붙이지 않는다.
       - 초점을 다시 활성화된 `저장` 버튼으로 옮겨 키보드 사용자가 바로 재시도하거나 `Shift+Tab`으로 항목을 고칠 수 있게 한다.
   - `.callout` 내부 구성(여섯 자리 공통):
     - `<p key={errorId} id="settings-download-root-error | settings-output-template-error | settings-concurrency-error | settings-listing-batch-pages-error | settings-proxy-address-error | settings-save-error" role="alert">` 안에는 `error.code`에 대응하는 **한국어 문구만** 넣는다(저장 거부 시 매번 `key`를 증가시켜 같은 오류가 반복되어도 다시 읽히게 하며, 입력 중 미리보기 오류에서는 `role="alert"`와 `key`를 생략한다):
       - `download_root_not_absolute` → `저장 폴더는 전체 경로여야 합니다. (예: C:\Downloads)`
       - `download_root_not_a_folder` → `지정한 경로는 폴더가 아니라 파일입니다.`
       - `download_root_unavailable` → `지정한 저장 폴더에 접근할 수 없습니다. 드라이브 연결 상태나 폴더 경로를 확인해 주세요.`
       - `download_root_not_writable` → `지정한 저장 폴더에 파일을 쓸 수 없습니다. 폴더 권한이나 디스크 공간을 확인해 주세요.`
       - `output_template_unknown_token` → `사용할 수 없는 항목이 있거나 중괄호 { }의 짝이 맞지 않습니다. 위 항목만 사용해 주세요.`
       - `output_template_invalid_path` *(Issue #11에서 갱신)* → `폴더나 파일 이름으로 쓸 수 없는 규칙입니다. /의 앞뒤에는 이름을 넣고, . 또는 ..만 있는 이름과 다음 문자는 빼 주세요: < > : " \ | ? *`
       - `output_path_too_long` → `저장 폴더와 이름 규칙을 합친 경로가 너무 깁니다. 더 짧은 저장 폴더를 고르거나 이름 규칙을 줄여 주세요.`
       - `max_concurrent_jobs_out_of_range`, `max_concurrent_slides_per_job_out_of_range`, `max_concurrent_requests_out_of_range` → `동시 다운로드 설정 값이 허용 범위를 벗어났습니다. 각 항목의 허용 범위 안에서 값을 다시 선택해 주세요.`
       - `listing_batch_pages_out_of_range` *(확정(#17, 2026-12-31))* → `한 번에 불러올 페이지 수는 1~50 사이여야 합니다. 허용 범위 안에서 값을 다시 선택해 주세요.`
       - `proxy_address_invalid` *(확정(#19, 2027-01-01))* → `프록시 주소 형식이 올바르지 않습니다. 호스트:포트 형식으로 입력해 주세요. (예: 127.0.0.1:7890, IPv6는 [::1]:7890)`
       - `proxy_port_invalid` *(확정(#19, 2027-01-01))* → `프록시 포트 번호가 없거나 올바르지 않습니다. 1~65535 사이의 포트 번호를 함께 입력해 주세요. (예: 127.0.0.1:7890)`
       - `proxy_credentials_unsupported` *(확정(#19, 2027-01-01))* → `아이디나 비밀번호가 포함된 프록시 주소는 지원하지 않습니다. 계정 정보를 빼고 호스트:포트만 입력해 주세요.`
       - `storage_error` → `설정을 읽거나 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.`
       - 알 수 없는 미래 `ErrorCode` → `알 수 없는 오류로 설정을 저장하지 못했습니다.` (미리보기에서는 `알 수 없는 오류로 예시 경로를 만들지 못했습니다.`)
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
  - `계속 편집` 또는 `Escape`는 `취소` / `저장` 바닥글을 되돌리고 `#settings-download-root-input`으로 초점을 옮긴다(`저장` 묶음 네 값, `동시 다운로드` 세 값, `목록` 한 값, `프록시` 임시 값 모두 유지).
  - 아홉 항목 중 하나를 편집·전환·선택하거나 토큰 삽입·`기본값으로 되돌리기`를 실행하면 해당 입력란·컨트롤의 초점을 뺏지 않고 `취소` / `저장` 바닥글을 되돌린다(원래 저장된 값으로 돌아가면 `isDirty`가 거짓이 되어 `저장`도 함께 비활성화된다).
  - `저장하지 않고 닫기`는 `저장`·`동시 다운로드`·`목록`·`프록시` 묶음의 모든 임시 변경을 버리고(`update_settings` 호출 없음) 모달을 닫은 뒤 헤더의 `설정` 버튼으로 초점을 되돌린다.
  - `confirmingDiscard`가 이미 열린 상태에서 배경을 클릭해도 아무 일도 일어나지 않는다(실수 더블클릭으로 변경이 버려지지 않게 함).

---

## 4. Accessibility, focus, keyboard, and live announcements

### Semantic structure and focus management

- Render the dialog with `role="dialog"`, `aria-modal="true"`, `aria-labelledby="settings-dialog-title"`, and `tabIndex={-1}`.
- While Settings is open, set `inert` (and `aria-hidden="true"`) on the main-window wrapper (`<div class="app-shell">`) so pointer clicks, Tab traversal, and screen-reader virtual cursors cannot reach the main window behind the modal.
- **Main-window Tab order update:** When Settings is closed and the main window is `ready`, the header `설정` button precedes `#article-url-input` in DOM/Tab order. Initial focus on app startup stays on `#article-url-input` (so `Ctrl+V` → `Enter` remains instant; `Shift+Tab` from `#article-url-input` reaches `설정` in one keystroke).
- **항목별 ARIA 이름·상태·설명:**
  - `#settings-download-root-input`: `<label htmlFor="settings-download-root-input">저장 폴더</label>`로 이름 연결. `aria-describedby`는 기본 `"settings-storage-scope-help"`, `#settings-download-root-error`가 보일 때는 `"settings-download-root-error settings-storage-scope-help"`로 설정해 대화상자가 열릴 때 묶음 공통 범위 안내가 바로 읽히게 한다.
  - `#settings-output-template-input`: `<label htmlFor="settings-output-template-input">저장 경로 이름 규칙</label>`로 이름 연결. `aria-describedby`는 미리보기 상자가 보일 때 `"settings-output-template-help settings-output-template-preview"`, 규칙·길이 오류 상자가 보일 때 `"settings-output-template-error settings-output-template-help"`로 설정한다(묶음 공통 범위 안내는 중복 낭독을 피하기 위해 다시 붙이지 않는다).
  - **미리보기 상자와 입력 중 오류의 화면 낭독기 침묵 규칙:** `#settings-output-template-preview`와 입력 중 미리보기 오류(`.callout`)에는 `aria-live`, `role="status"`, `role="alert"`를 절대 붙이지 않는다. 타이핑이나 디바운스마다 긴 파일 경로와 중간 문법 오류가 반복 낭독되는 것을 막고, 사용자가 `저장`을 눌러 거부되었을 때만 `role="alert"`로 한 번 알린다.
  - **토큰 삽입 막대 (`role="toolbar"`, `aria-label="이름에 넣을 항목"`):** 8개 토큰 버튼이 Tab 순서를 길게 늘이지 않도록 **roving `tabindex`**를 쓴다. 활성 토큰 버튼 1개만 `tabIndex={0}`이고 나머지 7개는 `tabIndex={-1}`이어서, 막대 전체가 Tab 순서에서 정류장 1개만 차지한다.
  - **`저장 형식` 라디오 묶음 (`<fieldset>`):** `<fieldset>`과 `<legend>저장 형식</legend>` 안에 같은 `name="output-mode"`를 공유하는 네이티브 `<input type="radio">` 3개를 두어 화면 낭독기에 묶음 이름(`저장 형식`), 역할(`라디오 버튼`), 간결한 선택지 이름(`폴더만` / `.cbz 파일만` / `폴더와 .cbz 둘 다`), 선택 상태와 순번(`3개 중 1` 등), `busy` 중 `사용 불가` 상태를 전달한다. 각 라디오에 `aria-describedby="settings-output-mode-{folder|cbz|folderAndCbz}-help"`로 선택지별 짧은 설명을 연결하며, 묶음 공통 범위 안내는 중복 낭독을 피하기 위해 다시 붙이지 않는다. 브라우저 기본 규칙에 따라 묶음 전체가 Tab 순서에서 정류장 1개(현재 선택된 라디오)만 차지한다.
  - `#settings-metadata-sidecars-input`: 네이티브 `<input type="checkbox">`와 `<label htmlFor="settings-metadata-sidecars-input">메타데이터 파일 저장</label>`을 연결해 화면 읽기 프로그램에 역할(`체크 상자`), 접근 가능한 이름(`메타데이터 파일 저장`), 상태(`선택됨` / `선택 안 됨`, `busy` 중 `사용 불가`)를 전달한다. `aria-describedby="settings-metadata-sidecars-help"`로 짧은 설명(`ComicInfo.xml`, `info.json` 안내)을 연결하며, 묶음 공통 범위 안내는 중복 낭독을 피하기 위해 다시 붙이지 않는다.
  - **`동시 다운로드` `<select>` 3개 (`#settings-concurrency-jobs-input`, `#settings-concurrency-slides-input`, `#settings-concurrency-requests-input`):**
    - 각 `<select>`를 대응 `<label htmlFor="...">`(`동시에 받는 다운로드 작업 수`, `작업마다 동시에 받는 이미지 수`, `앱 전체 동시 요청 수`)로 연결해 화면 낭독기에 역할(`콤보 상자`), 접근 가능한 이름, 현재 선택된 숫자 값과 순번(`5개 중 2` 등), `busy` 중 `사용 불가` 상태를 전달한다.
    - `#settings-concurrency-jobs-input`(묶음 첫 항목): `aria-describedby`는 기본 `"settings-concurrency-jobs-help settings-concurrency-scope-help"`로 설정해 사용자가 `동시 다운로드` 묶음에 들어올 때 즉시 적용·감소 시 비중단·요청 제한 안내가 한 번 읽히게 한다. `#settings-concurrency-error`가 이 항목을 가리킬 때는 `"settings-concurrency-error settings-concurrency-jobs-help settings-concurrency-scope-help"`로 설정한다.
    - `#settings-concurrency-slides-input`, `#settings-concurrency-requests-input`: `aria-describedby`는 기본 각 항목 설명(`"settings-concurrency-slides-help"`, `"settings-concurrency-requests-help"`)만 연결해 묶음 공통 안내가 중복 낭독되지 않게 한다. `#settings-concurrency-error`가 해당 항목을 가리킬 때만 맨 앞에 `settings-concurrency-error`를 덧붙인다.
  - **`목록` `<select>` (`#settings-listing-batch-pages-input`, 확정(#17, 2026-12-31)):** `<label htmlFor="settings-listing-batch-pages-input">한 번에 불러올 페이지 수</label>`로 이름을 연결하고, `aria-describedby`는 기본 `"settings-listing-batch-pages-help"`, `#settings-listing-batch-pages-error`가 보일 때는 `"settings-listing-batch-pages-error settings-listing-batch-pages-help"`로 설정한다.
  - **`프록시` 라디오 묶음과 주소 입력란 (확정(#19, 2027-01-01)):**
    - `<fieldset aria-describedby="settings-proxy-scope-help">`와 `<legend>연결 방식</legend>` 안에 같은 `name="proxy-mode"`를 공유하는 네이티브 `<input type="radio">` 4개를 둔다. `aria-describedby="settings-proxy-scope-help"`를 `<fieldset>`에 두어 묶음에 처음 들어올 때 저장 시 즉시 적용·인증 창 닫힘·재인증 안내가 한 번 읽히고, 라디오 사이를 화살표로 옮겨 다닐 때는 반복 낭독되지 않게 한다. `system`·`direct` 라디오에만 각 선택지 설명 `aria-describedby="settings-proxy-mode-{system|direct}-help"`를 연결하고, `HTTP`·`SOCKS5` 라디오에는 `aria-describedby`를 붙이지 않는다. 묶음 전체가 Tab 순서에서 정류장 1개(현재 선택된 라디오)만 차지한다.
    - `#settings-proxy-address-input`(`HTTP`·`SOCKS5` 선택 시에만 존재): `<label htmlFor="settings-proxy-address-input">프록시 주소</label>`로 이름을 연결하고, `aria-describedby`는 기본 `"settings-proxy-address-help"`, `#settings-proxy-address-error`가 보일 때는 `"settings-proxy-address-error settings-proxy-address-help"`로 설정한다.
- **초점 전환:**
  1. 모달 열기 (`loading`) → 대화상자 요소(`tabIndex={-1}`).
  2. `get_settings()` 성공 (`ready`) → `#settings-download-root-input`.
  3. `get_settings()` 실패 (`load_error`) → `다시 불러오기`.
  4. `pick_download_root()` 경로 반환 → `#settings-download-root-input`(커서를 끝으로 이동); `null` 반환 → `찾아보기...`; 거부 → `#settings-download-root-input`.
  5. 토큰 삽입 또는 `기본값으로 되돌리기` 실행 → `#settings-output-template-input`(삽입된 토큰 뒤 또는 문자열 끝으로 커서 이동).
  6. `update_settings()` 시작 (`saving`) → `#settings-download-root-input`(`readOnly` 유지).
  7. `update_settings()` 거부 → `download_root_*` 오류이면 `#settings-download-root-input`, `output_template_*`·`output_path_too_long` 오류이면 `#settings-output-template-input`, `max_concurrent_*_out_of_range` 오류이면 해당 `<select>`, `listing_batch_pages_out_of_range` 오류이면 `#settings-listing-batch-pages-input`, `proxy_address_invalid`·`proxy_port_invalid`·`proxy_credentials_unsupported` 오류이면 `#settings-proxy-address-input`, 일반 저장 오류(`storage_error`, 알 수 없는 코드, IPC 실패)이면 `저장` 버튼.
  8. 변경이 있는 상태에서 닫기 시도 (`confirmingDiscard`) → `계속 편집`.
  9. 모달 닫힘(저장, 취소, 버리기) → 메인 창의 `inert`를 해제하고 헤더의 `설정` 버튼으로 동기 복귀.
- **초점 가두기(Focus trap):** `Tab`은 마지막 활성 컨트롤에서 첫 컨트롤(`×`)로, `Shift+Tab`은 첫 컨트롤에서 마지막으로 순환한다. 초점 가두기 대상에 `<select>`를 포함하고 `tabIndex < 0`인 비활성 roving 토큰 버튼은 제외하며(`:is(button, input, select):enabled:not([tabindex="-1"])`), `저장 형식`과 `프록시` 라디오 묶음은 브라우저 기본 Tab 이동대로 각각 선택된 라디오 1개만 정류장이 된다.
  - `ready` 상태 Tab 순서: `×` (`닫기`) → `#settings-download-root-input` → `찾아보기...` → `기본값으로 되돌리기`(비활성일 때 건너뜀) → `#settings-output-template-input` → 토큰 삽입 막대(활성 토큰 1개) → `저장 형식` 라디오 묶음(선택된 라디오 1개) → `#settings-metadata-sidecars-input` (`메타데이터 파일 저장`) → `#settings-concurrency-jobs-input` → `#settings-concurrency-slides-input` → `#settings-concurrency-requests-input` → `#settings-listing-batch-pages-input` → `프록시` 연결 방식 라디오 묶음(선택된 라디오 1개) → `#settings-proxy-address-input`(`HTTP`·`SOCKS5`일 때만) → *(폼 바깥 `완료 기록 초기화`, [redownload.md](./redownload.md#7-접근성-wcag-21-aa-키보드-고대비-좁은-창) 참조)* → `취소` → `저장`(비활성일 때 건너뜀).
  - `confirmingDiscard` 상태 Tab 순서: `×` (`닫기`) → `#settings-download-root-input` → `찾아보기...` → `기본값으로 되돌리기`(비활성일 때 건너뜀) → `#settings-output-template-input` → 토큰 삽입 막대(활성 토큰 1개) → `저장 형식` 라디오 묶음(선택된 라디오 1개) → `#settings-metadata-sidecars-input` (`메타데이터 파일 저장`) → `#settings-concurrency-jobs-input` → `#settings-concurrency-slides-input` → `#settings-concurrency-requests-input` → `#settings-listing-batch-pages-input` → `프록시` 연결 방식 라디오 묶음(선택된 라디오 1개) → `#settings-proxy-address-input`(`HTTP`·`SOCKS5`일 때만) → *(폼 바깥 `완료 기록 초기화`)* → `계속 편집` → `저장하지 않고 닫기`.
  - `saving` 상태 Tab 순서: `readOnly`인 `#settings-download-root-input`, `#settings-output-template-input`, (표시 중일 때) `#settings-proxy-address-input`만 활성(나머지 버튼·토큰·라디오·체크 상자·`<select>`는 모두 `disabled`).
  - `load_error` 상태 Tab 순서: `×` (`닫기`) → `다시 불러오기` → `취소`.
- **열린 동안 전역 단축키 억제:** 설정이 열린 동안 메인 창의 `Ctrl+L`은 동작하지 않는다.

### 키보드 규칙 (한국어 IME 포함)

`Enter`와 `Escape` 핸들러는 기존처럼 `if (event.nativeEvent.isComposing || event.key === 'Process' || event.keyCode === 229) return`으로 보호해 한국어 조합 중 조기 저장·닫기를 막는다.

| 키 | 위치 | 동작 |
| --- | --- | --- |
| `Enter` | `#settings-download-root-input`, `#settings-output-template-input`, `#settings-proxy-address-input` | `canSave`가 참이고 IME 조합 중이 아니면 제출·저장한다. 그 외에는 무시한다. |
| `ArrowRight` / `ArrowDown`, `ArrowLeft` / `ArrowUp`, `Home` / `End` | 토큰 삽입 막대 안 토큰 버튼 | 다음·이전·첫·마지막 토큰 버튼으로 초점과 `tabIndex={0}`을 옮긴다(끝과 처음은 순환). |
| `Enter` / `Space` | 토큰 삽입 막대 안 토큰 버튼 | 해당 토큰을 `#settings-output-template-input`의 마지막 커서·선택 위치에 삽입하고 입력란(토큰 바로 뒤)으로 초점을 옮긴다. |
| `Enter` / `Space` | `기본값으로 되돌리기` | `draftOutputTemplate`을 기본값 `[{artist}] {title} ({id})`로 되돌리고 `#settings-output-template-input` 끝으로 초점을 옮긴다. |
| `ArrowDown` / `ArrowRight`, `ArrowUp` / `ArrowLeft` | `저장 형식` 라디오 버튼 3개 | 다음·이전 선택지로 초점과 선택을 옮긴다(끝과 처음은 순환, 네이티브 라디오 동작). `isDirty`·`canSave`를 즉시 갱신하고 `confirmingDiscard`·일반 저장 오류·이름 규칙 저장 거부 alert를 해제하며, 디바운스 없이 즉시 미리보기를 다시 요청한다. |
| `ArrowDown` / `ArrowRight`, `ArrowUp` / `ArrowLeft` | `프록시` 연결 방식 라디오 버튼 4개 | 다음·이전 선택지로 초점과 선택을 옮긴다(끝과 처음은 순환, 네이티브 라디오 동작). `isDirty`·`canSave`를 즉시 갱신하고 `confirmingDiscard`·`#settings-proxy-address-error`·`#settings-save-error`를 해제하며 경로 미리보기는 호출하지 않는다. `HTTP`·`SOCKS5`로 옮겨 가도 초점을 `#settings-proxy-address-input`으로 자동 이동하지 않는다. |
| `Enter` | `저장 형식` 라디오 버튼 3개, `프록시` 연결 방식 라디오 버튼 4개 | 아무 동작도 하지 않는다(브라우저 기본 동작인 폼 제출을 막아, 선택 전환 의도로 `Enter`를 눌렀을 때 의도치 않게 저장되는 일을 막는다). |
| `Space` | `#settings-metadata-sidecars-input` | 체크 상태를 전환한다(네이티브 체크 상자 동작). `isDirty`·`canSave`를 즉시 갱신하고 `confirmingDiscard`나 일반 저장 오류를 해제한다. |
| `Enter` | `#settings-metadata-sidecars-input` | 아무 동작도 하지 않는다(브라우저 기본 동작인 폼 제출을 막아, 체크 전환 의도로 `Enter`를 눌렀을 때 의도치 않게 저장되는 일을 막는다). |
| `ArrowUp` / `ArrowDown` / `Home` / `End` / 숫자 키 / `Space` / `Alt+ArrowDown` | `동시 다운로드` `<select>` 3개, `목록` `<select>` 1개 | 네이티브 콤보 상자 동작으로 허용 범위 안의 값을 바꾼다. `isDirty`·`canSave`를 즉시 갱신하고 `confirmingDiscard`·해당 묶음 범위 오류·`#settings-save-error`를 해제하며 경로 미리보기는 호출하지 않는다. |
| `Enter` | `동시 다운로드` `<select>` 3개, `목록` `<select>` 1개 | 드롭다운 목록이 열려 있으면 강조된 값을 확정하고 목록을 닫는다. 목록이 닫혀 있을 때는 폼을 제출하지 않는다(네이티브 `<select>` 동작 유지). |
| `Escape` | 대화상자 안 어디서나 | `<select>` 드롭다운 목록이 열려 있으면 네이티브 동작대로 목록만 먼저 닫는다. `saving`, `picking`, IME 조합 중에는 무시. `confirmingDiscard`이면 확인을 취소하고 `#settings-download-root-input`에 초점. `isDirty`가 참이면 `confirmingDiscard`로 들어가 `계속 편집`에 초점. 그 외에는 닫고 `설정`에 초점. |
| `Tab` / `Shift+Tab` | 대화상자 안 어디서나 | 대화상자 안 Tab 가능 활성 컨트롤 사이를 순환한다(초점 가두기). |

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
  - 모든 버튼(`설정`, `×`, `찾아보기...`, `기본값으로 되돌리기`, 토큰 버튼 8개, `취소`, `저장`, `계속 편집`, `저장하지 않고 닫기`)은 `1px solid ButtonText`를 유지하고, `:focus-visible`은 `2px solid Highlight`를 쓴다.
  - `.path-preview` 상자는 `border: 1px solid CanvasText`를 유지해 미리보기 경계가 분명히 보이게 한다.
  - `저장 형식` 라디오 버튼 3개, `프록시` 라디오 버튼 4개, `#settings-metadata-sidecars-input`은 네이티브 `<input type="radio">`·`<input type="checkbox">`이므로 Windows 고대비 시스템 색(`ButtonText` / `Highlight`)과 선택 표시를 그대로 따른다(`input:not([type='checkbox'], [type='radio'])`로 강제 테두리가 네이티브 선택 표시를 가리지 않게 한다).
  - `#settings-proxy-address-input`은 다른 텍스트 `<input>`과 동일하게 `1px solid ButtonText` 테두리를 유지하고 `aria-invalid="true"`일 때 `border-width: 2px`, `:focus-visible`일 때 `2px solid Highlight`를 적용한다.
  - `동시 다운로드` `<select>` 3개와 `목록` `<select>` 1개(`#settings-listing-batch-pages-input`)는 `textarea`·텍스트 `<input>`과 함께 `1px solid ButtonText` 테두리를 유지하며, `select:disabled`는 `GrayText`, `select[aria-invalid='true']`는 `border-width: 2px`를 적용한다.
  - Inline discard confirmation bar uses `border-top: 2px solid CanvasText` and `background: Canvas`.
- **모션 감소 (`@media (prefers-reduced-motion: reduce)`):**
  - Backdrop and modal appear immediately (`--duration-fast: 0ms`); no scale/fade animation.
  - `저장 중...` spinner does not rotate (label stays visible).
  - 미리보기 계산 상태(`계산 중...`), 라디오·체크 상자·`<select>` 전환, `프록시 주소` 입력란 표시·숨김에는 별도 애니메이션을 넣지 않으므로 추가 규칙이 필요 없다.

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

**라디오 버튼 (`저장 형식`, Issue #11), 체크 상자 (`메타데이터 파일 저장`, Issue #10), `저장 경로 이름 규칙` (Issue #9):**
- 새 CSS 색 토큰을 추가하지 않는다. 기존 밝은·어두운 테마 토큰을 그대로 쓰며 WCAG 2.1 AA 대비 기준(일반 텍스트 `>= 4.5:1`, 비텍스트 테두리 `>= 3.0:1`)을 만족한다.
  - `기본값으로 되돌리기`: 글자 `--accent`(`--bg-card` 위 `6.31:1` / `6.19:1`), 호버 `--bg-hover`(`5.57:1` / `5.13:1`), 비활성 `--disabled-text`(`--bg-card` 위 `5.98:1` / `5.81:1`).
  - 토큰 삽입 버튼: 배경 `--bg-subtle`, 테두리 `--border-control`(`--bg-card` 대비 `3.31:1` / `3.34:1`), 토큰 `--text-primary`(`16.84:1` / `13.06:1`), 한국어 뜻 `--text-secondary`(`7.17:1` / `7.83:1`), 호버 `--bg-hover`(`--text-secondary` `6.67:1` / `7.10:1`), 비활성 `--disabled-bg` / `--disabled-text`(`4.83:1` / `4.89:1`).
  - 미리보기 상자(`.path-preview`): 배경 `--bg-subtle`, 테두리 `--border-subtle`, 제목·`folderAndCbz` 보조 안내 `--text-secondary`(`7.17:1` / `7.83:1`), 경로 `--text-primary`(`16.84:1` / `13.06:1`), 계산 중·중립 안내 `--text-muted`(`5.79:1` / `5.24:1`).
  - 라디오 버튼·체크 상자: `--accent`(`6.31:1` / `6.19:1`), `--text-primary`(`17.74:1` / `14.29:1`), `--text-secondary`(`7.56:1` / `8.57:1`), `--focus-ring`.
  - `동시 다운로드`·`목록` `<select>` (Issue #15 · #17) 및 `프록시` 묶음 (Issue #19): 새 CSS 색 토큰과 새 글꼴을 추가하지 않는다. 기존 입력란·라디오·보조 버튼·`.callout`과 같은 `--bg-card`, `--bg-hover`, `--border-control`(`3.31:1` / `3.34:1`), `--border-subtle`, `--text-primary`(`17.74:1` / `14.29:1`), `--text-secondary`(`7.56:1` / `8.57:1`), `--text-muted`(`6.10:1` / `5.73:1`, placeholder), `--disabled-bg` / `--disabled-text`(`4.83:1` / `4.89:1`), `--accent`(`6.31:1` / `6.19:1`), `--status-failed-border`(`4.23:1` / `5.58:1`), `--focus-ring`을 그대로 쓴다.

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
| `settings.outputTemplate.label` | `저장 경로 이름 규칙` | 이름 규칙 입력란 `<label>` |
| `settings.outputTemplate.reset` | `기본값으로 되돌리기` | 이름 규칙을 기본값 `[{artist}] {title} ({id})`로 되돌리는 보조 버튼 |
| `settings.outputTemplate.help` | `아래 항목을 누르면 커서 위치에 들어갑니다. /를 쓰면 하위 폴더로 나뉩니다.` | 이름 규칙 입력란 아래 도움말(`aria-describedby`) |
| `settings.outputTemplate.tokensAria` | `이름에 넣을 항목` | 8개 토큰 삽입 막대(`role="toolbar"`)의 `aria-label` |
| `settings.outputTemplate.token.artist` | `작가` | `{artist}` 토큰 버튼의 한국어 뜻 |
| `settings.outputTemplate.token.title` | `제목` | `{title}` 토큰 버튼의 한국어 뜻 |
| `settings.outputTemplate.token.id` | `작품 번호` | `{id}` 토큰 버튼의 한국어 뜻 |
| `settings.outputTemplate.token.group` | `그룹` | `{group}` 토큰 버튼의 한국어 뜻 |
| `settings.outputTemplate.token.parody` | `원작` | `{parody}` 토큰 버튼의 한국어 뜻 |
| `settings.outputTemplate.token.character` | `캐릭터` | `{character}` 토큰 버튼의 한국어 뜻 |
| `settings.outputTemplate.token.language` | `언어` | `{language}` 토큰 버튼의 한국어 뜻 |
| `settings.outputTemplate.token.category` | `분류` | `{category}` 토큰 버튼의 한국어 뜻 |
| `settings.outputTemplate.previewLabel` | `예시 작품 저장 경로` | 미리보기 상자 제목(예시 작품 기준 최종 저장 경로임을 표시) |
| `settings.outputTemplate.previewBothNote` *(Issue #11 추가)* | `같은 위치에 같은 이름의 .cbz 파일도 함께 저장됩니다.` | 지금 화면에 보이는 예시 경로가 `folderAndCbz` 응답일 때 경로 아래 보조 안내(새 응답 전까지는 이전 경로·이전 안내 유지) |
| `settings.outputTemplate.previewCalculating` | `계산 중...` | 이전 결과가 없는 최초 계산 중 본문 문구 및 재계산이 `150ms` 이상 걸릴 때 상단 오른쪽 보조 표시 |
| `settings.outputTemplate.previewNeedsRoot` | `저장 폴더를 입력하면 예시 경로를 표시합니다.` | `저장 폴더`가 비어 있어 미리보기를 만들 수 없을 때 |
| `settings.outputTemplate.previewInvalidRoot` | `저장 폴더가 올바르지 않아 예시 경로를 표시할 수 없습니다.` | `저장 폴더` 오류(`download_root_*`)로 미리보기를 만들 수 없을 때 |
| `settings.outputMode.label` *(Issue #11 추가)* | `저장 형식` | **Output Mode** 라디오 묶음 `<legend>` |
| `settings.outputMode.folder.label` *(Issue #11 추가)* | `폴더만` | `outputMode === "folder"` 라디오 선택지 `<label>` |
| `settings.outputMode.folder.help` *(Issue #11 추가)* | `이미지를 작품 폴더에 그대로 저장합니다.` | `folder` 선택지 짧은 설명(`aria-describedby`) |
| `settings.outputMode.cbz.label` *(Issue #11 추가)* | `.cbz 파일만` | `outputMode === "cbz"` 라디오 선택지 `<label>` |
| `settings.outputMode.cbz.help` *(Issue #11 추가)* | `이미지를 만화 리더에서 열 수 있는 .cbz 파일 하나로 묶어 저장합니다.` | `cbz` 선택지 짧은 설명(`aria-describedby`) |
| `settings.outputMode.folderAndCbz.label` *(Issue #11 추가)* | `폴더와 .cbz 둘 다` | `outputMode === "folderAndCbz"` 라디오 선택지 `<label>` |
| `settings.outputMode.folderAndCbz.help` *(Issue #11 추가)* | `작품 폴더와 .cbz 파일을 함께 저장합니다. 저장 공간을 약 두 배 사용합니다.` | `folderAndCbz` 선택지 짧은 설명(`aria-describedby`) |
| `settings.metadataSidecars.label` | `메타데이터 파일 저장` | **Metadata Sidecar** 체크 상자 `<label>` |
| `settings.metadataSidecars.help` *(Issue #11 갱신)* | `완료된 작품의 폴더나 .cbz 파일 안에 제목과 작가 같은 작품 정보를 ComicInfo.xml과 info.json으로 함께 저장합니다. 이 파일을 지원하는 만화 리더나 미디어 서버에서 작품 정보를 볼 수 있습니다.` | 체크 상자 아래 짧은 설명(`aria-describedby`) |
| `settings.group.concurrency` *(확정(#15, 2026-12-31))* | `동시 다운로드` | `동시 다운로드` 묶음 `<h3>` 제목 |
| `settings.concurrency.scopeHelp` *(확정(#15, 2026-12-31))* | `저장하면 이미 추가된 다운로드 작업에도 바로 적용됩니다. 값을 낮춰도 이미 받고 있는 것은 끊기지 않습니다. 값을 많이 높이면 사이트에서 요청을 제한할 수 있습니다.` | `동시 다운로드` 묶음 상단 안내(즉시 적용·비중단·요청 제한 안내) |
| `settings.concurrency.jobs.label` *(확정(#15, 2026-12-31))* | `동시에 받는 다운로드 작업 수` | 동시 **Download Job** 수 `<select>` `<label>` |
| `settings.concurrency.jobs.help` *(확정(#15, 2026-12-31))* | `한 번에 함께 진행할 다운로드 작업 수입니다. (1~5)` | 동시 **Download Job** 수 짧은 설명(`aria-describedby`) |
| `settings.concurrency.slides.label` *(확정(#15, 2026-12-31))* | `작업마다 동시에 받는 이미지 수` | 작업당 동시 **Slide** 수 `<select>` `<label>` |
| `settings.concurrency.slides.help` *(확정(#15, 2026-12-31))* | `진행 중인 작업 하나에서 동시에 받는 이미지 수입니다. (1~10)` | 작업당 동시 **Slide** 수 짧은 설명(`aria-describedby`) |
| `settings.concurrency.requests.label` *(확정(#15, 2026-12-31))* | `앱 전체 동시 요청 수` | 앱 전체 동시 요청 수 `<select>` `<label>` |
| `settings.concurrency.requests.help` *(확정(#15, 2026-12-31))* | `앱 전체에서 동시에 보내는 요청의 최대 수입니다. 위 두 값을 높여도 이 한도를 넘지 않으며, 이미지뿐 아니라 표지와 목록을 불러오는 요청도 함께 셉니다. (8~12)` | 앱 전체 동시 요청 수 짧은 설명(`aria-describedby`) |
| `settings.group.listing` *(확정(#17, 2026-12-31))* | `목록` | `목록` 묶음 `<h3>` 제목 |
| `settings.listing.batchPages.label` *(확정(#17, 2026-12-31))* | `한 번에 불러올 페이지 수` | 목록 한 번에 불러올 페이지 수 `<select>` `<label>` |
| `settings.listing.batchPages.help` *(확정(#17, 2026-12-31))* | `목록 선택 창에서 한 번에 불러오는 최대 페이지 수입니다. 저장한 뒤 새로 시작하는 불러오기부터 적용됩니다. (1~50)` | 목록 한 번에 불러올 페이지 수 짧은 설명(`aria-describedby`) |
| `settings.group.proxy` *(확정(#19, 2027-01-01))* | `프록시` | `프록시` 묶음 `<h3>` 제목 |
| `settings.proxy.scopeHelp` *(확정(#19, 2027-01-01))* | `프록시 설정을 바꿔 저장하면 바로 적용되며, 진행 중인 요청은 새 설정으로 다시 보냅니다. 열려 있던 인증 창은 닫히고, 보안 인증이 다시 필요할 수 있습니다.` | `프록시` 묶음 상단 안내(즉시 적용·진행 중 요청 재전송·인증 창 닫힘·재인증 가능성) |
| `settings.proxy.mode.label` *(확정(#19, 2027-01-01))* | `연결 방식` | 프록시 연결 방식 라디오 묶음 `<legend>` |
| `settings.proxy.mode.system.label` *(확정(#19, 2027-01-01))* | `시스템 기본값` | `system` 라디오 선택지 `<label>` |
| `settings.proxy.mode.system.help` *(확정(#19, 2027-01-01))* | `Windows에 수동으로 설정한 프록시와 예외 목록을 따릅니다. 자동 프록시 설정은 지원하지 않습니다.` | `system` 선택지 짧은 설명(`aria-describedby`) |
| `settings.proxy.mode.direct.label` *(확정(#19, 2027-01-01))* | `직접 연결` | `direct` 라디오 선택지 `<label>` |
| `settings.proxy.mode.direct.help` *(확정(#19, 2027-01-01))* | `시스템 프록시 설정을 무시하고 사이트에 직접 연결합니다.` | `direct` 선택지 짧은 설명(`aria-describedby`) |
| `settings.proxy.mode.http.label` *(확정(#19, 2027-01-01))* | `HTTP` | `http` 라디오 선택지 `<label>` |
| `settings.proxy.mode.socks5.label` *(확정(#19, 2027-01-01))* | `SOCKS5` | `socks5` 라디오 선택지 `<label>` |
| `settings.proxy.address.label` *(확정(#19, 2027-01-01))* | `프록시 주소` | `HTTP`·`SOCKS5` 선택 시 표시하는 주소 입력란 `<label>` |
| `settings.proxy.address.placeholder` *(확정(#19, 2027-01-01))* | `127.0.0.1:7890` | 프록시 주소 입력란 `placeholder` |
| `settings.proxy.address.help` *(확정(#19, 2027-01-01))* | `호스트:포트 형식으로 입력해 주세요. (예: 127.0.0.1:7890, IPv6는 [::1]:7890) 계정이 필요한 프록시는 지원하지 않습니다.` | 프록시 주소 입력란 아래 도움말(`aria-describedby`) |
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
| `output_template_unknown_token` | `사용할 수 없는 항목이 있거나 중괄호 { }의 짝이 맞지 않습니다. 위 항목만 사용해 주세요.` | 모르는 토큰 또는 짝이 맞지 않는 `{` `}`로 미리보기·저장이 거부될 때 |
| `output_template_invalid_path` *(Issue #11 갱신)* | `폴더나 파일 이름으로 쓸 수 없는 규칙입니다. /의 앞뒤에는 이름을 넣고, . 또는 ..만 있는 이름과 다음 문자는 빼 주세요: < > : " \ \| ? *` | 빈 값, 빈 구간, `.`·`..`, 드라이브 표기, 직접 쓴 금지 문자·제어 문자로 미리보기·저장이 거부될 때 |
| `output_path_too_long` | `저장 폴더와 이름 규칙을 합친 경로가 너무 깁니다. 더 짧은 저장 폴더를 고르거나 이름 규칙을 줄여 주세요.` | `저장 폴더`와 이름 규칙을 합친 경로가 최대 길이를 넘어 미리보기·저장이 거부될 때 |
| `max_concurrent_jobs_out_of_range`, `max_concurrent_slides_per_job_out_of_range`, `max_concurrent_requests_out_of_range` *(확정(#15, 2026-12-31), `error.settings.concurrencyOutOfRange`)* | `동시 다운로드 설정 값이 허용 범위를 벗어났습니다. 각 항목의 허용 범위 안에서 값을 다시 선택해 주세요.` | 동시 다운로드 세 값 중 하나가 허용 범위를 벗어나 엔진이 `update_settings`를 거부할 때(셋 다 같은 문구 사용) |
| `listing_batch_pages_out_of_range` *(확정(#17, 2026-12-31), `error.settings.listingBatchPagesOutOfRange`)* | `한 번에 불러올 페이지 수는 1~50 사이여야 합니다. 허용 범위 안에서 값을 다시 선택해 주세요.` | 한 번에 불러올 페이지 수가 허용 범위(`1~50`)를 벗어나 엔진이 `update_settings`를 거부할 때 |
| `proxy_address_invalid` *(확정(#19, 2027-01-01))* | `프록시 주소 형식이 올바르지 않습니다. 호스트:포트 형식으로 입력해 주세요. (예: 127.0.0.1:7890, IPv6는 [::1]:7890)` | 프록시 주소 형식이 틀리거나 비어 있어 `update_settings`가 거부될 때 |
| `proxy_port_invalid` *(확정(#19, 2027-01-01))* | `프록시 포트 번호가 없거나 올바르지 않습니다. 1~65535 사이의 포트 번호를 함께 입력해 주세요. (예: 127.0.0.1:7890)` | 프록시 포트가 없거나 `1~65535` 범위를 벗어나 `update_settings`가 거부될 때 |
| `proxy_credentials_unsupported` *(확정(#19, 2027-01-01))* | `아이디나 비밀번호가 포함된 프록시 주소는 지원하지 않습니다. 계정 정보를 빼고 호스트:포트만 입력해 주세요.` | 프록시 주소에 계정 정보가 있어 `update_settings`가 거부될 때(계정 정보는 오류 문구·로그에 노출하지 않음) |
| `storage_error` *(Download Job wording, also in `main-window.md`)* | `앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` | SQLite / app data failure on a **Download Job** |
| `error.settings.storage` *(Settings override for `storage_error`)* | `설정을 읽거나 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` | SQLite / app data failure during `get_settings` or `update_settings` |
| `error.settings.loadUnknown` | `알 수 없는 오류로 설정을 불러오지 못했습니다.` | Fallback for unrecognized `ErrorCode` on `get_settings()` |
| `error.settings.saveUnknown` | `알 수 없는 오류로 설정을 저장하지 못했습니다.` | Fallback for unrecognized `ErrorCode` on `update_settings()` |
| `error.settings.previewUnknown` | `알 수 없는 오류로 예시 경로를 만들지 못했습니다.` | 미리보기 명령이 인식하지 못한 미래 `ErrorCode`로 거부될 때 |

*(프런트엔드 IPC 실패(`get_settings()`, `update_settings()`, 경로 미리보기 명령)는 `error.ipc.unavailable` 문구 `다운로더 서비스가 응답하지 않습니다.`를 공통으로 쓴다.)*

---

## 7. Wireframes

### 기본 `ready` / 편집 상태 (`560 × 440`·`860 × 620` 모두 본문만 세로 스크롤)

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
|         | | C:\Users\user\Downloads\HentaiPaw  | | 찾아보기... | |         |
|         | +------------------------------------+ +-------------+ |         |
|         |                                                        |         |
|         | 저장 경로 이름 규칙                기본값으로 되돌리기 |         |
|         | +----------------------------------------------------+ |         |
|         | | [{artist}] {title} ({id})                          | |         |
|         | +----------------------------------------------------+ |         |
|         | 아래 항목을 누르면 커서 위치에 들어갑니다. /를 쓰면    |         |
|         | 하위 폴더로 나뉩니다.                                  |         |
|         | [{artist} 작가] [{title} 제목] [{id} 작품 번호]        |         |
|         | [{group} 그룹] [{parody} 원작] [{character} 캐릭터]    |         |
|         | [{language} 언어] [{category} 분류]                    |         |
|         | +----------------------------------------------------+ |         |
|         | | 예시 작품 저장 경로                                | |         |
|         | | C:\Users\user\Downloads\HentaiPaw\[Sample Artist]  | |         |
|         | | Sample Title (123456)                              | |         |
|         | +----------------------------------------------------+ |         |
|         |                                                        |         |
|         | 저장 형식                                              |         |
|         | (●) 폴더만                                             |         |
|         |     이미지를 작품 폴더에 그대로 저장합니다.            |         |
|         | ( ) .cbz 파일만                                        |         |
|         |     이미지를 만화 리더에서 열 수 있는 .cbz 파일 하나로 |         |
|         |     묶어 저장합니다.                                   |         |
|         | ( ) 폴더와 .cbz 둘 다                                  |         |
|         |     작품 폴더와 .cbz 파일을 함께 저장합니다.           |         |
|         |     저장 공간을 약 두 배 사용합니다.                   |         |
|         |                                                        |         |
|         | [v] 메타데이터 파일 저장                               |         |
|         |     완료된 작품의 폴더나 .cbz 파일 안에 제목과 작가    |         |
|         |     같은 작품 정보를 ComicInfo.xml과 info.json으로     |         |
|         |     함께 저장합니다. 이 파일을 지원하는 만화 리더나    |         |
|         |     미디어 서버에서 작품 정보를 볼 수 있습니다.        |         |
|         | ------------------------------------------------------ |         |
|         | 동시 다운로드                                          |         |
|         | 저장하면 이미 추가된 다운로드 작업에도 바로            |         |
|         | 적용됩니다. 값을 낮춰도 이미 받고 있는 것은 끊기지     |         |
|         | 않습니다. 값을 많이 높이면 사이트에서 요청을 제한할    |         |
|         | 수 있습니다.                                           |         |
|         |                                                        |         |
|         | 동시에 받는 다운로드 작업 수                 [ 2   v ] |         |
|         | 한 번에 함께 진행할 다운로드 작업 수입니다. (1~5)      |         |
|         |                                                        |         |
|         | 작업마다 동시에 받는 이미지 수               [ 4   v ] |         |
|         | 진행 중인 작업 하나에서 동시에 받는 이미지 수입니다.   |         |
|         | (1~10)                                                 |         |
|         |                                                        |         |
|         | 앱 전체 동시 요청 수                         [ 8   v ] |         |
|         | 앱 전체에서 동시에 보내는 요청의 최대 수입니다. 위 두  |         |
|         | 값을 높여도 이 한도를 넘지 않으며, 이미지뿐 아니라     |         |
|         | 표지와 목록을 불러오는 요청도 함께 셉니다. (8~12)      |         |
|         | ------------------------------------------------------ |         |
|         | 목록                                                   |         |
|         | 한 번에 불러올 페이지 수                      [ 10  v ] |         |
|         | 목록 선택 창에서 한 번에 불러오는 최대 페이지 수입니다.|         |
|         | 저장한 뒤 새로 시작하는 불러오기부터 적용됩니다.       |         |
|         | (1~50)                                                 |         |
|         | ------------------------------------------------------ |         |
|         | 프록시                                                 |         |
|         | 프록시 설정을 바꿔 저장하면 바로 적용되며, 진행 중인   |         |
|         | 요청은 새 설정으로 다시 보냅니다. 열려 있던 인증 창은  |         |
|         | 닫히고, 보안 인증이 다시 필요할 수 있습니다.           |         |
|         |                                                        |         |
|         | 연결 방식                                              |         |
|         | (●) 시스템 기본값                                      |         |
|         |     Windows에 수동으로 설정한 프록시와 예외 목록을     |         |
|         |     따릅니다. 자동 프록시 설정은 지원하지 않습니다.    |         |
|         | ( ) 직접 연결                                          |         |
|         |     시스템 프록시 설정을 무시하고 사이트에 직접        |         |
|         |     연결합니다.                                        |         |
|         | ( ) HTTP                                               |         |
|         | ( ) SOCKS5                                             |         |
|         | ------------------------------------------------------ |         |
|         | 완료 기록 (폼 바깥 즉시 관리 묶음 — redownload.md)     |         |
|         +--------------------------------------------------------+         |
|         |                                     [ 취소 ]  [ 저장 ] |         |
|         +--------------------------------------------------------+         |
+----------------------------------------------------------------------------+
```

### `동시 다운로드` 묶음 — 엔진 범위 오류 거부 (`#settings-concurrency-error`)

```text
+--------------------------------------------------------+
| 동시 다운로드                                          |
| 저장하면 이미 추가된 다운로드 작업에도 바로            |
| 적용됩니다. 값을 낮춰도 이미 받고 있는 것은 끊기지     |
| 않습니다. 값을 많이 높이면 사이트에서 요청을 제한할    |
| 수 있습니다.                                           |
|                                                        |
| 동시에 받는 다운로드 작업 수               +=========+ |
| 한 번에 함께 진행할 다운로드 작업 수입니다. | 2     v | |
| (1~5)                                      +=========+ |
|                                                        |
| 작업마다 동시에 받는 이미지 수               [ 4   v ] |
| 진행 중인 작업 하나에서 동시에 받는 이미지 수입니다.   |
| (1~10)                                                 |
|                                                        |
| 앱 전체 동시 요청 수                         [ 8   v ] |
| 앱 전체에서 동시에 보내는 요청의 최대 수입니다. 위 두  |
| 값을 높여도 이 한도를 넘지 않으며, 이미지뿐 아니라     |
| 표지와 목록을 불러오는 요청도 함께 셉니다. (8~12)      |
|                                                        |
| |! 동시 다운로드 설정 값이 허용 범위를 벗어났습니다.   |
| |  각 항목의 허용 범위 안에서 값을 다시 선택해 주세요. |
| |  max_concurrent_jobs_out_of_range · ...              |
+--------------------------------------------------------+
```

### `목록` 묶음 — 엔진 범위 오류 거부 (`#settings-listing-batch-pages-error`, `#17`)

```text
+--------------------------------------------------------+
| 목록                                                   |
| 한 번에 불러올 페이지 수                   +=========+ |
| 목록 선택 창에서 한 번에 불러오는 최대     | 10    v | |
| 페이지 수입니다. 저장한 뒤 새로 시작하는   +=========+ |
| 불러오기부터 적용됩니다. (1~50)                        |
|                                                        |
| |! 한 번에 불러올 페이지 수는 1~50 사이여야 합니다.    |
| |  허용 범위 안에서 값을 다시 선택해 주세요.           |
| |  listing_batch_pages_out_of_range · ...              |
+--------------------------------------------------------+
```

### `프록시` 묶음 — `HTTP`·`SOCKS5` 주소 입력(왼쪽) vs 엔진 주소 오류 거부 `#settings-proxy-address-error`(오른쪽, `#19`)

```text
+--------------------------------------------------+  +--------------------------------------------------+
| 프록시                                           |  | 프록시                                           |
| 프록시 설정을 바꿔 저장하면 바로 적용되며,       |  | 프록시 설정을 바꿔 저장하면 바로 적용되며,       |
| 진행 중인 요청은 새 설정으로 다시 보냅니다.      |  | 진행 중인 요청은 새 설정으로 다시 보냅니다.      |
| 열려 있던 인증 창은 닫히고, 보안 인증이 다시     |  | 열려 있던 인증 창은 닫히고, 보안 인증이 다시     |
| 필요할 수 있습니다.                              |  | 필요할 수 있습니다.                              |
|                                                  |  |                                                  |
| 연결 방식                                        |  | 연결 방식                                        |
| ( ) 시스템 기본값                                |  | ( ) 시스템 기본값                                |
|     Windows에 수동으로 설정한 프록시와 예외      |  |     Windows에 수동으로 설정한 프록시와 예외      |
|     목록을 따릅니다. 자동 프록시 설정은 지원하지 |  |     목록을 따릅니다. 자동 프록시 설정은 지원하지 |
|     않습니다.                                    |  |     않습니다.                                    |
| ( ) 직접 연결                                    |  | ( ) 직접 연결                                    |
|     시스템 프록시 설정을 무시하고 사이트에 직접  |  |     시스템 프록시 설정을 무시하고 사이트에 직접  |
|     연결합니다.                                  |  |     연결합니다.                                  |
| (●) HTTP                                         |  | ( ) HTTP                                         |
| ( ) SOCKS5                                       |  | (●) SOCKS5                                       |
|                                                  |  |                                                  |
| 프록시 주소                                      |  | 프록시 주소                                      |
| +----------------------------------------------+ |  | +==============================================+ |
| | 127.0.0.1:7890                               | |  | | 127.0.0.1                                    | |
| +----------------------------------------------+ |  | +==============================================+ |
| 호스트:포트 형식으로 입력해 주세요.              |  | 호스트:포트 형식으로 입력해 주세요.              |
| (예: 127.0.0.1:7890, IPv6는 [::1]:7890)          |  | (예: 127.0.0.1:7890, IPv6는 [::1]:7890)          |
| 계정이 필요한 프록시는 지원하지 않습니다.        |  | 계정이 필요한 프록시는 지원하지 않습니다.        |
|                                                  |  | |! 프록시 포트 번호가 없거나 올바르지 않습니다.  |
|                                                  |  | |  1~65535 사이의 포트 번호를 함께 입력해 주세요.|
|                                                  |  | |  (예: 127.0.0.1:7890)                          |
|                                                  |  | |  proxy_port_invalid · ...                      |
+--------------------------------------------------+  +--------------------------------------------------+
```

### `저장 형식`에 따른 미리보기 변화 (`.cbz 파일만` 왼쪽 vs `폴더와 .cbz 둘 다` 오른쪽)

```text
+----------------------------------------------------+  +----------------------------------------------------+
| 예시 작품 저장 경로                                |  | 예시 작품 저장 경로                                |
| C:\Users\user\Downloads\HentaiPaw\[Sample Artist]  |  | C:\Users\user\Downloads\HentaiPaw\[Sample Artist]  |
| Sample Title (123456).cbz                          |  | Sample Title (123456)                              |
+----------------------------------------------------+  | 같은 위치에 같은 이름의 .cbz 파일도 함께           |
                                                        | 저장됩니다.                                        |
저장 형식                                               +----------------------------------------------------+
( ) 폴더만
    이미지를 작품 폴더에 그대로 저장합니다.             저장 형식
(●) .cbz 파일만                                         ( ) 폴더만
    이미지를 만화 리더에서 열 수 있는 .cbz 파일 하나로      이미지를 작품 폴더에 그대로 저장합니다.
    묶어 저장합니다.                                    ( ) .cbz 파일만
( ) 폴더와 .cbz 둘 다                                       이미지를 만화 리더에서 열 수 있는 .cbz 파일 하나로
    작품 폴더와 .cbz 파일을 함께 저장합니다.                묶어 저장합니다.
    저장 공간을 약 두 배 사용합니다.                    (●) 폴더와 .cbz 둘 다
                                                            작품 폴더와 .cbz 파일을 함께 저장합니다.
                                                            저장 공간을 약 두 배 사용합니다.
```

### 이름 규칙 오류(왼쪽) vs `저장 폴더` 오류로 미리보기 불가(오른쪽)

```text
+--------------------------------------------------+  +--------------------------------------------------+
| 저장 경로 이름 규칙          기본값으로 되돌리기 |  | 저장 폴더                                        |
| +==============================================+ |  | +==============================+ +-------------+ |
| | [{artist}] {unknown} ({id})                  | |  | | Downloads\HentaiPaw          | | 찾아보기... | |
| +==============================================+ |  | +==============================+ +-------------+ |
| 아래 항목을 누르면 커서 위치에 들어갑니다.       |  | |! 저장 폴더는 전체 경로여야 합니다.             |
| /를 쓰면 하위 폴더로 나뉩니다.                   |  | |  (예: C:\Downloads)                            |
| [{artist} 작가] [{title} 제목] ...               |  | |  download_root_not_absolute · ...              |
| |! 사용할 수 없는 항목이 있거나 중괄호 { }의     |  |                                                  |
| |  짝이 맞지 않습니다. 위 항목만 사용해 주세요.  |  | 저장 경로 이름 규칙          기본값으로 되돌리기 |
| |  output_template_unknown_token · ...           |  | +----------------------------------------------+ |
|                                                  |  | | [{artist}] {title} ({id})                    | |
| (입력 중에는 role="alert" 없음, 저장 거부 시     |  | +----------------------------------------------+ |
|  바로 이 한 자리에 role="alert"로 교체)          |  |                                                  |
|                                                  |  | +----------------------------------------------+ |
|                                                  |  | | 예시 작품 저장 경로                          | |
|                                                  |  | | 저장 폴더가 올바르지 않아 예시 경로를 표시할 | |
|                                                  |  | | 수 없습니다.                                 | |
|                                                  |  | +----------------------------------------------+ |
+--------------------------------------------------+  +--------------------------------------------------+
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
| |! 지정한 저장 폴더에 파일을 쓸 수 없습니다.     |  | (저장 경로 이름 규칙 · 미리보기 · 저장 형식)     |
| |  폴더 권한이나 디스크 공간을 확인해 주세요.    |  |                                                  |
| |  문제 경로: [Z:\Archive\HentaiPaw]             |  | [ ] 메타데이터 파일 저장                         |
| |  download_root_not_writable · read-only        |  |     완료된 작품의 폴더나 .cbz 파일 안에 ...      |
|                                                  |  | (동시 다운로드 · 목록 · 프록시 묶음)             |
| (저장 경로 이름 규칙 · 미리보기 · 저장 형식)     |  |                                                  |
| [v] 메타데이터 파일 저장                         |  | |! 설정을 읽거나 저장하지 못했습니다. 앱 데이터  |
|     완료된 작품의 폴더나 .cbz 파일 안에 ...      |  | |  폴더의 권한이나 디스크 공간을 확인해 주세요.  |
| (동시 다운로드 · 목록 · 프록시 묶음)             |  | |  문제 경로: [C:\Users\...\state.sqlite]        |
|                                                  |  | |  storage_error · database is locked            |
+--------------------------------------------------+  +--------------------------------------------------+
|                               [ 취소 ]  [ 저장 ] |  |                               [ 취소 ]  [ 저장 ] |
+--------------------------------------------------+  +--------------------------------------------------+
```

### 저장하지 않은 변경 확인 (인라인 바닥글 막대 — 어느 항목이든 바꾼 경우)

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
| | C:\Users\user\Downloads\HentaiPaw  | | 찾아보기... | |
| +------------------------------------+ +-------------+ |
|                                                        |
| 저장 경로 이름 규칙                기본값으로 되돌리기 |
| +----------------------------------------------------+ |
| | {artist}/{title} ({id})                            | |
| +----------------------------------------------------+ |
| (도움말 · 토큰 막대 · 예시 작품 저장 경로 미리보기)    |
|                                                        |
| 저장 형식                                              |
| ( ) 폴더만                                             |
| (●) .cbz 파일만                                        |
| ( ) 폴더와 .cbz 둘 다                                  |
|                                                        |
| [ ] 메타데이터 파일 저장                               |
|     완료된 작품의 폴더나 .cbz 파일 안에 제목과 작가    |
|     같은 작품 정보를 ComicInfo.xml과 info.json으로     |
|     함께 저장합니다. 이 파일을 지원하는 만화 리더나    |
|     미디어 서버에서 작품 정보를 볼 수 있습니다.        |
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

`OutputMode`는 `'folder' | 'cbz' | 'folderAndCbz'`이고, `ProxyMode`는 `'system' | 'direct' | 'http' | 'socks5'`, `ProxySettings`는 `{ mode: ProxyMode; address: string }`이다. `Settings`는 `{ downloadRoot: string; outputTemplate: string; outputMode: OutputMode; metadataSidecars: boolean; maxConcurrentJobs: number; maxConcurrentSlidesPerJob: number; maxConcurrentRequests: number; listingBatchPages: number; proxy: ProxySettings }`이며 `BackendAdapter`의 설정·미리보기 명령을 사용한다.

- `getSettings(): Promise<Settings>` → `get_settings()`를 호출한다. 기본값은 `outputTemplate: "[{artist}] {title} ({id})"`, `outputMode: "folder"`, `metadataSidecars: true`, `maxConcurrentJobs: 2`(1~5), `maxConcurrentSlidesPerJob: 4`(1~10), `maxConcurrentRequests: 8`(8~12), `listingBatchPages: 10`(1~50; 이전 버전 데이터 마이그레이션 시 기본값 `10`), `proxy: { mode: "system", address: "" }`(이전 버전 DB 마이그레이션 시 다른 설정·작업·완료 기록 유지)이다.
- `updateSettings(settings: Settings): Promise<Settings>` → `update_settings({ settings })`를 호출한다. 아홉 필드를 항상 함께 보낸다(`proxy`는 항상 `{ mode, address }` 두 필드로 보내며, `system`·`direct`일 때는 `address`를 빈 문자열(`""`)로, `http`·`socks5`일 때는 `trim()`한 주소로 보낸다). 거부 시 `EngineError`(`download_root_not_absolute`, `download_root_not_a_folder`, `download_root_unavailable`, `download_root_not_writable`, `output_template_unknown_token`, `output_template_invalid_path`, `output_path_too_long`, `max_concurrent_jobs_out_of_range`, `max_concurrent_slides_per_job_out_of_range`, `max_concurrent_requests_out_of_range`, `listing_batch_pages_out_of_range`, `proxy_address_invalid`, `proxy_port_invalid`, `proxy_credentials_unsupported`, `storage_error`, 알 수 없는 미래 코드) 또는 IPC 오류를 반환한다. 거부 시 이전 설정이 그대로 유지되며, `proxy_credentials_unsupported`를 포함한 어떤 오류 문구·로그에도 계정 정보가 나오지 않는다.
- `pickDownloadRoot(): Promise<string | null>` → `pick_download_root()`를 호출한다. 선택한 경로 또는 취소 시 `null`을 돌려주며, 아무것도 저장하지 않는다.
- **경로 미리보기 명령:** `settings`의 `downloadRoot`, `outputTemplate`, `outputMode`를 받아 예시 **Article**의 저장 경로(`string`)를 돌려준다(`cbz`이면 `.cbz`로 끝나는 경로, `folder`와 `folderAndCbz`이면 폴더 경로). 엔진의 실제 저장과 같은 이름 계산·경로 길이 검사(`.cbz`와 임시 파일 이름 포함)를 쓰며 디스크를 읽거나 쓰지 않고, 거부할 때는 저장과 같은 `EngineError` 코드를 돌려준다. 동시 다운로드 세 값, 목록 페이지 수, 프록시 설정만 바꿀 때는 호출하지 않는다.
- **늦은 응답 보호:** 설정을 여는 세션을 구분해 `loading` 중에 닫고 다시 열었을 때 이전 `get_settings()` 응답이 새 세션 상태를 덮어쓰지 않게 한다. 미리보기도 요청 순번(`previewRequestId`)으로 늦게 온 이전 응답(성공·거부 모두)이 새 결과나 저장 거부 오류를 덮어쓰지 않게 한다.
- **`pick_download_root()` 인자:** 백엔드 명령은 인자를 받지 않으므로 UI는 저장하지 않은 임시 경로를 폴더 선택 창에 넘기지 않는다.

---

## 9. Observable behavior checklist (for Seam 2 tests)

Turn each item into an automated test driving `<App />` against an in-memory stateful `BackendAdapter`.

### Entry point, loading, and load failure
- [ ] The header renders a `설정` button that stays disabled during `booting` and `startup_error`, and becomes enabled once `listJobs` succeeds.
- [ ] Opening `설정` renders a modal dialog (`role="dialog"`, `aria-modal="true"`, named `설정`), marks the main window `inert`, shows `설정을 불러오는 중...` with `저장` disabled while `getSettings` is pending, and ignores a late `getSettings` settlement if the user closes the modal while loading.
- [ ] `getSettings`가 성공하면 `#settings-download-root-input`에 `downloadRoot`, `#settings-output-template-input`에 `outputTemplate`, `저장 형식` 라디오 묶음에 `outputMode`, `#settings-metadata-sidecars-input` 체크 상자(`메타데이터 파일 저장`)에 `metadataSidecars` 값을 채우고, `저장` 묶음 상단에 공통 범위 안내(`변경한 저장 설정은 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 설정을 유지합니다.`)를 한 번만 표시하며 예시 작품 저장 경로 미리보기를 즉시 요청한다. 초점은 `#settings-download-root-input`으로 옮기고, 변경 전까지 `저장`은 비활성 상태로 둔다.
- [ ] When `getSettings` rejects with `storage_error` (including optional `path`) or an IPC error, displays the Korean error inside `role="alert"`, renders `문제 경로:` and `{code} · {message}` (`lang="en"`) outside the alert, focuses `다시 불러오기`, and retries `getSettings` (showing `불러오는 중...`) when clicked.

### 편집, 폴더 선택, 저장
- [ ] `#settings-download-root-input`이나 `#settings-output-template-input`을 비어 있지 않은 다른 값으로 바꾸면 `저장`이 활성화되고, 모든 항목을 저장된 값으로 되돌리거나 두 입력란 중 하나를 공백으로 비우면 `저장`이 비활성화된다.
- [ ] `저장 경로 이름 규칙`은 8개 토큰(`{artist}` `작가`, `{title}` `제목`, `{id}` `작품 번호`, `{group}` `그룹`, `{parody}` `원작`, `{character}` `캐릭터`, `{language}` `언어`, `{category}` `분류`)을 `role="toolbar"`(`이름에 넣을 항목`)에 roving `tabindex`로 표시한다. 토큰을 클릭하거나 화살표·`Enter`/`Space`로 실행하면 `#settings-output-template-input`의 마지막 커서·선택 위치(입력란을 건드리지 않았으면 끝)에 토큰을 삽입하고 입력란으로 초점을 옮기며 즉시 미리보기를 갱신한다.
- [ ] `기본값으로 되돌리기`는 입력값이 `[{artist}] {title} ({id})`일 때 비활성이고, 다른 값일 때 누르면 저장하지 않고 임시 값만 기본값으로 되돌린 뒤 즉시 미리보기를 갱신하고 `#settings-output-template-input` 끝으로 초점을 옮긴다.
- [ ] `저장 폴더`나 `저장 경로 이름 규칙`을 입력하면 `150ms` 디바운스 뒤에 미리보기 명령을 호출해 `예시 작품 저장 경로` 상자에 결과를 표시한다. 계산 중 이전 결과를 비우지 않으며, `150ms` 이상 지연될 때만 `계산 중...`을 표시하고, 늦게 온 이전 응답은 새 결과를 덮지 않는다. `저장 형식`을 바꾸면 디바운스 없이 즉시 미리보기를 다시 호출하고, `메타데이터 파일 저장`만 전환할 때는 미리보기를 다시 호출하지 않는다.
- [ ] `저장 형식` 라디오 묶음(`<fieldset>`, `<legend>저장 형식</legend>`)은 세 선택지(`폴더만`, `.cbz 파일만`, `폴더와 .cbz 둘 다`)와 각 `aria-describedby` 설명을 노출한다. `.cbz 파일만`을 고르면 미리보기 상자에 엔진이 돌려준 `.cbz` 경로를 그대로 표시하고, `폴더와 .cbz 둘 다`를 고르면 해당 응답의 폴더 경로와 함께 `같은 위치에 같은 이름의 .cbz 파일도 함께 저장됩니다.`를 표시한다(새 미리보기 응답이 오기 전에는 이전 경로와 이전 안내를 그대로 유지한다).
- [ ] `저장 형식`만 바꿨을 때(클릭 또는 화살표 키): `저장`이 활성화되고, 원래 값으로 되돌리면(다른 항목 미변경 시) `저장`이 다시 비활성화된다. `저장 폴더`나 `저장 경로 이름 규칙`이 공백이면 `저장 형식`을 바꿔도 `저장`은 비활성이다. 라디오 버튼에 초점이 있을 때 `Enter`를 눌러도 폼이 저장되지 않는다.
- [ ] `저장 폴더`가 비어 있으면 미리보기 명령을 부르지 않고 `저장 폴더를 입력하면 예시 경로를 표시합니다.`를, 미리보기가 `download_root_*`로 거부되면 `저장 폴더가 올바르지 않아 예시 경로를 표시할 수 없습니다.`를 중립 상자에 표시하며 `#settings-output-template-input`에 `aria-invalid`를 설정하지 않는다.
- [ ] 미리보기가 `output_template_unknown_token`, `output_template_invalid_path`, `output_path_too_long`으로 거부되면(`저장 형식`을 `.cbz 파일만`이나 `폴더와 .cbz 둘 다`로 바꿔 `output_path_too_long`이 된 경우 포함) `#settings-output-template-error` 한 자리에 각 한국어 문구와 영문 기술 상세를 표시하고 `#settings-output-template-input`에 `aria-invalid="true"`를 붙이되, `role="alert"`는 붙이지 않는다. 이 상태에서 `저장`을 눌러 같은 코드로 거부되면 바로 그 한 자리에 `role="alert"`를 붙여 중복 없이 한 번만 알리고 `#settings-output-template-input`으로 초점을 옮긴다.
- [ ] `메타데이터 파일 저장` 체크 상자는 접근 가능한 이름 `메타데이터 파일 저장`과 `aria-describedby` 설명(`완료된 작품의 폴더나 .cbz 파일 안에 제목과 작가 같은 작품 정보를 ComicInfo.xml과 info.json으로 함께 저장합니다. 이 파일을 지원하는 만화 리더나 미디어 서버에서 작품 정보를 볼 수 있습니다.`)을 노출한다.
- [ ] `메타데이터 파일 저장`만 바꿨을 때(`Space` 또는 클릭): `저장`이 활성화되고, 다시 원래 값으로 되돌리면(다른 항목 미변경 시) `저장`이 다시 비활성화된다. `저장 폴더`나 `저장 경로 이름 규칙`이 공백이면 체크 상자를 바꿔도 `저장`은 비활성이다.
- [ ] `메타데이터 파일 저장` 체크 상자에 초점이 있을 때 `Enter`를 눌러도 체크 상태가 바뀌거나 저장되지 않는다. 반대로 어느 항목이든 바꾼 뒤 `#settings-download-root-input`, `#settings-output-template-input`, `#settings-proxy-address-input`에서 `Enter`를 누르면(IME 비조합, `canSave` 참) 아홉 필드를 함께 저장한다.
- [ ] `찾아보기...`를 누르면 `pickDownloadRoot`를 호출하고, 대기 중 `#settings-download-root-input`, `#settings-output-template-input`, (표시 중일 때) `#settings-proxy-address-input`을 `readOnly`로 두며 버튼·토큰 칩·`저장 형식` 라디오 버튼 3개·`#settings-metadata-sidecars-input`·`동시 다운로드` `<select>` 3개·`#settings-listing-batch-pages-input`·`프록시` 라디오 버튼 4개를 비활성화한다. `updateSettings`는 자동으로 호출하지 않는다.
- [ ] `pickDownloadRoot`가 경로를 돌려주면 `#settings-download-root-input`을 갱신하면서 사용자가 바꿔 둔 `outputTemplate`·`outputMode`·`metadataSidecars`와 `동시 다운로드` 세 임시 값, `listingBatchPages`, `프록시` 임시 값(`draftProxyMode`·`draftProxyAddress`)은 그대로 유지하고, 이전 오류를 지우며 현재 `outputMode`로 즉시 미리보기를 갱신하고 `#settings-download-root-input`으로 초점을 옮기고 `저장`을 활성화한다. `null`을 돌려주면 입력값·라디오·체크 상태·`<select>` 값·오류를 그대로 두고 `찾아보기...`로 초점을 되돌린다. 거부되면 `role="alert"` 안에 `폴더 선택 창을 열지 못했습니다. 경로를 직접 입력해 주세요.`를 표시하고 `#settings-download-root-input`으로 초점을 옮긴다.
- [ ] `저장` 클릭 또는 `#settings-download-root-input`·`#settings-output-template-input`·`#settings-proxy-address-input`에서 `Enter`(IME 비조합)로 저장하면 `downloadRoot`·`outputTemplate`·(직접 지정 시) `프록시 주소`를 `trim()`하고 아홉 필드를 함께 `updateSettings`로 보내며, 대기 중 텍스트 입력란은 `readOnly`, 버튼·토큰·라디오·체크 상자·`<select>` 4개는 `disabled`, 폼은 `aria-busy="true"`, 닫기 입력은 무시한다. 성공 시 모달을 닫고 `설정`으로 초점을 되돌리며 단일 `role="status"`로 `설정이 저장되었습니다.`를 알린다. 다시 열면 저장된 아홉 필드의 값이 모두 반영되어 있다.
- [ ] `download_root_*` 4종 거부 시 모달을 열고 아홉 필드의 임시 값을 모두 유지하며, `#settings-download-root-input`에 `aria-invalid="true"`와 초점을 두고 `role="alert"`에 한국어 문구, 바깥에 `문제 경로:`(있을 때)와 `{code} · {message}`(`lang="en"`)를 표시한다. 묶음 공통 범위 안내는 그대로 유지된다. `저장 경로 이름 규칙`을 편집하거나 `저장 형식`·`메타데이터 파일 저장`·`동시 다운로드`·`목록`·`프록시` 값을 바꿔도 이 경로 오류는 유지되고, `#settings-download-root-input`을 편집하면 지워진다.
- [ ] 일반 저장 오류(`storage_error`, 알 수 없는 미래 코드, 프런트엔드 IPC 실패)로 거부 시 모달을 열고 아홉 필드의 임시 값을 모두 유지하며, 어떤 입력란·`<select>`에도 `aria-invalid`를 붙이지 않고 폼 하단 `.callout`(`role="alert"`)에 한국어 문구와 바깥의 `문제 경로:`·영문 상세를 표시한다. `저장` 버튼은 활성 상태를 유지하며 초점을 받아 바로 재시도할 수 있고, 같은 오류가 반복되면 `role="alert"` 요소가 새로 마운트되어 다시 읽히며, 어느 항목이든 편집하면 오류를 지운다.
- [ ] `error.code === "storage_error"`로 실패한 **Download Job**은 대기열 행에 `앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.`를 표시한다.

### 동시 다운로드 설정 (Issue #15)
- [ ] `getSettings`가 성공하면 `동시 다운로드` 묶음의 세 `<select>`(`동시에 받는 다운로드 작업 수`, `작업마다 동시에 받는 이미지 수`, `앱 전체 동시 요청 수`)가 저장된 값으로 채워지고 각 허용 범위(`1~5`, `1~10`, `8~12`) 외의 선택지는 제공하지 않으며, 묶음 공통 안내와 각 항목 설명(`aria-describedby`)이 노출된다.
- [ ] 세 `<select>` 중 하나만 바꿔도 `저장`이 활성화되고 경로 미리보기는 다시 호출되지 않으며, 원래 값으로 되돌리면(다른 항목 미변경 시) `저장`이 다시 비활성화된다. `저장 폴더`나 `저장 경로 이름 규칙`이 공백이면 동시 다운로드 값을 바꿔도 `저장`은 비활성이다.
- [ ] `picking`·`saving` 중 세 `<select>`는 `disabled`되고, `pickDownloadRoot`가 경로를 돌려줘도 바꿔 둔 동시 다운로드 임시 값은 유지된다. 저장 시 아홉 필드를 함께 `updateSettings`로 보내며, 동시 다운로드 값만 바꾼 상태에서 닫기를 시도하면 미저장 확인 막대가 열린다.
- [ ] 엔진이 `max_concurrent_jobs_out_of_range`·`max_concurrent_slides_per_job_out_of_range`·`max_concurrent_requests_out_of_range`로 `updateSettings`를 거부하면 모달과 임시 값을 유지하고 `동시 다운로드` 묶음 아래 `#settings-concurrency-error`(`role="alert"`)에 한국어 문구와 바깥의 영문 기술 상세를 표시하며, 해당 `<select>`에만 `aria-invalid="true"`를 설정하고 그곳으로 초점을 옮긴다. 세 값 중 하나를 바꾸면 오류가 지워진다.
- [ ] `Tab` / `Shift+Tab` 초점 가두기 순서에 세 `<select>`가 `#settings-metadata-sidecars-input` 다음으로 포함된다.

### 목록 설정 (Issue #17)
- [ ] `getSettings`가 성공하면 `목록` 묶음의 `한 번에 불러올 페이지 수` `<select>`(`#settings-listing-batch-pages-input`)가 저장된 값으로 채워지고 `1~50` 외의 선택지는 제공하지 않으며, 항목 설명(`aria-describedby`)이 노출된다.
- [ ] 이 `<select>`만 바꿔도 `저장`이 활성화되고 경로 미리보기는 다시 호출되지 않으며, 원래 값으로 되돌리면 `저장`이 다시 비활성화된다. `picking`·`saving` 중 비활성화되며, 저장 시 아홉 필드를 함께 보내고 미저장 상태에서 닫기를 시도하면 확인 막대가 열린다.
- [ ] 엔진이 `listing_batch_pages_out_of_range`로 `updateSettings`를 거부하면 모달과 임시 값을 유지하고 `목록` 묶음 아래 `#settings-listing-batch-pages-error`(`role="alert"`)에 한국어 문구와 바깥의 영문 기술 상세를 표시하며, `#settings-listing-batch-pages-input`에 `aria-invalid="true"`와 초점을 둔다. 값을 바꾸면 오류가 지워진다.
- [ ] `Tab` / `Shift+Tab` 초점 가두기 순서에 `#settings-listing-batch-pages-input`이 `#settings-concurrency-requests-input` 다음으로 포함된다.

### 프록시 설정 (Issue #19)
- [ ] `getSettings`가 성공하면 `프록시` 묶음(`<section aria-labelledby="settings-group-proxy">`)에 묶음 상단 안내(`#settings-proxy-scope-help`)와 `연결 방식` 라디오 묶음(`<fieldset aria-describedby="settings-proxy-scope-help">`, `<legend>연결 방식</legend>`)의 네 선택지(`시스템 기본값`, `직접 연결`, `HTTP`, `SOCKS5`)를 노출하고 저장된 방식을 선택한다. `시스템 기본값`·`직접 연결` 라디오에는 각 `aria-describedby` 설명을 연결하고, `HTTP`·`SOCKS5` 라디오에는 별도 설명과 `aria-describedby`를 붙이지 않는다. `시스템 기본값`·`직접 연결`에서는 `#settings-proxy-address-input`을 렌더링하지 않고, `HTTP`·`SOCKS5`에서는 저장된 주소를 채운 `#settings-proxy-address-input`(`dir="ltr"`, `placeholder="127.0.0.1:7890"`)과 형식 도움말(`#settings-proxy-address-help`)을 함께 표시한다.
- [ ] `시스템 기본값`과 `직접 연결` 사이를 바꾸면 `저장`이 즉시 활성화되고 경로 미리보기는 호출되지 않으며, 원래 값으로 되돌리면 `저장`이 다시 비활성화된다. `HTTP`나 `SOCKS5`를 골랐을 때 주소 입력란이 비어 있으면(또는 공백만 있으면) `isDirty`는 참(닫기 시 미저장 확인 막대 표시)이지만 `저장`은 비활성(`Enter` 무시)이고, 공백이 아닌 주소를 입력하면 `저장`이 활성화된다. `저장 폴더`나 `저장 경로 이름 규칙`이 공백이면 프록시를 바꿔도 `저장`은 비활성이다.
- [ ] 대화상자가 열려 있는 동안 `HTTP`에 주소를 입력했다가 `SOCKS5`, `시스템 기본값`, 또는 `직접 연결`로 바꿨다가 다시 `HTTP`·`SOCKS5`로 돌아와도 입력하던 주소가 그대로 유지된다. `시스템 기본값`·`직접 연결`이 선택된 상태에서는 숨겨 보관 중인 주소가 `isDirty`·`canSave`에 영향을 주지 않고 `updateSettings` 페이로드에서는 `proxy.address`를 빈 문자열(`""`)로 보낸다(원래 `시스템 기본값`으로 돌아오면 `저장` 비활성 및 미저장 경고 없음). 모달을 닫고 다시 열면 `getSettings`가 돌려준 값으로 초기화된다.
- [ ] `프록시` 라디오에서 화살표 키로 선택을 옮겨도 초점이 `#settings-proxy-address-input`으로 넘어가지 않으며, 라디오에 초점이 있을 때 `Enter`를 눌러도 저장되지 않는다. `#settings-proxy-address-input`에서 `Enter`(IME 비조합, `canSave` 참)를 누르면 아홉 필드를 함께 저장한다. `picking`·`saving` 중 라디오 4개는 `disabled`, 표시 중인 `#settings-proxy-address-input`은 `readOnly`를 유지한다.
- [ ] 엔진이 `proxy_address_invalid`, `proxy_port_invalid`, `proxy_credentials_unsupported`로 `updateSettings`를 거부하면 모달과 임시 값을 유지하고 `#settings-proxy-address-error`(`role="alert"`)에 각 한국어 문구와 바깥의 영문 기술 상세를 표시하며(한국어 문구·알림에 입력한 주소나 계정 정보를 끼워 넣지 않음), `#settings-proxy-address-input`에 `aria-invalid="true"`와 초점을 옮긴다. 주소를 편집하거나 연결 방식을 바꾸면 이 오류가 지워지며, 다른 묶음 항목만 고칠 때는 유지된다.
- [ ] `Tab` / `Shift+Tab` 초점 가두기 순서에 `프록시` 연결 방식 라디오 묶음 1개와(`HTTP`·`SOCKS5`일 때) `#settings-proxy-address-input`이 `#settings-listing-batch-pages-input` 다음으로 포함된다.

### 미저장 확인, 초점 가두기, 키보드, 공유 알림 영역
- [ ] Attempting to close (`취소`, `×`, `Escape`, or backdrop click) when clean closes immediately and returns focus to `설정`.
- [ ] `저장 경로 이름 규칙`, `저장 형식`, `메타데이터 파일 저장`, `동시 다운로드` 세 값, `목록` 한 값, `프록시` 설정 중 하나만 바꾼 경우를 포함해 `isDirty`가 참일 때 닫기를 시도(`취소`, `×`, `Escape`, 배경 클릭)하면 바닥글을 `저장하지 않은 변경 사항이 있습니다.`로 바꾸고 `계속 편집`에 초점을 두며 모달을 유지한다. `계속 편집`·`Escape`는 임시 값을 유지한 채 `#settings-download-root-input`으로 초점을 돌리고, 어느 항목이든 편집·전환하거나 토큰 삽입·`기본값으로 되돌리기`를 실행하면 초점을 뺏지 않고 확인 막대를 닫는다. `저장하지 않고 닫기`는 `updateSettings`를 부르지 않고 모든 임시 변경을 버린 뒤 닫고 `설정`으로 초점을 되돌린다. 확인 막대가 열린 상태에서 배경 클릭은 무시한다.
- [ ] `Tab`과 `Shift+Tab`은 대화상자 안 Tab 가능 활성 컨트롤(`×` → `#settings-download-root-input` → `찾아보기...` → `기본값으로 되돌리기` → `#settings-output-template-input` → 토큰 삽입 막대 1개 → `저장 형식` 라디오 묶음 1개 → `#settings-metadata-sidecars-input` → `#settings-concurrency-jobs-input` → `#settings-concurrency-slides-input` → `#settings-concurrency-requests-input` → `#settings-listing-batch-pages-input` → `프록시` 연결 방식 라디오 묶음 1개 → (표시 중일 때) `#settings-proxy-address-input` → `취소` → `저장` / `계속 편집` → `저장하지 않고 닫기`) 안에서만 순환하며, `saving` 중에는 `readOnly` 입력란에만 머문다. 설정이 열린 동안 `Ctrl+L`은 `#article-url-input`으로 초점을 옮기지 않는다.
- [ ] Pressing `Enter` or `Escape` during Korean IME composition (`isComposing: true`) neither saves nor closes.
- [ ] Background job progress ticks arriving while Settings is open are suppressed, and any terminal job completion/failure occurring while Settings is open is deferred until Settings closes (joined after `설정이 저장되었습니다.` on save) via the single `role="status"` node; routine job progress ticks are suppressed for `3` seconds after `설정이 저장되었습니다.`.
- [ ] If an in-flight `submitText` call rejects while Settings is open (including with an IPC failure), the single `role="status"` live region announces `URL 추가 실패: {message}` (for example, `URL 추가 실패: 다운로더 서비스가 응답하지 않습니다.`) rather than the bare error sentence, and closing Settings does not re-announce it.
- [ ] When initial `listJobs` returns already-`completed` or `failed` jobs persisted from an earlier session (alongside unfinished jobs restarting from `0`), those pre-existing finished jobs produce zero announcements on startup or on later unrelated snapshot updates.
