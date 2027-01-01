# 보안 인증(Clearance Session) UX 명세

- **대상 티켓:** Issue #5 (단일 **Article** 실다운로드, 인증 창, 전체 Flight 파서), **Issue #8 (보안 인증·네트워크 차단 때 대기열 보류 연계 갱신)**
- **상위 명세:** Issue #1
- **기준 문서:** [main-window.md](./main-window.md) — 창 외형, 타이포그래피, 간격, 모서리 반경, 모션, CJK 규칙, 기본 색 토큰, 확정 한국어 표시 용어 표를 그대로 따른다. 모달·공유 알림 영역 규칙은 [settings.md](./settings.md), [url-intake.md](./url-intake.md)와 맞춘다.
- **구현 계약 기준:** Issue #5 댓글의 "구현 계약"과 "구현 계약 보충"에 정의된 6개 상태(`idle`, `required`, `verifying`, `checking`, `ready`, `failed`)와 명령·이벤트(`get_clearance_status`, `open_clearance_window`, `clearance-changed`)를 그대로 따른다.
- **플랫폼:** Windows 10·11 데스크톱 (Tauri v2, React, TypeScript, Tailwind CSS)
- **화면 문구 규칙:** 한국어(`<html lang="ko">`)를 쓴다. 상태와 결과 설명은 `합니다체`(`-습니다`, `-입니다`)로 쓰고, 사용자가 할 일을 안내할 때는 `~해 주세요`를 쓴다. `~할 수 있습니다`는 실제 가능 여부나 선택 사항을 말할 때만 쓴다. 그 밖의 `해요체`(`-해요`, `-하세요`)와 `-하십시오`는 쓰지 않는다. 버튼·제목·상태는 짧은 명사형으로 쓰고, 치환 값 뒤에는 받침에 따라 달라지는 조사(`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`)를 붙이지 않는다. 오류 문구는 원인을 확신할 수 없으면 단정하지 않으며, 엔진 오류 문구와 오류 코드는 영어 그대로 둔다. 쿠키 이름과 값은 화면, 오류, 알림에 절대 노출하지 않는다.
- **도메인 용어:** 본 문서의 설명에는 `GLOSSARY.md`의 영어 용어(**Clearance Session**, **Download Job**, **Article**, **Slide**)를 쓰고, 화면 문구에는 [main-window.md](./main-window.md#korean-display-terminology-glossary-mapping)의 확정 한국어 표시 용어(`보안 인증`, `다운로드 작업`, `작품`, `이미지`)를 쓴다.
- **범위 밖(이 문서에서 다루지 않음):** 프록시 설정(#19 — 프록시 설정과 경로 변경 시 열려 있던 인증 창 닫힘·재인증 안내는 [settings.md](./settings.md) 참조). *(작업별 `재시도` 버튼은 Issue #7에서 추가되었고, Issue #8에서 대기열 보류 배너와 자동 재개가 [main-window.md 3-2절](./main-window.md#3-2-대기열-보류-배너와-보류-중인-작업-표시-issue-8)에 추가되어 아래 팝오버·자동 열림·알림·오류 설명을 실제 동작에 맞게 갱신했다.)*

---

## 1. 헤더 배지 (`보안 인증` 버튼)

### 위치, 크기, `560px` 최소 너비 보장

- **배치:** `44px` 고정 높이 Header bar의 오른쪽 정렬 플렉스 그룹(`margin-left: auto`, `display: flex`, `align-items: center`, `gap: 8px`) 안에서 **`설정` 버튼 바로 왼쪽**에 `<button type="button">`으로 둔다. 향후 #20(`클립보드 감지`)은 두 버튼 사이에 들어갈 수 있도록 `설정`을 맨 오른쪽에 고정한다.
- **모양과 크기:**
  - 높이 `28px` (`h-7`, `설정` 버튼과 동일). `44px` 헤더 안에서 위아래 `8px` 여유를 남겨 `2px` `:focus-visible` 외곽선(`outline-offset: 2px`)이 잘리지 않게 한다.
  - 가로 패딩 `padding: 0 10px`, 모서리 반경 `--radius-md` (`6px`), `border: 1px solid ...`, `white-space: nowrap`, `flex-shrink: 0`.
  - 내부 구성: `display: inline-flex; align-items: center; gap: 6px;`로 왼쪽에 `14×14px` 아이콘(또는 `12×12px` `.spinner`, 모두 `aria-hidden="true"`), 오른쪽에 한국어 문구를 둔다.
  - 글꼴 크기: `text-meta` (`12px`, `line-height: 18px`). `idle`은 `설정`과 같은 `font-weight: 500`으로 차분하게 두고, 상태 의미가 있는 나머지 다섯 상태(`required`, `verifying`, `checking`, `ready`, `failed`)는 `font-weight: 600`으로 강조한다.
- **`560px` 최소 창 너비 검증:**
  - 창 너비 `560px` 기준 스크롤바 여백(`~17px`)과 좌우 패딩(`32px`)을 뺀 헤더 내부 가용 폭은 약 **`511px`**이다.
  - `<h1>HentaiPaw Downloader</h1>`(`whitespace-nowrap shrink-0`, 약 `168px`) + 최소 간격(`16px`) + 가장 긴 배지 `보안 인증 확인 중`(한글 7자·공백 3개·스피너·간격·패딩·테두리 합계 약 **`136px`**) + `gap: 8px` + `설정`(약 `56px`) = 약 **`384px`**.
  - `511px` 안에서 약 `127px`의 여유가 남아 `560px` 창과 125% 글자 확대에서도 줄바꿈·잘림·가로 넘침이 생기지 않으며, 향후 #20 자리도 유지한다.
- **초기 로딩(`booting`)과 시작 오류(`startup_error`):**
  - `설정` 버튼과 동일하게 `idle` 모양(`보안 인증`)으로 표시하되 `disabled` 상태를 유지한다. 헤더 버튼이 로드 뒤 갑자기 나타나 가로 위치가 밀리지 않게 한다.

### `idle` 문구 원칙

`idle`은 앱을 켠 뒤 사이트가 챌린지를 보낸 적이 없고 인증이 필요한지도 알 수 없는 상태다. 따라서 `미인증`, `인증 안 됨`, `인증 필요`처럼 인증이 빠져 있거나 필요하다고 단정하는 문구는 쓰지 않고 중립적인 기능명 **`보안 인증`**만 표시한다.

### 여섯 상태별 배지 명세

모든 색 쌍은 밝은 테마와 어두운 테마에서 WCAG 2.1 AA 기준(일반 텍스트 `>= 4.5:1`, 비텍스트 테두리·아이콘 `>= 3.0:1`)을 충족한다.

| `state` | 배지 문구 | 아이콘 (`aria-hidden="true"`) | 모양·색 (배경 / 글자 / 테두리 / 호버 배경) | 밝은 · 어두운 테마 대비율 (글자 / 호버 글자 / 테두리) | 눌렀을 때 동작 |
| --- | --- | --- | --- | --- | --- |
| **`idle`** | `보안 인증` | `14×14` 외곽선 방패 (`--text-secondary`) | `--bg-card` / `--text-primary` (`500`) / `--border-control` / `--bg-hover` | 글자 `17.74:1` / `14.29:1`, 호버 `15.66:1` / `11.84:1`, 아이콘 `7.56:1` / `8.57:1`, 테두리 `3.31:1` / `3.34:1` | 보안 인증 팝오버 열기·닫기 (`인증 창 열기` 제공) |
| **`required`** | `보안 인증 필요` | `14×14` 느낌표 삼각형 (`currentColor`) | `--status-warn-bg` / `--status-warn-text` (`600`) / `--status-warn-border` / `--warn-hover-bg` | 글자 `6.24:1` / `9.74:1`, 호버 `5.71:1` / `8.21:1`, 테두리 `4.46:1` / `7.32:1` | 보안 인증 팝오버 열기·닫기 (다음 할 일 안내 + `인증 창 열기`) |
| **`verifying`** | `인증 창 열림` | `14×14` 외부 창 아이콘 (`currentColor`) | `--status-active-bg` / `--status-active-text` (`600`) / `--accent` / `--active-hover-bg` | 글자 `7.68:1` / `7.93:1`, 호버 `6.95:1` / `6.59:1`, 테두리 `6.31:1` / `6.19:1` | 보안 인증 팝오버 열기·닫기 (인증 창 진행 안내 + `인증 창 앞으로 가져오기`) |
| **`checking`** | `보안 인증 확인 중` | `12×12` `.spinner` (`currentColor`, 모션 감소 시 정지) | `--status-active-bg` / `--status-active-text` (`600`) / `--accent` / `--active-hover-bg` | 글자 `7.68:1` / `7.93:1`, 호버 `6.95:1` / `6.59:1`, 테두리 `6.31:1` / `6.19:1` | 보안 인증 팝오버 열기·닫기 (확인 중 안내 표시, 동작 버튼 비활성) |
| **`ready`** | `보안 인증 완료` | `14×14` 체크 방패 (`currentColor`) | `--status-done-bg` / `--status-done-text` (`600`) / `--status-done-border` / `--done-hover-bg` | 글자 `6.29:1` / `9.21:1`, 호버 `5.70:1` / `7.57:1`, 테두리 `5.37:1` / `8.18:1` | 보안 인증 팝오버 열기·닫기 (완료 안내 + 보조 `인증 창 열기`) |
| **`failed`** | `보안 인증 실패` | `14×14` `×` 원 또는 `×` 방패 (`currentColor`) | `--status-failed-bg` / `--status-failed-text` (`600`) / `--status-failed-border` / `--danger-hover-bg` | 글자 `5.76:1` / `8.13:1`, 호버 `4.97:1` / `7.07:1`, 테두리 `4.83:1` / `5.69:1` | 보안 인증 팝오버 열기·닫기 (오류 코드별 사유·기술 상세 + `인증 창 다시 열기`) |

> **배지가 곧바로 창을 띄우지 않고 팝오버를 여는 이유:** (1) 인증 창 페이지에는 앱 안내를 넣을 수 없으므로 창을 열기 전과 열린 동안 메인 창에서 안내를 읽을 자리가 필요하다. (2) `idle`이나 `ready`에서 배지를 눌렀을 때 외부 사이트 창이 불쑥 뜨지 않는다. (3) `failed`에서 배지를 누르면 다시 창을 띄우기 전에 실패 원인과 `{code} · {message}`를 먼저 확인할 수 있다. (4) 대기·진행 중인 작업이 없어 [main-window.md 3-2절](./main-window.md#3-2-대기열-보류-배너와-보류-중인-작업-표시-issue-8)의 대기열 보류 배너가 숨겨져 있을 때도 상시 진입점과 상세 진단 자리를 제공한다.

---

## 2. 자세한 안내와 상태 팝오버

### 배치와 구조 (대기열 보류 배너와의 역할 분담)

- **대기열 보류 배너([main-window.md 3-2절](./main-window.md#3-2-대기열-보류-배너와-보류-중인-작업-표시-issue-8))와의 역할 분담:**
  - 입력 영역과 작업 목록 사이의 보류 배너는 대기·진행 중인 작업이 보류된 동안 "왜 작업이 기다리는지"와 바로 누를 단일 버튼(`인증 창 열기` 등)을 맡는다.
  - 헤더 `보안 인증` 배지와 아래 비모달 팝오버는 **Clearance Session**의 상시 상태 표시, 수동 진입점(작업이 없을 때도 사용 가능), 그리고 `failed` 확인 오류의 상세 진단(`ClearanceStatus.error` 코드별 사유·`문제 경로:`·`{code} · {message}`)을 맡는다.
  - 보류 배너가 활성 상태일 때는 팝오버를 자동으로 열지 않으며, `open_clearance_window` 거부 오류도 버튼을 누른 위치(배너 또는 팝오버) 한 곳에만 표시해 같은 말을 두 번 하지 않는다.
- **비모달 앵커 팝오버:** 헤더 배지 바로 아래에 붙는 비모달 팝오버(`<section id="clearance-popover" role="region" aria-labelledby="clearance-popover-title" tabIndex={-1}>`)에 상태별 자세한 안내, `failed` 오류 상세, `open_clearance_window` 거부 오류, 창 열기 동작 버튼을 모두 둔다.
  - **위치와 z-index:** 헤더 내부 `max-w-[1152px]` 컨테이너(`position: relative`) 기준으로 `position: absolute; top: calc(100% + 6px); right: 16px; z-index: 30;`에 배치한다. (`SettingsDialog`의 `z-40`, `DropOverlay`의 `z-50`보다 아래다.)
  - **중요한 CSS 변경:** 현재 `src/App.tsx`의 `<header>`는 `overflow-hidden`을 포함하는 `bar` 클래스를 공유한다. `<header>`에 `overflow-hidden`이 남아 있으면 팝오버가 잘리므로 `<header>`에서는 `overflow-hidden`을 빼고(`shrink-0 border-b border-divider [scrollbar-gutter:stable]`) 자식 요소에 `min-w-0`을 유지한다.
  - **크기 (`560 × 440` 안전):** `width: min(360px, calc(100vw - 32px))`, `max-height: calc(100vh - 60px)`, `overflow-y: auto`.
  - **표면 스타일:** `background: var(--bg-card)`, `border: 1px solid var(--border-subtle)`, `border-radius: var(--radius-lg)`, `box-shadow: var(--shadow-modal)`, `padding: 12px 16px 14px`.
- **내부 3단 구성:**
  1. **상단 행:** 왼쪽에 상태 제목(`<h2 id="clearance-popover-title" class="text-row-title">`, 상태별 색 점 또는 아이콘은 넣지 않고 깔끔한 텍스트로 유지), 오른쪽에 닫기 아이콘 버튼(`×`, `width: 24px`, `height: 24px`, `aria-label="닫기"`, `title="닫기"`).
  2. **본문 (`margin-top: 8px`, `space-y: 8px`):** 상태별 한국어 안내 문단(`text-meta`, `--text-secondary`), `failed`일 때는 `.callout` 오류 상자 + 다음 할 일 안내, `open_clearance_window` 거부 시에는 `.callout` 거부 오류 상자.
  3. **하단 동작 행 (`margin-top: 12px`, `display: flex; justify-content: flex-end`):** 상태별 단일 버튼(`height: 32px`, `padding: 0 12px`, `text-meta`, `font-weight: 500`, `white-space: nowrap`).

### 여섯 상태별 팝오버 내용

| `state` | 팝오버 제목 | 본문 안내 | 동작 버튼 (스타일) |
| --- | --- | --- | --- |
| **`idle`** | `보안 인증` | `아직 사이트에서 보안 인증을 요청하지 않았습니다. 필요하면 인증 창을 미리 열어 사이트 접속을 확인할 수 있습니다.` | `인증 창 열기` (보조 버튼) |
| **`required`** | `보안 인증 필요` | `사이트에서 보안 인증을 요청했습니다. 인증 창에서 인증을 마쳐 주세요. 완료되면 보류된 다운로드 작업이 자동으로 이어집니다.` | `인증 창 열기` (주요 버튼 `--accent`) |
| **`verifying`** | `인증 창 열림` | 문단 1: `열린 인증 창에서 보안 인증을 마쳐 주세요. 그다음 앱이 결과를 확인합니다.`<br>문단 2(`--text-muted`): `인증 요청으로 열린 창은 통과하면 자동으로 닫힙니다. 직접 연 창은 인증을 마친 뒤 닫아 주세요.` | `인증 창 앞으로 가져오기` (주요 버튼 `--accent`) |
| **`checking`** | `보안 인증 확인 중` | `사이트에 정상적으로 접속할 수 있는지 확인하는 중입니다. 네트워크 상태에 따라 시간이 조금 걸릴 수 있습니다.` | `확인 중...` (`12px` `.spinner`, `aria-disabled="true"`, `aria-busy="true"`, 클릭 무시) |
| **`ready`** | `보안 인증 완료` | `이제 사이트에 접속할 수 있습니다. 보류된 다운로드 작업이 있으면 자동으로 이어집니다.` | `인증 창 열기` (보조 버튼) |
| **`failed`** | `보안 인증 실패` | 1) `.callout` 상자: 아래 오류 코드별 한국어 문구(`--status-failed-text`, `500`) + 선택 `문제 경로:` + 영문 기술 상세 `{code} · {message}`(`lang="en"`, `text-tech`, `--text-muted`)<br>2) 다음 할 일 안내(`--text-secondary`): `인증 창을 다시 열어 보안 인증을 마쳐 주세요. 완료되면 보류된 다운로드 작업이 자동으로 이어집니다.` | `인증 창 다시 열기` (주요 버튼 `--accent`) |

> **`open_clearance_window()` 호출 대기 중(`opening`):** 사용자가 동작 버튼을 눌러 IPC 응답을 기다리는 동안 해당 버튼만 `창 여는 중...` (`12px` `.spinner`, `aria-disabled="true"`, `aria-busy="true"`)으로 바꾸고 중복 클릭을 무시한다. HTML `disabled` 대신 `aria-disabled="true"`를 써서 버튼에 있던 키보드 초점이 `<body>`로 떨어지지 않게 한다.

### `failed` 상태의 오류 코드별 확정 한국어 문구

`ClearanceStatus.state === 'failed'`일 때는 `ClearanceStatus.error`의 `code`를 기준으로 아래 표에서 한국어 문구를 찾는다. `error`가 없거나 알 수 없는 코드면 `error.clearance.checkUnknown`을 쓴다. `retryAfterSeconds`는 `rate_limited`에서 양수일 때만 [main-window.md 3-2절](./main-window.md#요청-제한-대기-배너와-보류-우선순위-issue-46)의 공통 대기 시간 표기(`{duration}`, 1분 미만은 기존 `{seconds}초`와 동일)로 넣고(이슈 #46 계약 7에 따라 요청 제한 대기 때문에 확인을 마치지 못해도 기존 요청 제한 문구를 그대로 쓴다), `status`는 `http_error`에서만 `(HTTP {status})`로 덧붙인다. `error.path`가 있으면 `문제 경로:` 줄을 `.callout` 안에 표시한다. **주의:** `failed` 상태 자체는 공유 `role="status"`로 한 번 알리므로 팝오버 안 `failed` `.callout`에는 `role="alert"`를 붙이지 않는다(4절 참조).

| `error.code` | 확정 한국어 문구 |
| --- | --- |
| `challenge_required` | `앱으로 접속하자 사이트에서 보안 인증을 다시 요청했습니다.` |
| `access_denied` | `사이트에서 접근을 거부했습니다. 보안 인증 문제가 아닌 접근 차단일 수 있습니다.` |
| `connection_reset_exhausted` | `보안 인증을 확인하는 동안 서버 연결이 계속 끊어졌습니다. 네트워크 상태를 확인한 뒤 다시 시도해 주세요.` |
| `network_error` | `네트워크 연결 문제나 시간 초과로 보안 인증을 확인하지 못했습니다.` |
| `rate_limited` (`retryAfterSeconds > 0`) *(#46 갱신)* | `서버 요청 제한으로 보안 인증을 확인하지 못했습니다. 약 {duration} 후 다시 시도해 주세요.` |
| `rate_limited` (`retryAfterSeconds` 없음 또는 `0`) | `서버 요청 제한으로 보안 인증을 확인하지 못했습니다. 잠시 후 다시 시도해 주세요.` |
| `http_error` (`status` 있음) | `보안 인증을 확인하는 중 서버가 오류로 응답했습니다. (HTTP {status})` |
| `http_error` (`status` 없음) | `보안 인증을 확인하는 중 서버가 오류로 응답했습니다.` |
| `not_found` | `보안 인증 확인 주소를 사이트에서 찾을 수 없습니다.` |
| `unexpected_content` | `보안 인증을 확인하는 중 서버에서 예상과 다른 형식의 응답을 받았습니다.` |
| `configuration_error` | `앱의 사이트 주소 설정이 올바르지 않아 보안 인증을 확인할 수 없습니다.` |
| `internal_error` | `앱 내부 오류로 보안 인증을 확인하지 못했습니다.` |
| 알 수 없는 코드 또는 `error` 없음 (`error.clearance.checkUnknown`) | `알 수 없는 오류로 보안 인증을 확인하지 못했습니다.` |

### 팝오버 열림·닫힘 규칙

- **사용자가 열기:** 헤더 배지를 클릭하거나 `Enter`·`Space`로 누르면 팝오버를 토글한다. 열리면 초점을 `#clearance-popover`로 옮긴다.
- **OS 창 전환 시 유지:** 사용자가 `인증 창 열기`를 눌러 인증 창으로 OS 초점이 넘어가도(`window.blur`), **팝오버를 닫지 않는다.** 사용자가 메인 창을 다시 보거나 인증 창이 저절로 닫혔을 때 최신 상태(`verifying` → `checking` → `ready`/`failed`)가 그대로 보이게 하기 위함이다.
- **배경 상태 전환에 따른 자동 열림:**
  - `verifying` 또는 `checking`에서 **`ready`** 또는 **`failed`**로 전환될 때: **보안 인증 보류 배너(`clearanceRequired`)가 활성 상태가 아니고 방금 해제된 것도 아닌 경우**(예: 대기·진행 중인 작업이 없는 상태에서 사용자가 헤더 배지로 직접 인증 창을 연 경우)에 한해, 설정 대화상자가 닫혀 있고(`!inSettings`) 메인 창이 `ready` 상태라면 팝오버가 닫혀 있었더라도 **초점을 뺏지 않고** 팝오버를 자동으로 연다.
  - 반면 **`clearanceRequired` 보류 배너가 보이거나 방금 해제되어 작업이 이어지는 경우**에는 팝오버를 자동으로 열지 않는다(입력란·`다운로드` 버튼·보류 배너 버튼을 가리지 않기 위함). 사용자가 이미 열어 둔 팝오버는 억지로 닫지 않고 최신 상태로 갱신한다.
  - 초기 `get_clearance_status()` 로드 시에는 어떤 상태든 자동으로 열지 않는다.
  - `idle`·`ready`·`failed` → `required` 전환 시에는 자동으로 열지 않는다. (사이트 챌린지로 보류가 걸리면 인증 창이 한 번 자동으로 열리고, 메인 창에는 보류 배너와 헤더 `보안 인증 필요` 배지가 이미 보인다.)
- **닫힘 조건:**
  1. 팝오버 `×` (`닫기`) 버튼 클릭 → 닫고 초점을 헤더 배지로 되돌린다.
  2. `Escape` (한국어 IME 조합 중이 아닐 때) → 닫는다. 초점이 팝오버 안에 있었으면 헤더 배지로 되돌리고, `#article-url-input` 등 바깥에 있었으면 현재 초점을 유지한다.
  3. 팝오버와 헤더 배지 바깥을 포인터로 클릭(예: `#article-url-input`, `다운로드`, `설정`, 작업 행) → 닫고 해당 클릭은 그대로 실행한다.
  4. `Ctrl+L` 단축키 → 팝오버를 닫고 `#article-url-input`으로 초점을 옮겨 전체 선택한다.
  5. 설정 대화상자를 열 때 → 즉시 닫는다.
  6. 창 드래그 앤 드롭이 시작되거나 드롭될 때 → 닫는다.

### `open_clearance_window` 거부 시 표시 위치와 문구

`open_clearance_window()` 명령이 `EngineError` 또는 프런트엔드 IPC 오류로 거부되면 `ClearanceStatus.state`는 임의로 바꾸지 않는다(백엔드 이벤트만 진실이다). 대신 아래 규칙으로 오류를 보여 준다.

- **표시 위치 (호출 지점 한 곳에만 표시):**
  - **팝오버 버튼에서 호출해 거부됐을 때:** 팝오버 본문 맨 아래(동작 버튼 바로 위)에 표준 `.callout` 오류 상자를 추가한다(보류 배너에는 중복 표시하지 않는다).
    - 한국어 문구 `<p key={openErrorId} role="alert">` (`text-meta`, `500`, `--status-failed-text`) — 매 거부마다 `key`를 증가시켜 같은 오류가 반복돼도 스크린 리더가 다시 읽게 한다.
    - `role="alert"` 바깥에 선택 `문제 경로:`(`error.path`가 있을 때)와 영문 기술 상세 `{code} · {message}`(또는 비어 있지 않은 원시 IPC 메시지, `lang="en"`, `text-tech`, `--text-muted`)를 둔다.
  - **보류 배너 버튼에서 호출해 거부됐을 때:** [main-window.md 3-2절](./main-window.md#3-2-대기열-보류-배너와-보류-중인-작업-표시-issue-8)대로 배너 안에만 `.callout`(`role="alert"`)을 표시하고 팝오버를 자동으로 열지 않는다.
- **팝오버·설정 상태별 처리 (팝오버 호출 기준):**
  - 팝오버가 열려 있고 설정이 닫혀 있으면: 그 팝오버 안에 `.callout`(`role="alert"`)을 표시하고 초점은 동작 버튼에 유지한다.
  - 응답이 오기 전에 팝오버(또는 배너에서 호출한 경우 배너)가 사라졌고 설정이 닫혀 있으면: 초점을 뺏지 않고 팝오버를 열어 `.callout`(`role="alert"`)을 표시한다.
  - 응답이 오기 전에 설정 대화상자가 열렸으면: 모달 뒤 팝오버를 열지 않고, 공유 polite 알림 영역 지연 큐에 `sr.clearanceOpenFailed` (`인증 창 열기 실패: {오류 문구}`)를 넣는다.
- **`open_clearance_window` 거부 시 오류 코드별 확정 문구:**

| `error.code` 또는 상황 | 확정 한국어 문구 |
| --- | --- |
| `configuration_error` | `앱의 사이트 주소 설정이 올바르지 않아 인증 창을 열 수 없습니다.` |
| `io_error` | `인증 창 데이터 폴더에 접근하지 못해 창을 열 수 없습니다. 폴더 권한이나 디스크 공간을 확인해 주세요.` |
| `storage_error` | `앱 데이터에 접근하지 못해 인증 창을 열 수 없습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` |
| `clearance_unavailable` | `이 환경에서는 보안 인증 창을 열 수 없습니다.` |
| `internal_error` | `앱 내부 오류로 인증 창을 열지 못했습니다.` |
| 그 밖의 알 수 없는 `ErrorCode` (`error.clearance.openUnknown`) | `인증 창을 열지 못했습니다.` |
| 프런트엔드 IPC 오류 (`error.ipc.unavailable`) | `다운로더 서비스가 응답하지 않습니다.` |

- **오류 해제 시점:** 사용자가 동작 버튼을 다시 누르거나, `clearance-changed`로 `verifying`·`checking`·`ready`가 도착하거나, 팝오버를 닫으면 `open_clearance_window` 거부 오류를 지운다.

---

## 3. 인증 창 (WebView2)

앱은 인증 페이지에 스크립트나 안내 배너를 주입하지 않으며 Tauri 권한도 부여하지 않는다. 따라서 창 외형·위치와 메인 창 안내만으로 사용자가 길을 잃지 않게 설계한다.

### 창 속성

- **창 외형:** 네이티브 Windows 타이틀 바(`decorations: true`), 크기 조절 가능(`resizable: true`), 표준 최소화·최대화·닫기 버튼 유지. `alwaysOnTop: false`(사용자가 메인 창이나 다른 앱으로 자유롭게 전환할 수 있게 한다). 메인 창을 잠그는 모달 소유 창으로 만들지 않는다.
- **창 제목:** **`보안 인증 · HentaiPaw Downloader`**
  - 작업 이름 `보안 인증`을 앞에 두어 Windows 작업 표시줄 미리보기와 `Alt+Tab` 전환기에서 메인 창(`HentaiPaw Downloader`)과 즉시 구분되게 한다.
- **기본 크기:** **`560 × 600` 논리 픽셀(DIP)**
  - Cloudflare 챌린지 위젯과 `hentaipaw.com` 문서가 가로 스크롤 없이 표시되며, `1920 × 1080` 150% DPI(`1280 × 680` 작업 영역) 안에서도 작업 표시줄에 가리지 않고 한 화면에 들어온다.
- **최소 크기:** **`420 × 480` 논리 픽셀(DIP)**
  - 챌린지 체크박스와 안내 문구가 찌그러지지 않는 하한이다.
- **처음 위치:**
  - **새로 열 때:** 메인 창이 놓인 모니터의 작업 영역 안에서 **메인 창 중앙에 맞춰 배치**하고(`x = main.x + (main.width - 560) / 2`, `y = main.y + (main.height - 600) / 2`), 그 모니터의 작업 영역(작업 표시줄 제외) 안에 완전히 들어오도록 좌표를 클램핑한다. 메인 창이 최소화되어 있으면 메인 창이 마지막으로 있던 모니터의 중앙에 연다. 기본 크기 메인 창(`860 × 620`) 위에 열면 좌우 `150px`씩 메인 창이 비쳐 두 창의 관계가 자연스럽게 드러난다.
  - **이미 열려 있을 때(`open_clearance_window` 재호출):** 위치와 크기를 초기화하지 않는다. 최소화되어 있으면 복원하고 앞으로 가져와 초점을 준다.

### 메인 창 안내와 자동 닫힘 결과 전달

- **창이 열려 있는 동안(`verifying`):**
  - 헤더 배지가 파란색 **`인증 창 열림`**으로 바뀌고, 보류 배너가 보이면 배너도 파란색 **`보안 인증 진행 중`**(`인증 창 앞으로 가져오기`)으로 바뀐다.
  - 팝오버를 열면 `열린 인증 창에서 보안 인증을 마쳐 주세요. 그다음 앱이 결과를 확인합니다.`와 자동/수동 닫힘 차이, 그리고 `인증 창 앞으로 가져오기` 버튼을 표시한다.
- **챌린지 때문에 연 창이 통과해 저절로 닫힐 때(`ready`):**
  - 갑자기 창이 사라져도 사용자가 오류 종료로 오해하지 않도록 상황에 맞는 신호를 제공한다.
    1. **헤더 배지:** 초록색 **`보안 인증 완료`**(체크 방패 아이콘)로 즉시 바뀐다.
    2. **대기열 보류가 풀리는 경우(일반 챌린지 흐름):** 보류 배너가 즉시 사라지고 보류됐던 작업이 자동으로 이어지며, 공유 polite 알림 영역으로 `보안 인증이 완료되어 다운로드를 이어갑니다.`(`sr.holdClearanceCleared`)를 1회 읽는다. 팝오버는 자동으로 열지 않는다(이미 열어 두었으면 `보안 인증 완료`로 갱신한다).
    3. **대기열 보류 없이 수동으로 인증한 경우:** 닫혀 있던 팝오버를(설정이 닫혀 있으면) 초점을 뺏지 않고 자동으로 열어 `보안 인증 완료`와 `이제 사이트에 접속할 수 있습니다. 보류된 다운로드 작업이 있으면 자동으로 이어집니다.`를 보여 주고, 공유 polite 알림 영역으로 `보안 인증이 완료되었습니다.`(`sr.clearanceReady`)를 1회 읽는다.
  - **OS 창 초점 주의(셸 구현 참고):** 인증 창이 저절로 닫히기 직전 사용자가 인증 창을 보고 있었다면 Windows가 직전 창(대개 메인 창)으로 초점을 되돌린다. 사용자가 다른 앱으로 전환해 있던 중이라면 메인 창을 강제로 앞으로 끌어올려 다른 앱의 초점을 뺏지 않는다.

---

## 4. 키보드, 초점, 화면 읽기 (WCAG 2.1 AA)

### 초점 순서

- **메인 창 기본 `Tab` 순서(`empty`·`populated`, 설정 닫힘, 팝오버 닫힘):** 전체 순서는 [main-window.md 5절](./main-window.md#5-accessibility-wcag-21-aa)을 따른다.
  1. 헤더 **`보안 인증`** 배지 버튼 (비활성일 때 건너뜀)
  2. 헤더 **`설정`** 버튼 (비활성일 때 건너뜀)
  3. `#article-url-input` (**앱 준비 완료 시 초기 초점 유지** — `Ctrl+V` → `Enter` 흐름을 지키며, 여기서 `Shift+Tab` 두 번으로 `보안 인증` 배지에 닿는다)
  4. `다운로드` 버튼 (비활성일 때 건너뜀)
  5. 제출 요약 `결과 닫기`(`×`) 버튼 (요약이 보일 때만)
  6. 대기열 보류 배너 컨트롤 (`clearanceRequired` 보류 배너가 보일 때만)
  7. 메인 작업 목록 스크롤 영역 (`populated`일 때만) → 작업 행 동작 버튼들
- **팝오버가 열려 있을 때의 `Tab` 순서:**
  - 팝오버는 DOM에서 헤더 `보안 인증` 배지 버튼 바로 뒤에 두므로, 비모달 흐름을 유지하면서 자연스럽게 끼어든다:
    `보안 인증` 배지 버튼 → 팝오버 `닫기`(`×`) 버튼 → 팝오버 동작 버튼(비활성인 `checking`·`opening` 중에는 건너뛰지 않고 `aria-disabled="true"`로 초점 가능하거나, `닫기`에서 바로 `설정`으로 넘어감 — `aria-disabled="true"`를 쓰므로 초점 유지) → 헤더 `설정` 버튼 → `#article-url-input` → ...
- **시작 오류(`startup_error`) 상태:** 헤더의 `보안 인증`과 `설정`이 모두 `disabled`이므로 `Tab` 순서는 `다시 연결` 버튼 하나로 기존과 같다.

### 배지와 팝오버의 ARIA 속성과 접근 가능한 이름

WCAG 2.5.3(이름에 레이블 포함)을 지키기 위해 모든 상태에서 접근 가능한 이름에 화면에 보이는 글자를 그대로 포함한다.

| 요소 / 상태 | 화면 문구 | ARIA 속성 | 접근 가능한 이름 |
| --- | --- | --- | --- |
| 배지 (`idle`) | `보안 인증` | `aria-expanded={open}`, `aria-controls="clearance-popover"` | `보안 인증` |
| 배지 (`required`) | `보안 인증 필요` | 동일 | `보안 인증 필요` |
| 배지 (`verifying`) | `인증 창 열림` | 동일 + `aria-label="보안 인증: 인증 창 열림"` | `보안 인증: 인증 창 열림` |
| 배지 (`checking`) | `보안 인증 확인 중` | 동일 | `보안 인증 확인 중` |
| 배지 (`ready`) | `보안 인증 완료` | 동일 | `보안 인증 완료` |
| 배지 (`failed`) | `보안 인증 실패` | 동일 | `보안 인증 실패` |
| 팝오버 컨테이너 | — | `id="clearance-popover"`, `role="region"`, `aria-labelledby="clearance-popover-title"`, `aria-describedby="clearance-popover-desc"`(한국어 안내·오류 문단만 연결하고 영문 `{code} · {message}`는 제외), `tabIndex={-1}` | 팝오버 제목(`보안 인증`, `보안 인증 필요` 등) |
| 팝오버 닫기 버튼 | `×` (아이콘) | `aria-label="닫기"`, `title="닫기"` | `닫기` |
| 팝오버 동작 버튼 (`checking` / `opening`) | `확인 중...` / `창 여는 중...` | `aria-disabled="true"`, `aria-busy="true"` | `확인 중...` / `창 여는 중...` |

### 키보드 규칙 (한국어 IME 포함)

`Escape`와 단축키 핸들러는 기존 `isComposing(event)`(`event.isComposing || event.key === 'Process' || event.keyCode === 229`) 가드를 그대로 적용한다.

| 키 | 위치 | 동작 |
| --- | --- | --- |
| `Enter` / `Space` | 헤더 배지 버튼 | 팝오버 열기(초점을 `#clearance-popover`로 이동) 또는 닫기(초점을 배지에 유지). |
| `Escape` | 창 어디서나 (설정 닫힘, 팝오버 열림, IME 비조합) | 팝오버 닫기. 초점이 팝오버 안에 있었으면 헤더 배지로 초점 복귀. 초점이 `#article-url-input`에 있었으면 기존 제출 요약/오류 닫기와 함께 팝오버도 닫고 초점은 `#article-url-input`에 유지. |
| `Ctrl+L` | 창 어디서나 (설정 닫힘, 메인 창 `ready`) | 팝오버가 열려 있으면 닫고 `#article-url-input`에 초점을 옮겨 전체 선택. |

### 단일 공유 알림 영역 규칙 (중복 낭독 방지)

앱 전체에서 시각적으로 숨겨진 polite 알림 영역(`<div role="status" aria-live="polite" aria-atomic="true" class="sr-only">`, `app-shell` 바깥)은 **단 하나**만 유지한다. 헤더 배지나 팝오버에 별도의 `role="status"`를 추가하지 않는다.

#### 상태 전환별 낭독 규칙

| 전환 (`이전` → `이후`) | 낭독 여부 | 낭독 문구 (공유 `role="status"`) | 이유 |
| --- | --- | --- | --- |
| 앱 시작 시 첫 `get_clearance_status()` | **읽지 않음** | — | 초기 상태는 새 변화가 아니다(`list_jobs` 초기 스냅샷 규칙과 동일). |
| `*` → `idle` | **읽지 않음** | — | 세션 없이 창을 닫아 평소 상태로 돌아온 것은 불필요한 소음이다. |
| `idle`·`ready`·`failed` → `required` | **읽지 않음** | — | 사이트 챌린지로 대기열 보류가 걸릴 때는 [main-window.md 5절](./main-window.md#5-accessibility-wcag-21-aa)의 보류 알림(`sr.holdClearance`·`sr.holdClearanceRejected`)이 이미 읽히므로, 배지 전환까지 따로 읽으면 두 번 겹쳐 읽힌다. |
| `verifying`·`checking` → `required` | **읽음** | `보안 인증이 완료되지 않았습니다. 인증 창을 다시 열어 주세요.` | 사용자가 인증을 마치지 않고 창을 닫아 돌아온 경우다. 보류 상태(`clearanceRequired`)는 그대로라 보류 알림이 중복 발생하지 않으며, 결과를 짧게 알린다. |
| `*` → `verifying` | **읽지 않음** | — | 자동 열림 시에는 보류 알림이, 수동 열림 시에는 OS의 `보안 인증 · HentaiPaw Downloader` 창 제목 읽기가 이미 일어나므로 겹치지 않게 한다. |
| `*` → `checking` | **읽지 않음** | — | 일시적인 중간 단계이며 곧 이어지는 `ready`·`failed` 알림을 가리지 않게 한다. |
| `*` → `ready` | **조건부 읽음** | `보안 인증이 완료되었습니다.` | `clearanceRequired` 보류 배너가 활성 상태이거나 방금 해제되어 `sr.holdClearanceCleared`가 읽히는 경우에는 **읽지 않고 억제**한다(두 이벤트 도착 순서 무관 규칙은 [main-window.md 5절](./main-window.md#5-accessibility-wcag-21-aa) 참조). 보류 없이 수동으로 인증을 마친 경우에만 1회 읽는다. |
| `*` → `failed` | **읽음** | `보안 인증 확인 실패: {오류 문구}` (한국어 문구만, 영문 `{code} · {message}` 제외) | 확인 실패 원인을 즉시 전달한다. 팝오버 안 `failed` `.callout`에는 `role="alert"`를 두지 않아 이중 낭독을 막는다. |

#### 기존 `url-intake.md`·`settings.md` 알림 영역과의 조율

1. **같은 렌더의 알림 병합:** 보안 인증 알림(`sr.clearanceReady`, `sr.clearanceFailed`, `sr.clearanceIncomplete`)은 `useDownloader`의 기존 `unspoken` 큐를 그대로 통과한다. 같은 틱에 작업 완료·실패나 제출 요약이 함께 도착하면 `' '`로 이어 한 번에 발화해 서로 덮어쓰지 않게 한다.
2. **3초 진행률 정숙 구간(`QUIET_WINDOW = 3_000`):** 보안 인증 알림이 나가면 `userAnnouncementAt = now`를 갱신해 이후 `3`초 동안 일반 진행률 틱(`25%`/`50%`/`75%`, 15초 간격)을 억제한다. 작업 완료·실패와 제출 요약은 억제하지 않는다.
3. **`open_clearance_window` 거부 오류:** 팝오버가 보이는 상태에서는 팝오버 안 `.callout`의 `role="alert"`로 즉시 읽히며 공유 polite 영역에는 중복 발행하지 않는다.

#### 설정 대화상자가 열린 동안 상태가 바뀔 때

1. **시각 상태:** 설정 모달 뒤의 헤더 배지 상태(`ClearanceStatus`)는 백그라운드 이벤트(`clearance-changed`)대로 최신 `revision`을 반영해 둔다. 모달이 닫히면 최신 배지가 바로 보인다.
2. **팝오버:** 설정을 열 때 팝오버를 닫으며, 설정이 열린 동안 `ready`·`failed` 전환이나 `open_clearance_window` 거부가 도착해도 **모달 뒤에 팝오버를 자동으로 열지 않는다.** 설정이 닫힐 때는 [settings.md](./settings.md#4-accessibility-focus-keyboard-and-live-announcements)대로 초점이 `설정` 버튼으로 돌아가며, 바로 왼쪽에 갱신된 보안 인증 배지가 보인다.
3. **지연 알림과 중복 합치기:** 설정이 열린 동안(`pauseJobNews()` 활성) 도착한 보안 인증 알림(`sr.clearanceReady`, `sr.clearanceFailed`, `sr.clearanceIncomplete`, 또는 모달이 열린 뒤 도착한 `sr.clearanceOpenFailed`)은 즉시 발화하지 않고 설정 모달의 지연 큐에 넣는다.
   - 설정이 열린 동안 보안 인증 상태가 여러 번 바뀌면(예: `failed` → `verifying` → `ready`) **가장 마지막 보안 인증 알림 1건만 남긴다.** 설정이 닫히는 시점의 상태가 그 알림을 만든 상태(`ready`, `failed`, `required`)와 다르면 이미 지난 소식이므로 버린다(단 `sr.clearanceOpenFailed`는 유지).
   - 설정이 저장되어 닫히면 `설정이 저장되었습니다.`(`sr.settingsSaved`) → 지연된 보안 인증 알림(보류 해제로 억제되지 않은 경우) → 지연된 보류 알림 → 지연된 작업 종료·제어 알림 순으로 `' '`로 이어 한 번에 읽는다. 취소·버리기로 닫히면 지연된 보안 인증 알림·보류 알림·작업 알림을 같은 순서로 이어 읽는다.

### Windows 고대비(`forced-colors: active`)와 모션 감소(`prefers-reduced-motion: reduce`)

- **Windows 고대비:**
  - 헤더 배지 버튼은 모든 상태에서 `1px solid ButtonText`를 유지하고 `:focus-visible`은 `2px solid Highlight`를 쓴다. 색이 제거돼도 여섯 상태의 고유 아이콘과 명시적 한국어 문구(`보안 인증`, `보안 인증 필요`, `인증 창 열림`, `보안 인증 확인 중`, `보안 인증 완료`, `보안 인증 실패`)로 구분된다.
  - 팝오버 컨테이너는 `border: 2px solid CanvasText; background: Canvas; color: CanvasText;`로 배경과 경계를 분명히 나눈다.
  - 팝오버 안 `.callout`은 기존 `styles.css`의 고대비 규칙(`border-left: 3px solid ButtonText`)을 그대로 따른다.
- **모션 감소:**
  - 팝오버는 애니메이션 없이 즉시 나타나고 닫힌다(`--duration-fast: 0ms`).
  - `보안 인증 확인 중` 배지와 `확인 중...`·`창 여는 중...` 버튼의 `.spinner`는 회전하지 않는다(기존 `.spinner { animation: none; }` 규칙 적용, 문구는 그대로 표시).

---

## 5. 시각 토큰 (`main-window.md`·`settings.md` 대비 추가분)

[main-window.md 6절](./main-window.md#6-visual-direction-and-design-tokens)과 [settings.md 5절](./settings.md#5-visual-tokens-delta-from-main-windowmd)의 모든 기본 토큰(`--bg-card`, `--bg-hover`, `--text-primary`, `--text-secondary`, `--text-muted`, `--border-subtle`, `--border-control`, `--accent`, `--shadow-modal`, `--status-warn-*`, `--status-active-*`, `--status-done-bg`, `--status-done-text`, `--status-failed-*`, `--danger-hover-bg`, `--disabled-*`)을 그대로 재사용하고, 아래 4개 토큰만 추가한다.

| CSS 사용자 지정 속성 | 밝은 테마 | 어두운 테마 | 검증된 WCAG 대비율 (밝음 / 어두움) | 용도 |
| --- | --- | --- | --- | --- |
| `--warn-hover-bg` | `#FDE9C4` | `#473419` | `--status-warn-text`와 `5.71:1` / `8.21:1` | `보안 인증 필요` 배지 호버 배경 |
| `--active-hover-bg` | `#D6E8FA` | `#223856` | `--status-active-text`와 `6.95:1` / `6.59:1` | `인증 창 열림`·`보안 인증 확인 중` 배지 호버 배경 |
| `--status-done-border` | `#1B7A43` | `#34D399` | `--bg-card`와 `5.37:1` / `8.18:1`; `--status-done-bg`와 `4.73:1` / `7.37:1` | `보안 인증 완료` 배지 테두리 |
| `--done-hover-bg` | `#D2ECDA` | `#1D3F2F` | `--status-done-text`와 `5.70:1` / `7.57:1` | `보안 인증 완료` 배지 호버 배경 |

---

## 6. 확정 한국어 문구 표 (`src/text.ts` 반영 기준)

아래 키와 한국어 문구를 그대로 `src/text.ts`에 반영한다.

### 헤더 배지와 팝오버 문구

| 키 | 확정 한국어 문구 | 용도 |
| --- | --- | --- |
| `clearance.badge.idle` | `보안 인증` | 헤더 배지 (`idle`, `booting`, `startup_error`) |
| `clearance.badge.required` | `보안 인증 필요` | 헤더 배지 (`required`) |
| `clearance.badge.verifying` | `인증 창 열림` | 헤더 배지 (`verifying`) |
| `clearance.badge.verifyingAria` | `보안 인증: 인증 창 열림` | 헤더 배지 `aria-label` (`verifying`) |
| `clearance.badge.checking` | `보안 인증 확인 중` | 헤더 배지 (`checking`) |
| `clearance.badge.ready` | `보안 인증 완료` | 헤더 배지 (`ready`) |
| `clearance.badge.failed` | `보안 인증 실패` | 헤더 배지 (`failed`) |
| `clearance.windowTitle` | `보안 인증 · HentaiPaw Downloader` | 인증 창 타이틀 바 제목 (셸 상수 기준) |
| `clearance.closeAria` | `닫기` | 팝오버 `×` 버튼 `aria-label`·`title` |
| `clearance.title.idle` | `보안 인증` | 팝오버 제목 (`idle`) |
| `clearance.title.required` | `보안 인증 필요` | 팝오버 제목 (`required`) |
| `clearance.title.verifying` | `인증 창 열림` | 팝오버 제목 (`verifying`) |
| `clearance.title.checking` | `보안 인증 확인 중` | 팝오버 제목 (`checking`) |
| `clearance.title.ready` | `보안 인증 완료` | 팝오버 제목 (`ready`) |
| `clearance.title.failed` | `보안 인증 실패` | 팝오버 제목 (`failed`) |
| `clearance.body.idle` | `아직 사이트에서 보안 인증을 요청하지 않았습니다. 필요하면 인증 창을 미리 열어 사이트 접속을 확인할 수 있습니다.` | 팝오버 본문 (`idle`) |
| `clearance.body.required` | `사이트에서 보안 인증을 요청했습니다. 인증 창에서 인증을 마쳐 주세요. 완료되면 보류된 다운로드 작업이 자동으로 이어집니다.` | 팝오버 본문 (`required`) |
| `clearance.body.verifying` | `열린 인증 창에서 보안 인증을 마쳐 주세요. 그다음 앱이 결과를 확인합니다.` | 팝오버 본문 1 (`verifying`) |
| `clearance.body.verifyingHint` | `인증 요청으로 열린 창은 통과하면 자동으로 닫힙니다. 직접 연 창은 인증을 마친 뒤 닫아 주세요.` | 팝오버 본문 2 (`verifying`) |
| `clearance.body.checking` | `사이트에 정상적으로 접속할 수 있는지 확인하는 중입니다. 네트워크 상태에 따라 시간이 조금 걸릴 수 있습니다.` | 팝오버 본문 (`checking`) |
| `clearance.body.ready` | `이제 사이트에 접속할 수 있습니다. 보류된 다운로드 작업이 있으면 자동으로 이어집니다.` | 팝오버 본문 (`ready`) |
| `clearance.body.failedNext` | `인증 창을 다시 열어 보안 인증을 마쳐 주세요. 완료되면 보류된 다운로드 작업이 자동으로 이어집니다.` | 팝오버 다음 할 일 안내 (`failed`) |
| `clearance.action.open` | `인증 창 열기` | 동작 버튼 (`idle`, `required`, `ready`, 보안 인증 보류 배너) |
| `clearance.action.focus` | `인증 창 앞으로 가져오기` | 동작 버튼 (`verifying`, 보류 배너 `verifying`) |
| `clearance.action.reopen` | `인증 창 다시 열기` | 동작 버튼 (`failed`, 보류 배너 `failed`·`rejected: true`) |
| `clearance.action.opening` | `창 여는 중...` | 동작 버튼 (`open_clearance_window` 대기 중, 팝오버·보류 배너 공통) |
| `clearance.action.checking` | `확인 중...` | 동작 버튼 (`checking` 비활성, 팝오버·보류 배너 공통) |
| `sr.clearanceReady` | `보안 인증이 완료되었습니다.` | 공유 `role="status"` (보류 배너가 없을 때 `*` → `ready`) |
| `sr.clearanceFailed` | `보안 인증 확인 실패: {message}` | 공유 `role="status"` (`*` → `failed`) |
| `sr.clearanceIncomplete` | `보안 인증이 완료되지 않았습니다. 인증 창을 다시 열어 주세요.` | 공유 `role="status"` (`verifying`·`checking` → `required`) |
| `sr.clearanceOpenFailed` | `인증 창 열기 실패: {message}` | 공유 `role="status"` (설정 열림 중 `open_clearance_window` 거부 시 지연 알림) |

### 보안 인증 확인 실패(`failed`) 전용 오류 문구 (`clearanceCheckErrorText`)

| 키 / `ErrorCode` | 확정 한국어 문구 |
| --- | --- |
| `challenge_required` | `앱으로 접속하자 사이트에서 보안 인증을 다시 요청했습니다.` |
| `access_denied` | `사이트에서 접근을 거부했습니다. 보안 인증 문제가 아닌 접근 차단일 수 있습니다.` |
| `connection_reset_exhausted` | `보안 인증을 확인하는 동안 서버 연결이 계속 끊어졌습니다. 네트워크 상태를 확인한 뒤 다시 시도해 주세요.` |
| `network_error` | `네트워크 연결 문제나 시간 초과로 보안 인증을 확인하지 못했습니다.` |
| `rate_limited` (`retryAfterSeconds > 0`) *(#46 갱신)* | `서버 요청 제한으로 보안 인증을 확인하지 못했습니다. 약 {duration} 후 다시 시도해 주세요.` |
| `rate_limited` (`retryAfterSeconds` 없음 또는 `0`) | `서버 요청 제한으로 보안 인증을 확인하지 못했습니다. 잠시 후 다시 시도해 주세요.` |
| `http_error` (`status` 있음) | `보안 인증을 확인하는 중 서버가 오류로 응답했습니다. (HTTP {status})` |
| `http_error` (`status` 없음) | `보안 인증을 확인하는 중 서버가 오류로 응답했습니다.` |
| `not_found` | `보안 인증 확인 주소를 사이트에서 찾을 수 없습니다.` |
| `unexpected_content` | `보안 인증을 확인하는 중 서버에서 예상과 다른 형식의 응답을 받았습니다.` |
| `configuration_error` | `앱의 사이트 주소 설정이 올바르지 않아 보안 인증을 확인할 수 없습니다.` |
| `internal_error` | `앱 내부 오류로 보안 인증을 확인하지 못했습니다.` |
| `error.clearance.checkUnknown` | `알 수 없는 오류로 보안 인증을 확인하지 못했습니다.` |

### 인증 창 열기(`open_clearance_window`) 거부 전용 오류 문구 (`clearanceOpenErrorText`)

| 키 / `ErrorCode` | 확정 한국어 문구 |
| --- | --- |
| `configuration_error` | `앱의 사이트 주소 설정이 올바르지 않아 인증 창을 열 수 없습니다.` |
| `io_error` | `인증 창 데이터 폴더에 접근하지 못해 창을 열 수 없습니다. 폴더 권한이나 디스크 공간을 확인해 주세요.` |
| `storage_error` | `앱 데이터에 접근하지 못해 인증 창을 열 수 없습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` |
| `clearance_unavailable` | `이 환경에서는 보안 인증 창을 열 수 없습니다.` |
| `internal_error` | `앱 내부 오류로 인증 창을 열지 못했습니다.` |
| `error.clearance.openUnknown` | `인증 창을 열지 못했습니다.` |
| *(프런트엔드 IPC 오류)* `error.ipc.unavailable` | `다운로더 서비스가 응답하지 않습니다.` |

### 수정된 **Download Job** 오류 문구 (`main-window.md` 동시 반영)

| `ErrorCode` | 새 확정 한국어 문구 | 변경 이유 |
| --- | --- | --- |
| `clearance_unavailable` | `보안 인증이 필요합니다. 오른쪽 위 '보안 인증' 버튼에서 인증을 마친 뒤 '재시도'를 눌러 주세요.` | #8 이후 일반 사이트 챌린지는 작업을 실패시키지 않고 대기열 보류로 처리한다. 이 코드는 인증을 쓸 수 없는 예외 상황이나 이전 버전에서 실패한 작업 행의 폴백 문구로 유지한다. |
| `challenge_required` | `사이트와 다른 서버(예: 이미지 서버)에서 보안 인증을 요청해 인증 창으로 처리할 수 없습니다. 잠시 후 '재시도'를 눌러 주세요.` | 출처가 다른 호스트의 챌린지는 배지를 바꾸지 않고 `challenge_required`로 끝내므로, 인증 창으로 풀 수 없는 사유와 `'재시도'` 안내를 분명히 밝힌다. |
| `connection_reset_exhausted` | `서버 연결이 계속 끊어져 접속하지 못했습니다. 잠시 후 '재시도'를 눌러 주세요.` | 연결 수립 재시도 소진 동작과 다음 행동(`'재시도'`)을 자연스러운 한국어로 적는다. |

---

## 7. 와이어프레임

### `560px` 최소 너비 헤더 (가장 긴 `checking` 배지 기준)

```text
+------------------------------------------------------------------+
| HentaiPaw Downloader        [ (o) 보안 인증 확인 중 ]   [ 설정 ] |
+------------------------------------------------------------------+
| 작품 URL                                                         |
| +-----------------------------------------------+ +------------+ |
| | https://hentaipaw.com/articles/123456         | |  다운로드  | |
| +-----------------------------------------------+ +------------+ |
```

### `required` 상태 팝오버 (배지 클릭 후)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                        [ ! 보안 인증 필요 ]  [ 설정 ] |
+----------------------------------------------------------------------------+
|                                  +---------------------------------------+ |
| 작품 URL                         | 보안 인증 필요                    [X] | |
| +------------------------------+ | 사이트에서 보안 인증을 요청했습니다.  | |
| | https://hentaipaw.com/...    | | 인증 창에서 인증을 마쳐 주세요.       | |
| +------------------------------+ | 완료되면 보류된 다운로드 작업이       | |
| 작품 URL이나 URL이 포함된 글을   | 자동으로 이어집니다.                  | |
|                                  |                      [ 인증 창 열기 ] | |
|                                  +---------------------------------------+ |
+----------------------------------------------------------------------------+
```

### `verifying` 상태 팝오버 (인증 창이 열려 있는 동안)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                        [ ↗ 인증 창 열림 ]    [ 설정 ] |
+----------------------------------------------------------------------------+
|                                  +---------------------------------------+ |
|                                  | 인증 창 열림                      [X] | |
|                                  | 열린 인증 창에서 보안 인증을 마쳐     | |
|                                  | 주세요. 그다음 앱이 결과를            | |
|                                  | 확인합니다.                           | |
|                                  |                                       | |
|                                  | 인증 요청으로 열린 창은 통과하면      | |
|                                  | 자동으로 닫힙니다. 직접 연 창은       | |
|                                  | 인증을 마친 뒤 닫아 주세요.           | |
|                                  |            [ 인증 창 앞으로 가져오기 ] | |
|                                  +---------------------------------------+ |
```

### `ready` 상태 팝오버 (보류 없이 수동 인증을 마친 직후 또는 배지 클릭 시)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                        [ ✓ 보안 인증 완료 ]  [ 설정 ] |
+----------------------------------------------------------------------------+
|                                  +---------------------------------------+ |
|                                  | 보안 인증 완료                    [X] | |
|                                  | 이제 사이트에 접속할 수 있습니다.     | |
|                                  | 보류된 다운로드 작업이 있으면         | |
|                                  | 자동으로 이어집니다.                  | |
|                                  |                      [ 인증 창 열기 ] | |
|                                  +---------------------------------------+ |
```

### `failed` 상태 팝오버 (`challenge_required` 예시)

```text
+----------------------------------------------------------------------------+
| HentaiPaw Downloader                        [ × 보안 인증 실패 ]  [ 설정 ] |
+----------------------------------------------------------------------------+
|                                  +---------------------------------------+ |
|                                  | 보안 인증 실패                    [X] | |
|                                  | |! 앱으로 접속하자 사이트에서 보안    | |
|                                  | |  인증을 다시 요청했습니다.          | |
|                                  | |  challenge_required · challenge ... | |
|                                  |                                       | |
|                                  | 인증 창을 다시 열어 보안 인증을 마쳐  | |
|                                  | 주세요. 완료되면 보류된 다운로드      | |
|                                  | 작업이 자동으로 이어집니다.           | |
|                                  |                 [ 인증 창 다시 열기 ] | |
|                                  +---------------------------------------+ |
```

### `open_clearance_window` 거부 시 팝오버 (팝오버 버튼에서 호출한 경우)

```text
                                   +---------------------------------------+
                                   | 보안 인증 필요                    [X] |
                                   | 사이트에서 보안 인증을 요청했습니다.  |
                                   | 인증 창에서 인증을 마쳐 주세요.       |
                                   | 완료되면 보류된 다운로드 작업이       |
                                   | 자동으로 이어집니다.                  |
                                   |                                       |
                                   | |! 인증 창 데이터 폴더에 접근하지     |
                                   | |  못해 창을 열 수 없습니다. 폴더     |
                                   | |  권한이나 디스크 공간을 확인해      |
                                   | |  주세요.                            |
                                   | |  문제 경로: [C:\Users\...\clearance]|
                                   | |  io_error · permission denied       |
                                   |                      [ 인증 창 열기 ] |
                                   +---------------------------------------+
```

---

## 8. 백엔드 계약 연결 (`BackendAdapter`)

`src/backend.ts`와 `src/tauriBackend.ts`에 Issue #5 구현 계약의 세 항목을 추가한다.

```ts
export type ClearanceState =
  | 'idle'
  | 'required'
  | 'verifying'
  | 'checking'
  | 'ready'
  | 'failed'

export interface ClearanceStatus {
  /** 커질 때만 반영한다. */
  revision: number
  state: ClearanceState
  /** `state === 'failed'`일 때만 존재한다. */
  error?: EngineError
}
```

- `getClearanceStatus(): Promise<ClearanceStatus>` → `invoke<ClearanceStatus>('get_clearance_status')`
- `openClearanceWindow(): Promise<void>` → `invoke<void>('open_clearance_window')` (열지 못하면 `EngineError` 또는 프런트엔드 IPC 오류로 거부)
- `onClearanceChanged(listener: (status: ClearanceStatus) => void): Promise<() => void>` → `listen<ClearanceStatus>('clearance-changed', (event) => listener(event.payload))`
- **구독 순서와 리비전 게이팅:** 앱 시작 시 `onClearanceChanged`를 먼저 등록한 뒤 `getClearanceStatus()`를 호출한다. 들어온 `ClearanceStatus`는 `lastClearanceRevision === null || incoming.revision > lastClearanceRevision`일 때만 반영하고, 같거나 오래된 `revision`은 무시한다.

---

## 9. 화면 작업자 확인 목록 (점검 목록 · Seam 2 테스트 기준)

### 헤더 배지와 레이아웃
- [ ] 헤더 배지 버튼이 `설정` 버튼 바로 왼쪽에 렌더링되며, `booting`과 `startup_error`에서는 `보안 인증` 문구로 비활성(`disabled`) 상태를 유지한다.
- [ ] 여섯 상태(`idle`, `required`, `verifying`, `checking`, `ready`, `failed`) 각각에서 확정 한국어 문구(`보안 인증`, `보안 인증 필요`, `인증 창 열림`, `보안 인증 확인 중`, `보안 인증 완료`, `보안 인증 실패`), 전용 아이콘/스피너(`aria-hidden="true"`), 밝은·어두운 테마 색 토큰이 정확히 적용된다.
- [ ] 창 너비 `560px`에서 가장 긴 `보안 인증 확인 중` 배지가 표시돼도 헤더가 줄바꿈되거나 가로로 넘치지 않는다.
- [ ] `revision <= lastClearanceRevision`인 `clearance-changed` 이벤트나 늦게 도착한 `getClearanceStatus()` 응답은 무시한다.
- [ ] 대기열 보류 배너는 [main-window.md 3-2절](./main-window.md#3-2-대기열-보류-배너와-보류-중인-작업-표시-issue-8)의 규칙을 따르며, 프록시 설정(#19) 관련 UI는 넣지 않는다.

### 팝오버, 안내, `open_clearance_window` 거부
- [ ] 배지를 클릭하거나 `Enter`·`Space`로 누르면 비모달 팝오버(`role="region"`, `aria-expanded`, `aria-controls`)가 열리고 닫히며, `<header>`의 `overflow`에 잘리지 않는다.
- [ ] 여섯 상태 모두 2절의 확정 제목·본문·동작 버튼 문구("작업이 중단되었습니다"·"실패한 작업의 '재시도'" 제거, 자동 재개 반영)를 표시한다. `checking`과 `open_clearance_window` 대기 중(`opening`)에는 버튼이 `aria-disabled="true"`·`aria-busy="true"`가 되고 클릭을 무시한다.
- [ ] `verifying`에서 `인증 창 앞으로 가져오기`를 누르면 `openClearanceWindow()`를 호출한다.
- [ ] `failed`에서 `challenge_required`, `access_denied`, `connection_reset_exhausted`, `network_error`, `rate_limited`(초 포함/미포함), `http_error`(상태 코드 포함/미포함), `not_found`, `unexpected_content`, `configuration_error`, `internal_error`, 알 수 없는 코드 및 `error` 누락 각각에 6절의 확정 한국어 문구와 다음 할 일 안내, `{code} · {message}`(`lang="en"`)를 표시하며 쿠키 이름·값을 노출하지 않는다.
- [ ] 팝오버 버튼에서 호출한 `openClearanceWindow()`가 거부되면 `ClearanceStatus.state`를 바꾸지 않고, 팝오버 안 `.callout`에만 `role="alert"` 한국어 문구(6절 코드별 문구 및 `error.ipc.unavailable`), 선택 `문제 경로:`, `role="alert"` 밖 `{code} · {message}`(`lang="en"`)를 표시한다(보류 배너에는 중복 표시하지 않음). 같은 거부가 반복돼도 다시 알리며, 재시도 클릭·`verifying`/`checking`/`ready` 전환·팝오버 닫기 시 오류를 지운다.
- [ ] OS 창 초점이 인증 창으로 이동해도(`window.blur`) 팝오버는 닫히지 않는다. `verifying`·`checking`에서 `ready` 또는 `failed`로 전환될 때 보안 인증 보류 배너가 활성 상태이거나 방금 해제된 경우에는 팝오버를 자동으로 열지 않으며, 보류 없이 수동으로 인증한 경우(설정 닫힘)에만 초점을 뺏지 않고 자동으로 연다. 앱 시작 시 초기 상태와 `required` 전환에서는 자동으로 열지 않는다.
- [ ] `×` 버튼, `Escape`(IME 조합 중 제외), 바깥 클릭, `Ctrl+L`, 설정 열기, 드래그 앤 드롭에서 2절·4절의 닫힘과 초점 복귀 규칙대로 동작한다.

### 인증 창 (셸 점검)
- [ ] 인증 창 제목이 `보안 인증 · HentaiPaw Downloader`이고, 기본 크기 `560 × 600` DIP, 최소 크기 `420 × 480` DIP, 네이티브 타이틀 바, `alwaysOnTop: false`로 열린다.
- [ ] 새로 열 때 메인 창 중앙 기준으로 해당 모니터 작업 영역 안에 클램핑되어 열리며, 이미 열려 있을 때 `open_clearance_window()`를 다시 호출하면 위치·크기를 유지한 채 최소화 해제 후 앞으로 가져온다.
- [ ] 인증 페이지에 스크립트나 안내 UI를 주입하지 않으며, 챌린지 때문에 연 창은 확인 통과 시 저절로 닫힌다.

### 키보드, 화면 읽기, 설정 모달 조율
- [ ] `Tab` 순서가 `보안 인증` 배지 → (팝오버 열림 시 내부) → `설정` → `#article-url-input` → `다운로드` → (제출 요약) → (보류 배너 컨트롤) → 작업 목록 순이며, 앱 준비 완료 시 초기 초점은 `#article-url-input`에 유지된다.
- [ ] `verifying` 배지의 접근 가능한 이름이 `보안 인증: 인증 창 열림`이고, 모든 상태에서 화면 문구가 접근 가능한 이름에 포함된다.
- [ ] DOM 전체에 `role="status"`는 단일 공유 영역 하나만 존재한다. 초기 로드, `*` → `idle`, `idle`/`ready`/`failed` → `required`, `*` → `verifying`, `*` → `checking`에서는 보안 인증 알림을 읽지 않는다.
- [ ] 보류 없이 수동으로 인증한 `*` → `ready`(`보안 인증이 완료되었습니다.`), `*` → `failed`(한국어 문구만, 팝오버 `.callout`에는 `role="alert"` 없음), `verifying`·`checking` → `required`(`보안 인증이 완료되지 않았습니다. 인증 창을 다시 열어 주세요.`)는 공유 `role="status"`로 1회만 읽으며, 3초 진행률 정숙 구간(`QUIET_WINDOW`)을 적용하고 같은 틱의 작업 종료·제출 요약과 `' '`로 이어 읽는다. `clearanceRequired` 보류가 풀릴 때는 `sr.clearanceReady`를 억제해 `sr.holdClearanceCleared`와 중복 읽지 않는다.
- [ ] 설정 대화상자가 열린 동안 `clearance-changed`가 도착하면 모달 뒤에 팝오버를 열지 않고 헤더 배지만 갱신하며, 보안 인증 알림은 지연 큐에서 최신 1건만 유지하다 설정이 닫힐 때 `설정이 저장되었습니다.` 뒤(지연된 보류 알림·작업 알림 앞)로 이어 한 번에 읽는다(닫힐 때 상태가 알림을 만든 상태와 다르면 폐기). 설정이 열린 동안 `open_clearance_window()`가 거부되면 `sr.clearanceOpenFailed`를 지연 큐에 넣는다.

### 수정된 **Download Job** 오류 문구
- [ ] 실패한 **Download Job**의 `clearance_unavailable`, `challenge_required`, `connection_reset_exhausted`가 6절(및 [main-window.md](./main-window.md))의 새 한국어 문구로 표시되며, 구 문구("이 환경에서는 보안 인증을 진행할 수 없습니다.", "프록시 설정")가 더 이상 나타나지 않는다.
