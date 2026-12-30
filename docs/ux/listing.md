# 목록 선택 창 UX 명세

- **대상 티켓:** Issue #16 (**Listing** 단일 페이지 선택 창), **Issue #46 (목록 읽기 중 서버 요청 제한 대기 표시)**
- **상위 명세:** Issue #1
- **기준 문서:** [main-window.md](./main-window.md) — 창 외형(`860 × 620` 기본, `560 × 440` 최소), 타이포그래피, 간격, 모서리 반경, 모션, CJK 규칙, 기존 색 토큰, 확정 한국어 표시 용어 표, 오류 상자(`.callout`), 공유 `role="status"` 규칙을 그대로 따른다. 모달·초점 가두기·`inert` 규칙은 [settings.md](./settings.md), 제출·드래그 앤 드롭 규칙은 [url-intake.md](./url-intake.md), 중복 확인과 다시 받기 안내·교체 작업 규칙은 [redownload.md](./redownload.md), 작업 행 표지 이미지 규칙은 [queue.md 10절](./queue.md#10-작업-행-표지-이미지), 보안 인증 상태·창 열기 규칙은 [clearance.md](./clearance.md)를 그대로 잇는다.
- **구현 계약 기준:** Issue #16 "구현 계약 (#16)" 댓글(2026-12-30)을 보장 범위의 기준으로 삼는다.
- **플랫폼:** Windows 10·11 데스크톱 (Tauri v2, React, TypeScript, Tailwind CSS)
- **상태:** **확정(#16, 2026-12-30)** — 이 문서의 배치와 [9절 문구 표](#9-문구-표-확정16-2026-12-30)는 사용자 승인을 받았다.
- **화면 문구 규칙:** 한국어(`<html lang="ko">`)를 쓴다. 상태와 결과 설명은 `합니다체`(`-습니다`, `-입니다`)로 쓰고, 사용자가 할 일을 안내할 때는 `~해 주세요`를 쓴다. `~할 수 있습니다`는 실제 가능 여부나 선택 사항을 말할 때만 쓴다. `해요체`(`-해요`, `-하세요`)와 `-하십시오`는 쓰지 않는다. 버튼·제목·상태는 짧은 명사형으로 쓰고, 치환 값 뒤에는 받침에 따라 달라지는 조사(`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`)를 붙이지 않는다. 오류 문구는 원인을 확신할 수 없으면 단정하지 않으며, 엔진 오류 문구와 오류 코드는 영어 그대로 둔다.
- **도메인 용어:** 본 문서의 설명에는 `GLOSSARY.md`의 영어 용어(**Listing**, **Listing Candidate**, **Article**, **Download Job**, **Completed History**, **Clearance Session**)를 쓰고, 화면 문구에는 [main-window.md](./main-window.md#korean-display-terminology-glossary-mapping)의 확정 한국어 표시 용어(`목록`, `작품`, `다운로드 작업`, `완료 기록`, `보안 인증`)를 쓴다. 대기열은 `다운로드 작업`으로 쓰고 `목록`이라 부르지 않는다.
- **만들지 않을 것(범위 밖):** 여러 쪽 모으기와 쪽 이동(#17), 언어로 거르기와 모르는 언어 알아보기(#18), 창 안의 검색이나 정렬, 표지 크게 보기·우클릭 메뉴, 창이 열린 사이 사이트에서 바뀐 목록 감지, 앱 재시작 뒤 선택 창 복원. #17과 #18이 도구 줄과 상태를 붙일 자리는 1절에 한 줄로만 남겨 둔다.

---

## 1. 창의 크기와 구조

### 모달 크기

[settings.md](./settings.md#modal-dialog-geometry-and-560-x-440-fit)와 [redownload.md](./redownload.md#1-중복-확인-대화상자)가 쓰는 같은 모달 레이어(`z-40`, `--bg-backdrop`, `--bg-card`, `1px solid var(--border-subtle)`, `--radius-lg`, `--shadow-modal`)를 쓰되, 작품 40개를 편하게 훑고 고를 수 있도록 `Dialog`에 넓은 크기(`max-width: 760px`)를 둔다.

- **너비:** `width: min(760px, calc(100vw - 32px))`
  - 기본 창(`860 × 620`): **`760px`** (좌우 여백 `50px`)
  - 최소 창(`560 × 440`): **`528px`** (좌우 여백 `16px`)
  - 넓은 창(`> 860px`): **`760px`** 상한을 유지해 왼쪽 체크박스·표지와 오른쪽 제목·배지 사이가 과도하게 벌어지지 않게 한다.
- **높이:** `max-height: calc(100vh - 32px)`
  - 기본 창(`860 × 620`): 최대 **`588px`**
  - 최소 창(`560 × 440`): 최대 **`408px`**
  - 로딩·빈 결과·오류·보류 상태는 내용 높이에 맞춰 간결하게 열리고, 후보가 많아지면 최대 높이까지 커져 본문 하나만 세로 스크롤한다.

### 행형 vs 카드 격자: 행형(단일 열 세로 목록) 채택

작품 40개를 `860 × 620`과 `560 × 440`에서 훑어보고 고르는 용도로 **행형(단일 열 세로 목록)**을 선택한다.

| 비교 항목 | 행형 (채택) | 카드 격자 (기각) |
| --- | --- | --- |
| **긴 CJK 제목 가독성** | `760px` 모달에서 텍스트 열 **`621px`**, `560px` 최소 창에서도 **`389px`**을 온전히 써서 `[작가] 제목 (원작)` 꼴의 긴 한·일·중 제목이 2줄 안에 대부분 보인다. | 3~4열 격자는 카드 폭이 `160~220px`에 그쳐 대괄호 앞부분만 보이다 잘려 작품을 구별하기 어렵다. |
| **빠른 훑기와 체크 조작** | 왼쪽 수직선 하나에 체크박스와 표지가 일렬로 정렬되어 위아래로 훑으며 연속 선택·해제하기 쉽다. 행 전체가 클릭 대상이 된다. | 2차원 시선 이동이 필요하고, 배지와 체크박스가 표지를 가리거나 행 높이가 열마다 들쭉날쭉해진다. |
| **표지 재사용 (`queue.md` 10절)** | 메인 대기열과 같은 `48 × 68px` 표지 컴포넌트(`Cover`)·정적 대체 그림·`100ms` 전환·`aria-hidden` 규칙을 크기 변경 없이 그대로 재사용한다. | 격자용 큰 표지 비율을 새로 맞추고 표지 위 오버레이 유혹이 생겨 [queue.md 10절](./queue.md#10-작업-행-표지-이미지) 원칙과 어긋난다. |
| **최소 창(`560 × 440`) 노출량** | 행 높이가 `1px` 구분선을 포함해 제목 1줄 `89px`, 2줄 `93px`이라 최소 창에서도 약 **2.5개**(기본 창 약 **4.4개**, 제목 2줄 기준)가 보이고, 열 개수가 바뀌는 반응형 튐이 없다. | 큰 카드(`240px+`)는 최소 창 높이 `408px`에서 1줄조차 잘려 스크롤이 답답하다. |

### 4단 수직 구조와 스크롤 규칙

중첩 스크롤을 만들지 않고 **본문(`flex: 1; min-height: 0; overflow-y: auto`) 하나만** 세로 스크롤한다.

1. **머리글 (`flex-shrink: 0`, `border-bottom: 1px solid var(--border-subtle)`, `padding: 12px 16px`, 높이 약 `68px`):**
   - 왼쪽 열(`min-width: 0; flex: 1`):
     - 제목(`<h2 id="listing-dialog-title" class="text-title">`): 단일 목록은 **`목록 선택`**, 여러 목록을 한 번에 제출했을 때는 **`목록 선택 ({current} / {total})`**(예: `목록 선택 (1 / 3)`).
     - 출처 부제(`<p id="listing-dialog-source" class="mt-0.5 flex min-w-0 items-center gap-1.5 text-meta text-secondary">`): 목록 종류 한국어 레이블(`작가`, `태그`, `원작`, `그룹`, `캐릭터`, `분류`, `검색`, `순위`, `홈`) + `·` (`aria-hidden="true"`) + 원본 URL(`<span dir="ltr" title={url} class="min-w-0 truncate font-mono text-muted">{url}</span>`). `keyword`, `type`, `t`, `page` 등 쿼리가 포함된 원본 URL을 그대로 노출하되 한 줄 말줄임으로 가로 넘침을 막는다.
   - 오른쪽: 닫기 아이콘 버튼(`×`, `28 × 28px`, `aria-label="닫기"`, `title="닫기"`).
2. **고정 도구 줄 (`flex-shrink: 0`, 후보가 1개 이상인 `ready`·`submitting` 상태에서만 표시, `border-bottom: 1px solid var(--border-subtle)`, `background: var(--bg-subtle)`, `padding: 8px 16px`, 높이 약 `45px`):**
   - `display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px;`
   - 왼쪽: 선택 건수 요약(4절).
   - 오른쪽: 일괄 선택 버튼 **`새 작품 모두 선택`**, **`모두 해제`**(3절).
   - **#17·#18 확장 자리(설계하지 않음):** 여러 쪽 모으기·쪽 이동(#17)의 쪽 상태·더 불러오기 버튼과 언어 거르기(#18)의 언어 필터 막대는 이 고정 도구 줄의 확장 행(바로 아래, 본문 스크롤 바깥)에 붙인다.
3. **본문 (`flex: 1; min-height: 0; overflow-y: auto`):**
   - 상태에 따라 5절의 여덟 가지 화면 중 하나를 표시한다. `ready`·`submitting`에서는 `<ul role="list" aria-label="목록의 작품" class="divide-y divide-divider">` 안에 작품 행을 사이트 순서대로 작품마다 한 번씩 표시한다(계약 2).
4. **바닥글 (`flex-shrink: 0`, `border-top: 1px solid var(--border-subtle)`, `background: var(--bg-subtle)`, `padding: 12px 16px`):**
   - **조건부 다시 받기 안내 줄** (`selectedRedownload > 0`일 때만 버튼 행 위, 4절).
   - **조건부 추가 실패 오류 상자** (`#listing-add-error`, 추가 실패 시에만 버튼 행 위, 5절).
   - **버튼 행** (`display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 12px`):
     - 왼쪽(남은 목록이 1개 이상 있을 때만): 보조 버튼 **`남은 목록 모두 닫기`**.
     - 오른쪽(`margin-left: auto; display: flex; align-items: center; gap: 8px`): 보조 버튼 **`닫기`**(남은 목록이 있으면 **`이 목록 건너뛰기`**) + 주요 추가 버튼(`ready`·`submitting` 상태에서만 표시).

### `860 × 620` · `560 × 440` 폭·높이 검증

| 측정 항목 | 기본 창 (`860 × 620`, 모달 `760 × 588`) | 최소 창 (`560 × 440`, 모달 `528 × 408`) |
| --- | --- | --- |
| **작품 행 텍스트 열 가용 폭** *(스크롤바 `17` + 테두리 `2` + 패딩 `32` + 체크박스 `16` + 간격 `12` + 표지 `48` + 간격 `12` = `139px` 제외)* | **`621px`** | **`389px`** |
| **도구 줄 1줄 배치** *(좌 `작품 40개 중 17개 선택 (다시 받기 2개)` `~220px` + 우 `새 작품 모두 선택` `~110px` + `8px` + `모두 해제` `~74px` = `~412px`)* | **1줄 유지** (여유 `~314px`) | **1줄 유지** (가용 `494px`, 여유 `~82px`) |
| **바닥글 버튼 행** *(좌 `남은 목록 모두 닫기` `~128px` + 우 `이 목록 건너뛰기` `~108px` + `작품 40개 추가` `~116px` + 간격 `20px` = `~372px`)* | **1줄 유지** (여유 `~354px`) | **1줄 유지** (가용 `494px`, 여유 `~122px`) |
| **본문 가용 높이 / 보이는 행 수** *(기본 바닥글 `61px`, 제목 2줄 행 `93px` 기준)* | **`412px` / 약 4.4행** | **`232px` / 약 2.5행** |
| **본문 가용 높이 / 보이는 행 수** *(다시 받기 안내 줄 포함, 바닥글 `123px`)* | **`350px` / 약 3.8행** | **`170px` / 약 1.8행** |

---

## 2. 작품 하나의 모양

각 **Listing Candidate**는 `<li key={candidate.articleId}>` 안에 `<label>`로 행 전체를 감싸 한 번 클릭으로 선택·해제할 수 있게 한다(이미 대기열에 있는 작품과 추가 중인 상태는 `disabled`로 클릭 무시, `cursor-default`). 행 내부에는 체크박스 외 다른 버튼이나 링크를 두지 않는다.

### 행 내부 배치 (`display: flex; align-items: flex-start; gap: 12px; padding: 10px 16px`)

1. **체크박스 (`flex-shrink: 0`):**
   - 네이티브 `<input id="listing-item-{articleId}" type="checkbox" />` (`16 × 16px`, `accent-color: var(--accent)`, `margin-top: 26px` — `68px` 표지 세로 중앙 정렬).
   - `aria-labelledby="listing-item-title-{articleId}"`, `aria-describedby="listing-item-meta-{articleId}"`.
   - **초기 선택 규칙(계약 8):**
     - 이미 대기열에 있는 작품(미완료 **Download Job**: `queued`·`resolving`·`downloading`·`paused`) → **미선택, `disabled`**.
     - **Completed History**에 있는 작품(대기열에 활성 작업 없음) → **미선택, 선택 가능**.
     - 그 밖의 새 작품 → **선택됨, 선택 가능**.
2. **표지 (`48 × 68px`, `flex-shrink: 0`, [queue.md 10절](./queue.md#10-작업-행-표지-이미지) 재사용):**
   - 메인 대기열의 `Cover` 컴포넌트 규격(`48 × 68px`, `--radius-sm`, `1px solid var(--border-subtle)`, `--bg-subtle`, 정적 대체 그림 1종, `100ms` `opacity` 전환, `aria-hidden="true"`, `alt=""`, `width={48} height={68} decoding="async"`, `draggable={false}`)을 그대로 쓴다.
   - 화면은 `articleId`만 지정해 #41의 로컬 표지 저장소(`Covers` / `getStoredCover`·`getCover`)로 받으며, 표지 URL을 화면이 정하지 못한다(계약 6). 표지 주소가 없는 작품은 정적 대체 그림을 유지한다(계약 4).
   - 이미 대기열에 있어 고를 수 없는 작품만 `<img>`에 `opacity: 0.6`(고대비 `opacity: 1`)을 적용한다. 완료 배지가 있는 작품은 선택 가능하므로 원본(`opacity: 1`) 그대로 둔다.
3. **오른쪽 정보 열 (`flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 6px; padding-top: 2px`):**
   - **1줄 — 제목 (`#listing-item-title-{articleId}`):**
     - 사이트 원문 제목을 그대로 표시한다(`text-row-title`, `line-clamp-2`, `dir="auto"`, `title={title}`, `.site-text`). 이미 대기열에 있는 작품만 `--text-secondary`로 차분하게 낮춘다.
     - `language.kind === 'mapped'`일 때만 `lang={language.code}`를 설정해 [main-window.md 4절](./main-window.md#4-content-edge-cases-and-cjk-handling)의 일본어·중국어 글꼴과 줄바꿈 규칙을 그대로 적용한다.
   - **2줄 — 언어·작품 번호·상태 배지 (`#listing-item-meta-{articleId}`, `display: flex; flex-wrap: wrap; align-items: center; gap: 6px`):**
     - **언어 배지 (항상 표시):** 중립 `.pill`(`--bg-subtle`, `1px solid var(--border-subtle)`, `--text-secondary`, `text-badge`, `--radius-sm`). `mapped`이면 `languageText`의 한국어 이름(`일본어`, `한국어`, `영어`, `중국어` 등), 국기가 없거나 모르는 국기(`missing`)이면 `알 수 없음`(`row.languageMissing`, `aria-label="언어: 알 수 없음"` — 계약 5).
     - **작품 번호:** `#{articleId}` (`text-meta`, `--text-muted`, `tabular-nums`). 같은 제목의 다른 판본을 구별한다.
     - **상태 배지 (해당할 때만 표시, 우선순위: `다운로드 작업에 있음` > `이미 받은 작품`):**

| 작품 상태 | 배지 표시 | 색 토큰 (기존 재사용) | 체크박스 · 행 상호작용 |
| --- | --- | --- | --- |
| **새 작품** *(대기열·완료 기록 모두 없음)* | 배지 없음 | — | 기본 **선택됨**, 호버 `--bg-hover` |
| **이미 받은 작품** *(미선택)* | `이미 받은 작품` | `--status-done-bg` / `--status-done-text` | 기본 **미선택**, 호버 `--bg-hover`, 툴팁 `이미 받은 작품입니다. 선택하면 지금 설정으로 다시 받아 기존 파일과 바꿉니다.` |
| **이미 받은 작품** *(사용자가 직접 선택)* | `이미 받은 작품` + `다시 받기` | 완료(`--status-done-*`) + 다시 받기(`--status-warn-bg` / `--status-warn-text`) | **선택됨** (`Force Re-download` 대상), 호버 `--bg-hover` |
| **이미 대기열에 있음** *(미완료 작업 `queued`·`resolving`·`downloading`·`paused`)* | `다운로드 작업에 있음` | `--status-queued-bg` / `--status-queued-text` | **미선택 · `disabled`**, 호버 없음, 표지 `opacity: 0.6`, 제목 `--text-secondary`, 툴팁 `이미 다운로드 작업에 있어 선택할 수 없습니다.` |

### 모달이 열린 사이 실시간 갱신과 사용자 선택 유지 (계약 9·11)

- **사용자 선택 기록 보존(계약 9):** 표지가 늦게 도착하거나, 다른 작품의 상태가 바뀌거나, 추가에 실패해도 사용자가 직접 바꾼 선택(`checked`·`unchecked` 변경 기록)은 초기화하지 않는다.
- **열린 사이 대기열에 들어간 작품:** 메인 스냅샷(`EngineSnapshot.jobs`)에 미완료 작업이 생기면 해당 행은 즉시 `다운로드 작업에 있음` 배지·`disabled`로 바뀌고 선택 건수에서 빠진다.
- **열린 사이 백그라운드 작업이 완료된 작품:** 목록을 열었을 때 `다운로드 작업에 있음`이었던 작품이 열린 사이 `completed`로 끝나면, `이미 받은 작품` 배지로 바뀌고 사용자가 직접 체크한 적이 없으므로 미선택 상태로 남는다. 반대로 목록을 열 때 완료 배지가 없었던 작품이 열린 사이 완료되어 사용자가 완료 배지를 보지 못한 채 추가를 누른 경우, 백엔드가 `Force Re-download`로 올리지 않고 건너뛰어 결과 건수에 반영한다(계약 11).

---

## 3. `새 작품 모두 선택`과 `모두 해제`

실수로 많은 완료 작품을 한꺼번에 `Force Re-download`해 기존 파일을 바꾸는 사고를 막기 위해, 일괄 선택은 **새 작품만** 다룬다.

| 버튼 | 동작 | 비활성(`disabled`) 조건 |
| --- | --- | --- |
| **`새 작품 모두 선택`** (`rowButton`) | 선택 가능한 작품 중 **`이미 받은 작품` 배지가 없는 작품만** 모두 선택한다. 선택되지 않은 `이미 받은 작품`은 건드리지 않으며, 사용자가 이미 직접 체크해 둔 `이미 받은 작품`은 유지한다. | 선택 가능한 새 작품이 `0`개이거나, 선택 가능한 새 작품이 이미 모두 선택되었거나, `submitting` 중일 때. |
| **`모두 해제`** (`rowButton`) | 현재 선택된 **모든 작품**(새 작품과 사용자가 직접 체크한 `이미 받은 작품` 모두)을 해제한다. | 현재 선택된 작품이 `0`개이거나 `submitting` 중일 때. |

- **툴팁(`title`):**
  - `새 작품 모두 선택`: `이미 받은 작품과 이미 다운로드 작업에 있는 작품은 제외하고 새 작품만 모두 선택합니다.`
  - `모두 해제`: `선택한 작품을 모두 해제합니다.`
- **왜 이 방식인가:**
  1. 버튼 이름 자체가 `새 작품 모두 선택`이므로, 누르기 전에 `이미 받은 작품`이 딸려 체크되지 않는다는 사실이 분명하다.
  2. 이미 받은 작품만 1~2개 골라 다시 받고 싶을 때는 `모두 해제` → 원하는 `이미 받은 작품` 체크 → 추가의 3단계로 바로 끝난다.
  3. 이미 받은 작품 40개를 한 클릭으로 실수 재다운로드하는 위험을 구조적으로 차단한다.

---

## 4. 선택 건수, 다시 받기 안내, 추가 버튼

### 도구 줄 왼쪽: 선택 건수 요약

[main-window.md](./main-window.md#korean-display-terminology-glossary-mapping)의 확정 표시 용어 규칙(`작품 40개 중 12개 선택`)을 그대로 따른다. 전체 개수(`{total}`)는 이 쪽의 모든 **Listing Candidate** 수(이미 대기열에 있는 작품 포함)다.

- 다시 받기 작품이 선택되지 않았을 때: **`작품 {total}개 중 {selected}개 선택`** (`text-meta`, `--text-secondary`, `tabular-nums`)
- 다시 받기 작품이 1개 이상 선택되었을 때: **`작품 {total}개 중 {selected}개 선택 (다시 받기 {redownload}개)`** (`다시 받기 {redownload}개` 부분은 `--status-warn-text`, `font-weight: 500`)

### 바닥글: 다시 받기 안내 줄 (#12와 일관)

사용자가 `이미 받은 작품` 배지가 있는 작품을 1개 이상 체크했을 때만 바닥글 버튼 행 바로 위(`margin-bottom: 10px`)에 경고 안내 줄(`.listing-redownload-notice`, `id="listing-redownload-notice"`, `background: var(--status-warn-bg)`, `border: 1px solid var(--status-warn-border)`, `border-radius: var(--radius-sm)`, `padding: 6px 10px`, `text-meta`, `--status-warn-text`)을 표시한다.

- **문구:** `이미 받은 작품 {count}개를 지금 설정으로 다시 받습니다. 새 파일을 모두 받아 확인한 뒤 같은 위치의 기존 파일과 바꾸며, 실패하거나 취소해도 기존 파일은 그대로 남습니다.`
- **#12와의 일관성:** [redownload.md 1절](./redownload.md#1-중복-확인-대화상자)의 교체 안전·범위 안내(`duplicate.replaceInfo`·`duplicate.replaceScope`)와 같은 원칙(새 파일 전체 확인 뒤 교체, 지금 설정으로 같은 위치만 교체, 실패·취소 시 기존 파일 유지)을 2줄로 압축해 어긋남이 없게 한다.
- **스크린 리더 소음 방지:** 이 안내 줄에는 `role="alert"`를 붙이지 않고(체크박스마다 반복 발화 방지), 아래 추가 버튼에 `aria-describedby="listing-redownload-notice"`로 연결해 추가 버튼에 초점이 갈 때 읽히게 한다.

### 바닥글 오른쪽: 주요 추가 버튼 (`primaryButton`, `min-width: 120px`)

| 상태 | 버튼 문구 | 활성 / ARIA |
| --- | --- | --- |
| `ready`, 선택 `0`개 | `선택한 작품 추가` | `disabled` |
| `ready`, 선택 `1`개 이상 | `작품 {count}개 추가` | 활성 (`selectedRedownload > 0`이면 `aria-describedby="listing-redownload-notice"`) |
| `submitting` (추가 응답 대기 중) | `추가 중...` + `12px` `.spinner` | `aria-disabled="true"`, `aria-busy="true"` (초점 유지, 중복 클릭 무시) |

---

## 5. 상태별 화면

모달 본문은 아래 아홉 가지 상태 중 하나를 표시한다. `loading`, `hold_clearance`, `hold_network`, `hold_rate_limit`, `empty`, `error` 상태에서는 고정 도구 줄과 바닥글 추가 버튼을 숨긴다.

### 상태 요약표

| 상태 | 본문 표시 | 바닥글 동작 | 닫기(`×`·`Escape`·배경) |
| --- | --- | --- | --- |
| **1. 읽는 중** (`loading`) | 가운데 정렬 `.spinner` + `목록을 불러오는 중...` (`aria-busy="true"`) | `닫기` *(또는 `이 목록 건너뛰기`)*, 다건 시 왼쪽 `남은 목록 모두 닫기` | 즉시 닫힘(목록 요청 취소, 늦은 응답 무시 — 계약 14) |
| **2. 보안 인증 보류** (`hold_clearance`) | 가운데 정렬 보류 안내 상자(아래 5종 상세) + `인증 창 열기` 등 버튼 + 필요 시 오류 `.callout` | 위와 같음 | 즉시 닫힘(목록 요청 취소 — 계약 14) |
| **3. 연결 보류** (`hold_network`) | 가운데 정렬 경고 상자(끊어진 연결 아이콘 + `서버에 연결할 수 없음` + 안내 문구, 수동 버튼 없음) | 위와 같음 | 즉시 닫힘(목록 요청 취소 — 계약 14) |
| **4. 요청 제한 대기** (`hold_rate_limit`, #46) | 가운데 정렬 경고 상자(시계 아이콘 + `서버 요청 제한으로 대기 중` + 남은 시간 안내 문구, 수동 버튼 없음) | 위와 같음 | 즉시 닫힘(목록 요청 취소 — #46 계약 8) |
| **5. 결과 없음** (`empty`) | 가운데 정렬 중립 안내(`표시할 작품이 없습니다` + `이 목록에 해당하는 작품이 없거나, 범위를 벗어난 페이지일 수 있습니다.`) | 위와 같음 | 즉시 닫힘 |
| **6. 사이트 구조 바뀜** (`error`, `site_layout_changed`) | 표준 `.callout`(`role="alert"`, `목록에서 작품 정보를 읽을 수 없습니다. 사이트 구조가 바뀌었을 수 있습니다.` + `{code} · {message}`) + 보조 안내 + **`다시 시도`** 버튼 | 위와 같음 | 즉시 닫힘 |
| **7. 그 밖의 실패** (`error`) | 표준 `.callout`(`role="alert"`, 아래 `listingLoadErrorText` 매핑 + 선택 `문제 경로:` + 영문 상세) + **`다시 시도`** 버튼 | 위와 같음 | 즉시 닫힘 |
| **8. 추가하는 중** (`submitting`) | 도구 줄 비활성 + 후보 목록(체크 상태 유지, 체크박스 `disabled`) | 닫기·건너뛰기·모두 닫기 `disabled`, 추가 버튼 `추가 중...` (`aria-disabled="true"`) | 무시(응답 끝날 때까지 대기) |
| **9. 추가 실패** (`ready` + `addFailure`) | 도구 줄 + 후보 목록(사용자 선택 100% 유지 — 계약 12) | 버튼 행 바로 위에 닫기(`×`) 있는 `.callout`(`role="alert"`) + 닫기/건너뛰기 + `작품 {count}개 추가` 활성 | 즉시 닫힘 |

### 2) 보안 인증 보류 (`hold_clearance`) 세부 상태와 인증 창 열기 (계약 13)

목록을 읽는 중 `EngineSnapshot.hold?.kind === 'clearanceRequired'`를 만나면, 메인 대기열에 활성 작업이 0건이어서 메인 창의 보류 배너가 숨겨져 있더라도 **선택 창 안에서 바로 보안 인증 이유를 보여 주고 인증 창을 열 수 있다.** 보류가 풀리면 엔진이 저절로 이어서 목록을 읽으며, 화면은 자동으로 `loading` → `ready`로 넘어간다.

가운데 정렬 보류 안내 상자(`.listing-hold-box`, `max-width: 440px`, `margin: auto`, `--radius-md`, `padding: 20px`, `border: 1px solid ...`)에 아래 다섯 가지 조합을 표시한다. 색·아이콘·버튼은 [main-window.md 3-2절](./main-window.md#3-2-대기열-보류-배너와-보류-중인-작업-표시-issue-8)과 [clearance.md](./clearance.md)를 그대로 맞춘다.

| `hold.rejected` · `ClearanceStatus.state` | 톤 · 아이콘 | 제목 | 본문 안내 (`--text-secondary`) | 동작 버튼 (`compactPrimaryButton`) |
| --- | --- | --- | --- | --- |
| `rejected: false` + 창 미열림 (`idle`·`required`·`ready`) | 경고 (`--status-warn-*`), 느낌표 삼각형 | `보안 인증 필요` | `사이트에서 보안 인증을 요청해 목록을 불러오지 못하고 있습니다. 인증을 마치면 자동으로 이어서 불러옵니다.` | `인증 창 열기` |
| `rejected: false \| true` + **`verifying`** | 활성 (`--status-active-*`), 외부 창 아이콘 | `보안 인증 진행 중` | `열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 목록을 자동으로 이어서 불러옵니다.` | `인증 창 앞으로 가져오기` |
| `rejected: false \| true` + **`checking`** | 활성 (`--status-active-*`), `.spinner` | `보안 인증 확인 중` | `보안 인증 결과를 확인하는 중입니다. 통과하면 목록을 자동으로 이어서 불러옵니다.` | `확인 중...` (`aria-disabled="true"`, `aria-busy="true"`) |
| `rejected: false` + **`failed`** | 실패 (`--status-failed-*`), `×` 원 아이콘 | `보안 인증 실패` | `보안 인증을 확인하지 못했습니다. 인증 창을 다시 열어 주세요.` + 아래에 `ClearanceStatus.error` 표준 `.callout`(`clearanceCheckErrorText` + 영문 `{code} · {message}`, `role="alert"` 생략 — 공유 `role="status"`로 1회 낭독) | `인증 창 다시 열기` |
| **`rejected: true`** + 창 미열림 (`idle`·`required`·`failed`·`ready`) | 실패 (`--status-failed-*`), `×` 원 아이콘 | `보안 인증 다시 필요` | `보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 목록을 자동으로 이어서 불러옵니다.` | `인증 창 다시 열기` |

- **모달 안 `failed` 상세 직접 표시 이유:** 모달이 열린 동안 메인 창은 `inert`여서 사용자가 헤더의 `보안 인증 실패` 배지 팝오버를 열 수 없다. 따라서 선택 창 안 보류 상자에 `clearanceCheckErrorText` `.callout`을 직접 보여 주어 원인을 놓치지 않게 한다.
- **`open_clearance_window` 대기 및 거부 처리:** 버튼을 눌러 응답을 기다리는 동안 `창 여는 중...` + `.spinner`(`aria-disabled="true"`, `aria-busy="true"`)을 표시한다. 호출이 거부되면 모달 뒤 팝오버를 열지 않고, 선택 창 보류 상자 안 동작 버튼 아래에 표준 `.callout`(`id="listing-clearance-open-error"`, `role="alert"`, [clearance.md 6절](./clearance.md#인증-창-열기open_clearance_window-거부-전용-오류-문구-clearanceopenerrortext) `clearanceOpenErrorText` 재사용)을 표시하고 초점은 동작 버튼에 유지한다.

### 3) 연결 보류 (`hold_network`)

목록을 읽는 중 `EngineSnapshot.hold?.kind === 'networkBlocked'`를 만나면 가운데 정렬 경고 상자(`.listing-hold-box`, `--status-warn-bg`, `1px solid var(--status-warn-border)`)에 끊어진 연결 아이콘(`--status-warn-text`), 제목 `서버에 연결할 수 없음`, 본문 `서버 연결이 계속 실패해 목록을 불러오지 못하고 있습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어서 불러옵니다.`를 표시한다. [main-window.md 3-2절](./main-window.md#3-2-대기열-보류-배너와-보류-중인-작업-표시-issue-8)과 마찬가지로 수동 재확인 버튼, 프록시 설정 변경 안내, 차단 원인 단정, 재확인 간격 표기는 넣지 않는다. 연결이 회복되어 보류가 풀리면 저절로 이어서 읽는다.

### 4) 요청 제한 대기 (`hold_rate_limit`, Issue #46)

목록을 읽는 중(`loading`) 서버 요청 제한으로 기다리게 되면, 메인 대기열이 비어 있어도 선택 창 본문에 가운데 정렬 경고 상자(`.listing-hold-box`, `--status-warn-bg`, `1px solid var(--status-warn-border)`)로 이유와 남은 시간을 표시한다.

- **모양과 문구:** 시계 아이콘(`14 × 14px`, `--status-warn-text`, `aria-hidden="true"`), 제목 **`서버 요청 제한으로 대기 중`**(`hold.rateLimit.title` 재사용), 본문(`--text-secondary`):
  - 남은 시간 `> 0`: `약 {remaining} 후 목록을 자동으로 이어서 불러옵니다.` (`listing.hold.rateLimit.body`)
  - `0초` 도달 후 아직 이어지지 않은 짧은 순간: `곧 목록을 자동으로 이어서 불러옵니다.` (`listing.hold.rateLimit.bodySoon`)
- **동작 버튼 없음:** 바로 다시 시도 버튼을 두지 않는다. 바닥글의 `닫기`·`이 목록 건너뛰기`·`남은 목록 모두 닫기`와 `×`·`Escape`·배경 클릭은 즉시 동작해 대기 중인 목록 요청을 취소한다.
- **최소 대기 시간, 시간 표기, 우선순위:** [main-window.md 3-2절](./main-window.md#요청-제한-대기-배너와-보류-우선순위-issue-46)과 같은 규칙을 따른다.
  - 상자가 아직 보이지 않을 때 남은 시간이 **`3초`를 넘을 때**만 표시를 시작한다(`3초` 이하의 짧은 대기는 기존 `목록을 불러오는 중...` 스피너를 유지). 한 번 표시되었으면 대기가 끝나거나 읽기가 끝날 때까지 유지한다.
  - 남은 시간 표기(`{seconds}초`, `{minutes}분 {seconds}초`/`{minutes}분`, `{hours}시간 {minutes}분`/`{hours}시간`)와 갱신 간격(1시간 미만 `1초`, 1시간 이상 분 변경 시)도 메인 창과 같다.
  - 우선순위는 **`hold_clearance` > `hold_network` > `hold_rate_limit`**이다. 보류와 겹치면 보류 상자를 우선 보여 주고, 보류가 풀린 뒤에도 `3초`를 넘는 요청 제한 대기가 남아 있으면 `hold_rate_limit`로 전환한다.
  - 이미 목록을 다 읽어 작품 선택 화면(`ready`)에 들어온 뒤에는 메인 대기열이나 표지의 요청 제한 때문에 작품 목록을 가리지 않는다.

### 6·7) 목록 읽기 실패 오류 코드 매핑 (`listingLoadErrorText`)

모든 오류는 `EngineError.code`로 매핑하며 영어 `message`를 파싱하지 않는다. 사이트의 챌린지와 연결 실패는 계약 13에 따라 오류가 아니라 보류(`hold_clearance`·`hold_network`)가 되므로, `connection_reset_exhausted`·`challenge_required`·`clearance_rejected`·`clearance_unavailable`처럼 별도 매핑하지 않은 코드나 알 수 없는 미래 `ErrorCode`가 오면 `error.listing.loadUnknown`과 영문 상세(`{code} · {message}`)로 보여 준다.

| `error.code` 또는 상황 | 한국어 문구 |
| --- | --- |
| `site_layout_changed` | `목록에서 작품 정보를 읽을 수 없습니다. 사이트 구조가 바뀌었을 수 있습니다.` *(아래 보조 안내: `일시적인 응답 오류가 아니라면 앱 업데이트가 필요할 수 있습니다.`)* |
| `not_found` | `목록을 찾을 수 없습니다. 삭제되었거나 잘못된 주소일 수 있습니다.` |
| `access_denied` | `사이트에서 접근을 거부했습니다.` *(기존 재사용)* |
| `rate_limited` (`retryAfterSeconds > 0`) *(Issue #46에서 60초 이상 표기 일반화)* | `서버 요청 제한으로 목록을 불러오지 못했습니다. 약 {duration} 후 다시 시도해 주세요.` |
| `rate_limited` (`retryAfterSeconds` 없음 또는 `0`) | `서버 요청 제한으로 목록을 불러오지 못했습니다. 잠시 후 다시 시도해 주세요.` |
| `http_error` (`status` 있음 / 없음) | `서버가 오류로 응답했습니다. (HTTP {status})` / `서버가 오류로 응답했습니다.` *(기존 재사용)* |
| `network_error` | `네트워크 연결 문제나 시간 초과로 서버와 통신하지 못했습니다.` *(기존 재사용)* |
| `unexpected_content` | `서버에서 예상과 다른 형식의 응답을 받았습니다. 손상되었거나 차단된 응답일 수 있습니다.` *(기존 재사용)* |
| `configuration_error` | `앱의 사이트 주소 설정이 올바르지 않아 사이트에 접속할 수 없습니다.` *(기존 재사용)* |
| `internal_error` | `앱 내부 오류로 목록을 불러오지 못했습니다.` |
| 그 밖의 코드 및 알 수 없는 미래 `ErrorCode` (`error.listing.loadUnknown`) | `알 수 없는 오류로 목록을 불러오지 못했습니다.` |
| 프런트엔드 IPC 실패 (`error.ipc.unavailable`) | `다운로더 서비스가 응답하지 않습니다.` *(기존 재사용)* |

### 9) 추가 실패 (`#listing-add-error`)

추가 트랜잭션이 거부되면 창과 사용자 선택 상태를 모두 유지하고(계약 12), 바닥글 버튼 행 바로 위에 닫기(`×`, `aria-label="오류 닫기"`)가 있는 표준 `.callout`(`id="listing-add-error"`, `role="alert"`)을 표시한다.

- `storage_error` → `선택한 작품을 추가하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.`
- 알 수 없는 미래 `ErrorCode` → `알 수 없는 오류로 선택한 작품을 추가하지 못했습니다.`
- 프런트엔드 IPC 실패 → `다운로더 서비스가 응답하지 않습니다.` (`error.ipc.unavailable`)
- 해제 시점: `×` 클릭(초점을 추가 버튼으로 복귀), 다시 추가 실행, 또는 선택 변경 시.

---

## 6. 여러 **Listing** 제출 차례와 #12 확인 창과의 순서

### 제출 처리 순서 (계약 16)

한 번의 제출에 새 작품, 중복, 이미 받은 작품(#12), 여러 **Listing**이 섞여 있을 때 아래 순서를 따른다. 모달을 두 겹으로 띄우지 않는다.

1. **즉시 반영:** `submit_text` 응답의 새 작품(`added`)은 기다리지 않고 바로 메인 대기열에 추가하고, 현재 탭·검색에 1건 이상 보이면 `scrollTop = 0`으로 올린다. 활성 중복(`duplicates`)은 즉시 집계한다.
2. **설정 대화상자가 열려 있었다면:** 기존 #12와 동일하게 중복 확인·목록 선택 흐름을 보류해 두었다가 설정 대화상자가 닫히는 즉시 이어서 연다.
3. **1단계 — #12 중복 확인 창 먼저 (`alreadyDownloaded.length > 0`일 때):** [redownload.md 1절](./redownload.md#1-중복-확인-대화상자)의 중복 확인 창을 먼저 열어 `건너뛰기` 또는 `다시 받기`/`모두 다시 받기`를 마친다. 같은 제출에 `listings`가 함께 있으면 #12 창이 닫힐 때 메인 창 요약을 띄우지 않고, 메인 창 `inert`와 배경 알림 보류(`pauseNews`)를 유지한 채 바로 첫 번째 목록 선택 창으로 넘어간다.
4. **2단계 — **Listing** 선택 창 차례로 열기 (`listings.length >= 1`):** `submit_text`가 돌려준 `listings` 순서대로 한 번에 하나씩 연다.

### 차례 표시와 남은 목록 그만두기

- **차례 표시:**
  - `listings.length === 1`: 머리글 제목 `목록 선택`.
  - `listings.length >= 2`: 머리글 제목 **`목록 선택 ({current} / {total})`** (예: `목록 선택 (2 / 3)`). 머리글 둘째 줄에 `{종류} · {URL}`을 함께 보여 주어 어느 목록 차례인지 바로 알 수 있다.
- **다음 목록으로 넘어가기:**
  - 현재 목록에서 작품을 추가하면 즉시 메인 대기열 스냅샷에 반영하고, 뒤에 목록이 남아 있으면 모달을 닫지 않고 곧바로 다음 목록(`current + 1 / total`)을 `loading` 상태로 연다(선택·스크롤·오류 초기화).
- **건너뛰기 vs 한꺼번에 그만두기:**
  - **뒤에 남은 목록이 있을 때 (`current < total`):**
    - 바닥글 오른쪽 보조 버튼은 **`이 목록 건너뛰기`**, 바닥글 왼쪽 보조 버튼은 **`남은 목록 모두 닫기`**로 표시한다.
    - **`×` · `이 목록 건너뛰기` · `Escape` · 배경 클릭:** 현재 목록 1개만 건너뛰고(읽는 중·보류 중이면 요청 취소) 바로 다음 목록으로 넘어간다. 실수로 `Escape`나 바깥을 눌러 남은 목록 전체를 잃지 않게 보호한다.
    - **`남은 목록 모두 닫기`:** 현재 목록(요청 중이면 취소)과 뒤에 남은 모든 목록을 한꺼번에 건너뛰고 모달을 닫는다. 앞선 목록에서 이미 추가한 **Download Job**은 그대로 유지된다.
  - **단일 목록이거나 마지막 목록일 때 (`current === total`):**
    - `남은 목록 모두 닫기`를 표시하지 않고, 바닥글 오른쪽 보조 버튼을 **`닫기`**로 표시한다. `×` · `닫기` · `Escape` · 배경 클릭 모두 모달을 닫고 제출을 마친다.

---

## 7. 닫기·추가 뒤 결과 문구와 입력란 비우기

기존 [url-intake.md](./url-intake.md)의 `목록 URL N개는 아직 지원하지 않습니다.` 문구 4종을 모두 없애고, 제출의 모든 단계(초기 새 작품, #12 중복 확인, #16 목록 선택 1~N개)가 끝난 뒤 **단 하나의 통합 결과 문구**를 `#article-url-summary`에 표시하고 공유 `role="status"`로 1회 읽는다.

### 단순한 3개 합산 규칙 (경우의 수 폭발 방지)

제출 전체의 결과를 아래 세 건수와 목록 포함 여부 하나로 합산한다.

- **`added`** = 초기 제출 새 작품 + #12 `다시 받기`로 추가한 작품 + 모든 목록에서 추가한 작품(새 작품과 목록 안 `다시 받기` 모두 포함)
- **`activeDup`** = 초기 제출 활성 중복 + #12 고르는 사이 활성 중복 + 목록 선택 창이 열린 사이 대기열에 들어가 추가되지 않은 작품(계약 11)
- **`completedSkipped`** = #12에서 `건너뛰기`한 이미 받은 작품 + 목록 선택 창이 열린 사이 완료되어 사용자가 완료 배지를 보지 못해 다시 받지 않은 작품(계약 11)
- **`skipped`** = `activeDup + completedSkipped`
- **`hadListings`** = 제출에 **Listing** URL이 1개 이상 있었는지

| 조건 (`added`, `activeDup`, `completedSkipped`, `hadListings`) | 최종 한국어 문구 | 톤 | 대표 상황 |
| --- | --- | --- | --- |
| **`added > 0`, `skipped = 0`** *(목록 여부 무관)* | `작품 {added}건을 추가했습니다.` | Done (`--status-done-*`) | 새 작품만, #12 다시 받기만, 목록에서 추가만, 또는 새 작품·다시 받기·목록 추가가 섞임 |
| **`added > 0`, `skipped > 0`** *(목록 여부 무관)* | `작품 {added}건을 추가했습니다. 중복 {skipped}건은 건너뛰었습니다.` | Done (`--status-done-*`) | 추가 1건 이상 + 활성 중복이나 이미 받은 작품 건너뜀(계약 11 포함)이 섞임 |
| **`added = 0`, `activeDup > 0`, `completedSkipped = 0`** *(목록 여부 무관)* | `이미 대기·진행·일시정지 중인 작품 {activeDup}건은 중복으로 건너뛰었습니다.` | Neutral (`--status-queued-*`) | 활성 중복만 건너뜀 (목록에서 고른 작품이 모두 그사이 대기열에 들어간 경우 포함) |
| **`added = 0`, `activeDup = 0`, `completedSkipped > 0`** *(목록 여부 무관)* | `이미 받은 작품 {completedSkipped}건은 건너뛰었습니다.` | Neutral (`--status-queued-*`) | 이미 받은 작품만 건너뜀 (#12 건너뛰기, 또는 목록에서 고른 작품이 모두 그사이 완료되어 완료 배지를 보지 못한 경우 포함) |
| **`added = 0`, `activeDup > 0`, `completedSkipped > 0`** *(목록 여부 무관)* | `중복 {skipped}건은 건너뛰었습니다.` | Neutral (`--status-queued-*`) | 추가 0건 + 활성 중복과 이미 받은 작품 건너뜀이 함께 발생 |
| **`added = 0`, `skipped = 0`, `hadListings = true`** | `목록에서 추가한 작품이 없습니다.` | Neutral (`--status-queued-*`) | 목록만 제출해 창을 열었으나 추가 없이 닫음(빈 목록·오류·건너뛰기 포함) |
| **`added = 0`, `skipped = 0`, `hadListings = false`** | `추가할 수 있는 작품이나 목록 URL을 찾지 못했습니다.` | Warning (`--status-warn-*`) | 제출 텍스트에 인식할 수 있는 작품·목록 URL이 하나도 없음 |

### 입력란 비우기와 대기열 스크롤

- **`#article-url-input`에서 제출한 경우:**
  - `submit_text` 응답에서 인식된 항목이 1개 이상(`added + duplicates + alreadyDownloaded + listings > 0`)이면 **응답 직후 입력란을 `""`로 비우고 1줄로 줄인다.** (이제 **Listing** URL도 정식 지원하므로, 기존처럼 미지원 목록 때문에 입력란을 남겨 두지 않는다.)
  - 인식된 항목이 0개(`0, 0, 0, 0`)이거나 `submit_text`가 거부된 경우에만 입력란 글자를 그대로 유지한다.
- **창 드래그 앤 드롭 제출:** 기존과 동일하게 `#article-url-input`의 초안을 건드리지 않는다.
- **대기열 스크롤:** 새 작품 추가 또는 목록에서 추가한 작업 중 1건 이상이 현재 탭·검색에 보일 때만 메인 대기열을 `scrollTop = 0`으로 올린다([queue.md 2절](./queue.md#다른-탭을-보거나-검색하는-중에-새-작업을-추가했을-때)).

---

## 8. 접근성 (WCAG 2.1 AA), 키보드, 초점, 고대비, 모션

### 시맨틱 구조와 메인 창 잠금

- `Dialog` 공통 규칙을 그대로 따른다: `role="dialog"`, `aria-modal="true"`, `aria-labelledby="listing-dialog-title"`, `aria-describedby="listing-dialog-source"`, `tabIndex={-1}`.
- 모달이 열린 동안 메인 창(`.app-shell`)에 `inert`와 `aria-hidden="true"`를 설정하고, `Ctrl+L`과 창 드래그 앤 드롭(`dropEffect = "none"`)을 차단하며, 보안 인증 팝오버를 즉시 닫는다.

### 상태별 처음 초점의 위치

| 모달 상태 | 처음 초점 위치 | 이유 |
| --- | --- | --- |
| **`loading`** *(열기 직후 및 다음 목록 전환 직후)* | 모달 컨테이너 (`role="dialog"`, `tabIndex={-1}`) | 실수 `Enter`/`Space`로 로딩 중인 모달을 닫지 않고 모달 제목과 로딩 안내를 읽게 한다. |
| **`ready`** *(선택 가능한 작품 1개 이상)* | **첫 번째 선택 가능한 작품의 체크박스** | 열리자마자 `Space`로 고르고 화살표로 훑어 내려갈 수 있으며, `Tab` 한 번으로 목록을 지나 바닥글로 이동한다. 추가 버튼에 두어 실수 `Enter`로 대량 추가하는 일을 막는다. |
| **`ready`** *(모든 작품이 이미 대기열에 있어 선택 불가)* | 바닥글 **`닫기`** *(또는 **`이 목록 건너뛰기`**)* | 활성 체크박스가 없으므로 바로 닫거나 다음 목록으로 넘길 수 있게 한다. |
| **`hold_clearance`** | 본문 보안 인증 동작 버튼 (`인증 창 열기` 등) | 바로 `Enter`로 인증 창을 열거나 앞으로 가져올 수 있다. |
| **`hold_network`** | 모달 컨테이너 (`role="dialog"`, `tabIndex={-1}`) | 본문에 동작 버튼이 없으며, 실수 `Enter`로 닫히지 않게 한다. |
| **`hold_rate_limit`** *(#46)* | 모달 컨테이너 (`role="dialog"`, `tabIndex={-1}`) | 본문에 동작 버튼이 없으며, 실수 `Enter`로 닫히지 않게 한다. 남은 시간이 줄어들 때 초점을 다시 옮기지 않는다. |
| **`empty`** | 바닥글 **`닫기`** *(또는 **`이 목록 건너뛰기`**)* | 추가할 작품이 없으므로 바로 닫거나 다음 목록으로 넘긴다. |
| **`error`** *(`site_layout_changed` 포함)* | 본문 **`다시 시도`** 버튼 | 오류를 들은 뒤 바로 재시도할 수 있다. |
| **`submitting` / 추가 실패** | 바닥글 추가 버튼 유지 (`aria-disabled="true"`) | 대기 중 초점 유실을 막고, 실패 시 바로 재시도할 수 있다. 오류 `×` 클릭 시에도 추가 버튼으로 복귀. |
| **모달 완전 닫힘** | 메인 창 `#article-url-input` | `inert` 해제 후 다음 URL을 바로 입력할 수 있게 한다. |

### 키보드 조작 (`Space` 선택 포함)과 `Tab` 초점 가두기

모든 `Enter`·`Space`·`Escape` 핸들러에 한국어 IME 가드(`isComposing`: `event.isComposing || event.key === 'Process' || event.keyCode === 229`)와 연타 방지(`useRepeatGuard`)를 적용한다.

- **작품 목록 roving `tabIndex`:** 작품 40개를 지날 때 `Tab`을 최대 40번 누르지 않도록, 작품 목록 전체를 **`Tab` 정류장 1개**로 묶는다. 현재 활성 작품 체크박스 1개만 `tabIndex={0}`이고 나머지 체크박스는 `tabIndex={-1}`이다(`Dialog`의 초점 가두기 `:is(button, input):enabled:not([tabindex="-1"])`가 자동으로 활성 체크박스 1개만 포함한다). 화살표·`Home`·`End`나 포인터로 다른 선택 가능한 작품으로 옮기면 그 작품이 활성 정류장이 되며, `Tab`으로 목록을 벗어났다가 다시 돌아오면 **마지막에 있던 작품**에 초점이 간다(그사이 그 작품이 대기열에 들어가 `disabled`가 되었으면 가장 가까운 다음·이전 선택 가능한 작품으로 옮긴다).

| 키 | 위치 | 동작 |
| --- | --- | --- |
| **`Space`** | 작품 체크박스 | 해당 작품을 즉시 선택·해제한다(네이티브 체크박스 동작). |
| **`Enter`** | 작품 체크박스 | 아무 동작도 하지 않는다(체크 전환 의도로 `Enter`를 눌렀을 때 의도치 않게 추가되는 일을 막는다). |
| **`ArrowDown` / `ArrowUp`** | 작품 체크박스 | 다음·이전 선택 가능한 작품 체크박스로 초점과 활성 정류장(`tabIndex={0}`)을 옮기고 보이게 스크롤한다(끝에서는 이동하지 않음; 이미 대기열에 있는 `disabled` 항목은 건너뜀). |
| **`Home` / `End`** | 작품 체크박스 | 첫 번째·마지막 선택 가능한 작품 체크박스로 초점과 활성 정류장(`tabIndex={0}`)을 옮긴다. |
| **`Tab` / `Shift+Tab`** | 모달 안 어디서나 | 모달 안 활성 정류장 사이를 순환한다(`×` → `새 작품 모두 선택` → `모두 해제` → **작품 목록의 활성 체크박스 1개** → 추가 오류 `×` → `남은 목록 모두 닫기` → `닫기`/`이 목록 건너뛰기` → `작품 {count}개 추가`). |
| **`Escape`** | 모달 안 어디서나 | `submitting` 중에는 무시. 남은 목록이 있으면 `이 목록 건너뛰기`, 단일·마지막 목록이면 모달 닫기. |

### 스크린 리더와 단일 공유 알림 영역 조율

앱 전체의 단일 숨김 polite 영역(`<div role="status" aria-live="polite" aria-atomic="true" class="sr-only">`) 하나만 유지하며, 모달 안에 별도의 `role="status"`를 두지 않는다.

- **모달이 열린 동안:** `clearance.pauseNews()`·`downloader.pauseJobNews()`로 메인 창 진행률 틱을 버리고 완료·실패·보류 전환을 지연 큐에 모은다.
- **모달 안에서 바로 알리는 변화 (공유 `role="status"` 1회 발화):**
  - 목록 불러오기 완료(`ready`) → `목록을 불러왔습니다. 작품 {total}개 중 {selected}개가 선택되었습니다.`
  - 결과 없음(`empty`) → `표시할 작품이 없습니다.`
  - 일괄 선택·해제(`새 작품 모두 선택`, `모두 해제`) → `작품 {total}개 중 {selected}개 선택됨.` *(개별 체크박스 전환은 네이티브 체크박스 상태 낭독에 맡겨 중복하지 않는다.)*
  - 여러 목록에서 다음 목록으로 이동:
    - 앞선 목록 추가 후 이동 → `작품 {added}건을 추가했습니다. 다음 목록을 불러오는 중입니다. ({current} / {total})`
    - 앞선 목록 건너뛰기 후 이동 → `다음 목록을 불러오는 중입니다. ({current} / {total})`
  - 모달 안 보류 · 요청 제한 대기 발생·해제 → `sr.listingHoldClearance`, `sr.listingHoldClearanceRejected`, `sr.listingHoldNetwork`, `sr.listingHoldRateLimit`, `sr.listingHoldCleared`.
    - 요청 제한 대기 상자 본체와 남은 시간 문단에는 `aria-live`를 붙이지 않는다. 상자가 새로 나타날 때(`3초` 초과) 시작 시점의 남은 시간과 함께 `sr.listingHoldRateLimit`을 1회만 읽고, 남은 시간이 줄거나 `곧 ...`으로 바뀌거나 대기가 늘어나도 다시 읽지 않는다.
    - 대기가 끝나고 아직 목록을 읽는 중이면 기존 `sr.listingHoldCleared`(`목록을 이어서 불러오는 중입니다.`)를 1회 읽는다. 대기가 끝남과 동시에 읽기가 완료·실패하면 결과 알림(`sr.listingLoaded`·`sr.listingEmpty`·`role="alert"`)이 대신 알리고, 사용자가 창을 닫거나 건너뛴 경우에는 읽지 않는다.
    - `hold_clearance`·`hold_network`와 겹칠 때는 화면에 실제로 보이는 상자 전환만 알린다(`hold_rate_limit` → 보류는 새 보류 알림만, 보류 → `hold_rate_limit`는 `sr.listingHoldRateLimit`만 1회, 보류 중 가려진 요청 제한 변화는 읽지 않음).
  - 모달 안 보안 인증 확인 실패(`ClearanceStatus.state === 'failed'`) → 기존 `sr.clearanceFailed` (`보안 인증 확인 실패: {message}`).
- **`role="alert"` 전용 대상(공유 `role="status"`와 중복 금지):** 목록 읽기 실패(`.callout`, `site_layout_changed` 포함), 선택 창 안 `open_clearance_window` 거부 오류(`.callout`), 작품 추가 실패(`.callout`).
- **모달이 완전히 닫힐 때:** **최종 통합 제출 요약 문구 → 지연된 보안 인증 알림 → 지연된 보류 알림 → 지연된 작업 알림** 순으로 `' '`로 이어 한 번에 읽고 `3초` 진행률 정숙 구간(`QUIET_WINDOW`)을 시작한다.

### 고대비(`forced-colors`), 모션 감소, 색 토큰

- **새 CSS 색 토큰 없음:** 기존 디자인 토큰(`main-window.md`, `settings.md`, `clearance.md`)만 재사용한다.
- **Windows 고대비 (`@media (forced-colors: active)`):**
  - `.dialog`(`2px solid CanvasText`), `.pill`(`1px solid ButtonText`), `.job-cover`(`border-color: CanvasText; background: Canvas;`, 대체 그림 `GrayText`, `img { opacity: 1; }`), `.callout`(`border-left: 3px solid ButtonText`)는 기존 규칙을 그대로 따른다.
  - 체크박스는 네이티브 `<input type="checkbox">`이므로 기존 `input:not([type='checkbox'], [type='radio'])` 규칙에 따라 시스템 고대비 표시를 유지한다.
  - 다시 받기 안내 줄(`.listing-redownload-notice`)과 보류 안내 상자(`.listing-hold-box`)는 `border: 1px solid CanvasText; background: Canvas; color: CanvasText;`를 적용한다.
- **모션 감소 (`@media (prefers-reduced-motion: reduce)`):** 모달 열림·닫힘(`--duration-fast: 0ms`), 표지 전환(`--duration-fast: 0ms`), `.spinner` 회전 정지(`animation: none`)가 모두 기존 규칙대로 적용된다.

---

## 9. 문구 표 (확정(#16, 2026-12-30))

> **상태: 확정(#16, 2026-12-30).** `src/text.ts`에 반영했다.

### 새로 추가하는 문구

| 키 | 한국어 문구 | 쓰는 곳 |
| --- | --- | --- |
| `listing.title` | `목록 선택` | 목록 선택 모달 제목(단일 목록) |
| `listing.titleProgress` | `목록 선택 ({current} / {total})` | 목록 선택 모달 제목(여러 목록 중 `{current}`번째) |
| `listing.closeAria` | `닫기` | 모달 `×` 버튼 `aria-label`·`title` |
| `listing.kind.artist` | `작가` | 머리글 출처 종류 (`artist`) |
| `listing.kind.tag` | `태그` | 머리글 출처 종류 (`tag`) |
| `listing.kind.parody` | `원작` | 머리글 출처 종류 (`parody`) |
| `listing.kind.group` | `그룹` | 머리글 출처 종류 (`group`) |
| `listing.kind.character` | `캐릭터` | 머리글 출처 종류 (`character`) |
| `listing.kind.category` | `분류` | 머리글 출처 종류 (`category`) |
| `listing.kind.search` | `검색` | 머리글 출처 종류 (`search`) |
| `listing.kind.rank` | `순위` | 머리글 출처 종류 (`rank`) |
| `listing.kind.home` | `홈` | 머리글 출처 종류 (`home`) |
| `listing.listAriaLabel` | `목록의 작품` | 후보 `<ul role="list">` `aria-label` |
| `listing.loading` | `목록을 불러오는 중...` | 목록 읽기 대기 본문 |
| `listing.selectionSummary` | `작품 {total}개 중 {selected}개 선택` | 도구 줄 선택 건수(다시 받기 없음) |
| `listing.selectionSummaryWithRedownload` | `작품 {total}개 중 {selected}개 선택 (다시 받기 {redownload}개)` | 도구 줄 선택 건수(다시 받기 1개 이상 포함) |
| `listing.selectNew` | `새 작품 모두 선택` | 도구 줄 일괄 선택 버튼 |
| `listing.selectNewTooltip` | `이미 받은 작품과 이미 다운로드 작업에 있는 작품은 제외하고 새 작품만 모두 선택합니다.` | `새 작품 모두 선택` `title` 툴팁 |
| `listing.deselectAll` | `모두 해제` | 도구 줄 일괄 해제 버튼 |
| `listing.deselectAllTooltip` | `선택한 작품을 모두 해제합니다.` | `모두 해제` `title` 툴팁 |
| `listing.badge.completed` | `이미 받은 작품` | **Completed History**에 있는 후보 배지 |
| `listing.badge.completedTooltip` | `이미 받은 작품입니다. 선택하면 지금 설정으로 다시 받아 기존 파일과 바꿉니다.` | `이미 받은 작품` 배지 `title` 툴팁 |
| `listing.badge.inQueue` | `다운로드 작업에 있음` | 이미 미완료 **Download Job**이 있는 후보 배지 |
| `listing.badge.inQueueTooltip` | `이미 다운로드 작업에 있어 선택할 수 없습니다.` | `다운로드 작업에 있음` 배지 `title` 툴팁 |
| `listing.redownloadNotice` | `이미 받은 작품 {count}개를 지금 설정으로 다시 받습니다. 새 파일을 모두 받아 확인한 뒤 같은 위치의 기존 파일과 바꾸며, 실패하거나 취소해도 기존 파일은 그대로 남습니다.` | 다시 받기 작품이 1개 이상 선택됐을 때 바닥글 경고 안내 줄 |
| `listing.addEmpty` | `선택한 작품 추가` | 선택 `0`개일 때 비활성 추가 버튼 |
| `listing.addCount` | `작품 {count}개 추가` | 선택 `1`개 이상일 때 주요 추가 버튼 |
| `listing.adding` | `추가 중...` | 선택한 작품 추가 응답 대기 중 버튼 |
| `listing.close` | `닫기` | 바닥글 닫기 버튼(단일·마지막 목록) |
| `listing.skipCurrent` | `이 목록 건너뛰기` | 바닥글 보조 버튼(남은 목록이 있을 때) |
| `listing.closeAll` | `남은 목록 모두 닫기` | 바닥글 왼쪽 버튼(남은 목록이 있을 때) |
| `listing.retry` | `다시 시도` | 목록 읽기 실패 시 재시도 버튼 |
| `listing.empty.title` | `표시할 작품이 없습니다` | 결과 없는 목록 제목 |
| `listing.empty.body` | `이 목록에 해당하는 작품이 없거나, 범위를 벗어난 페이지일 수 있습니다.` | 결과 없는 목록 안내 본문 |
| `listing.error.layoutHint` | `일시적인 응답 오류가 아니라면 앱 업데이트가 필요할 수 있습니다.` | `site_layout_changed` 오류 아래 보조 안내 |
| `listing.hold.clearance.body` | `사이트에서 보안 인증을 요청해 목록을 불러오지 못하고 있습니다. 인증을 마치면 자동으로 이어서 불러옵니다.` | 모달 안 보안 인증 보류(`rejected: false`, 창 미열림) 본문 |
| `listing.hold.clearanceVerifying.body` | `열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 목록을 자동으로 이어서 불러옵니다.` | 모달 안 보안 인증 보류(`verifying`) 본문 |
| `listing.hold.clearanceChecking.body` | `보안 인증 결과를 확인하는 중입니다. 통과하면 목록을 자동으로 이어서 불러옵니다.` | 모달 안 보안 인증 보류(`checking`) 본문 |
| `listing.hold.clearanceFailed.body` | `보안 인증을 확인하지 못했습니다. 인증 창을 다시 열어 주세요.` | 모달 안 보안 인증 보류(`failed`) 본문 |
| `listing.hold.clearanceRejected.body` | `보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 목록을 자동으로 이어서 불러옵니다.` | 모달 안 보안 인증 보류(`rejected: true`) 본문 |
| `listing.hold.network.body` | `서버 연결이 계속 실패해 목록을 불러오지 못하고 있습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어서 불러옵니다.` | 모달 안 연결 보류(`networkBlocked`) 본문 |
| `listing.hold.rateLimit.body` *(#46)* | `약 {remaining} 후 목록을 자동으로 이어서 불러옵니다.` | 모달 안 요청 제한 대기(`hold_rate_limit`, 남은 시간 `> 0`) 본문 |
| `listing.hold.rateLimit.bodySoon` *(#46)* | `곧 목록을 자동으로 이어서 불러옵니다.` | 모달 안 요청 제한 대기(`hold_rate_limit`, `0초` 도달 후 아직 이어지지 않은 짧은 순간) 본문 |
| `intake.summary.listingNoneAdded` | `목록에서 추가한 작품이 없습니다.` | 목록을 열었으나 추가·중복 건너뜀 모두 0건일 때 최종 제출 요약 |
| `error.listing.siteLayoutChanged` | `목록에서 작품 정보를 읽을 수 없습니다. 사이트 구조가 바뀌었을 수 있습니다.` | 목록 읽기 `site_layout_changed` 오류 |
| `error.listing.notFound` | `목록을 찾을 수 없습니다. 삭제되었거나 잘못된 주소일 수 있습니다.` | 목록 읽기 `not_found` 오류 |
| `error.listing.rateLimited` | `서버 요청 제한으로 목록을 불러오지 못했습니다. 잠시 후 다시 시도해 주세요.` | 목록 읽기 `rate_limited` (`retryAfterSeconds` 없음) |
| `error.listing.rateLimitedRetry` *(#46 갱신)* | `서버 요청 제한으로 목록을 불러오지 못했습니다. 약 {duration} 후 다시 시도해 주세요.` | 목록 읽기 `rate_limited` (`retryAfterSeconds > 0`, [main-window.md 3-2절](./main-window.md#요청-제한-대기-배너와-보류-우선순위-issue-46) 공통 시간 표기) |
| `error.listing.internal` | `앱 내부 오류로 목록을 불러오지 못했습니다.` | 목록 읽기 `internal_error` 오류 |
| `error.listing.loadUnknown` | `알 수 없는 오류로 목록을 불러오지 못했습니다.` | 목록 읽기 미매핑 코드 및 알 수 없는 미래 `ErrorCode` |
| `error.listing.addStorage` | `선택한 작품을 추가하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.` | 목록에서 작품 추가 `storage_error` |
| `error.listing.addUnknown` | `알 수 없는 오류로 선택한 작품을 추가하지 못했습니다.` | 목록에서 작품 추가 알 수 없는 미래 `ErrorCode` |
| `sr.listingLoaded` | `목록을 불러왔습니다. 작품 {total}개 중 {selected}개가 선택되었습니다.` | 목록 읽기 완료 시 공유 `role="status"` |
| `sr.listingEmpty` | `표시할 작품이 없습니다.` | 결과 없는 목록 로드 시 공유 `role="status"` |
| `sr.listingSelectionChanged` | `작품 {total}개 중 {selected}개 선택됨.` | `새 작품 모두 선택`·`모두 해제` 실행 시 공유 `role="status"` |
| `sr.listingAddedAndNext` | `작품 {added}건을 추가했습니다. 다음 목록을 불러오는 중입니다. ({current} / {total})` | 여러 목록에서 추가 후 다음 목록 전환 시 공유 `role="status"` |
| `sr.listingNext` | `다음 목록을 불러오는 중입니다. ({current} / {total})` | 여러 목록에서 건너뛰기 후 다음 목록 전환 시 공유 `role="status"` |
| `sr.listingHoldClearance` | `보안 인증이 필요해 목록 불러오기를 보류했습니다. 인증 창을 열어 주세요.` | 모달 안 보안 인증 보류 진입 시 공유 `role="status"` |
| `sr.listingHoldClearanceRejected` | `보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요.` | 모달 안 보안 인증 재거절 보류 진입 시 공유 `role="status"` |
| `sr.listingHoldNetwork` | `서버 연결이 계속 실패해 목록 불러오기를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요.` | 모달 안 연결 보류 진입 시 공유 `role="status"` |
| `sr.listingHoldRateLimit` *(#46)* | `서버 요청 제한으로 대기 중입니다. 약 {remaining} 후 목록을 자동으로 이어서 불러옵니다.` | 모달 안 요청 제한 대기 상자가 새로 표시될 때 공유 `role="status"` 1회 |
| `sr.listingHoldCleared` | `목록을 이어서 불러오는 중입니다.` | 모달 안 보류 · 요청 제한 대기 해제 후 계속 읽는 중일 때 공유 `role="status"` |

*(기존 키 재사용: `row.replaceBadge` `다시 받기`, `row.languageMissing` `알 수 없음`, `row.languageMissingAria` `언어: 알 수 없음`, `hold.*.title`, `clearance.action.*`, `action.errorDismissAria`, `sr.clearanceFailed`, `error.ipc.unavailable`, `failed.pathLabel`.)*

### 기존 문구 변경 · 제거

| 키 | 구분 | 기존 문구 | 변경 문구 | 이유 |
| --- | --- | --- | --- | --- |
| `input.sectionAriaLabel` | 변경 | `작품 URL 입력` | `작품·목록 URL 입력` | 입력 영역 접근성 이름을 `input.label`과 맞춤 |
| `input.label` | 변경 | `작품 URL` | `작품·목록 URL` | 입력란이 작품 URL과 목록 URL을 모두 받음을 바로 알림 |
| `input.helper` | 변경 | `작품 URL이나 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나, 링크를 창에 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)` | `작품이나 목록 URL, 또는 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나, 링크를 창에 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)` | 목록 URL 지원 반영 |
| `empty.body` | 변경 | `위 입력란에 작품 URL이나 글을 붙여넣고 '다운로드'를 누르거나, 브라우저 링크를 창에 끌어다 놓으면 이미지가 저장됩니다.` | `위 입력란에 작품이나 목록 URL, 또는 글을 붙여넣고 '다운로드'를 누르거나, 브라우저 링크를 창에 끌어다 놓으면 이미지가 저장됩니다.` | 목록 URL 지원 반영 |
| `drop.validBody` | 변경 | `브라우저 링크나 텍스트에서 작품 URL을 자동으로 추출합니다.` | `브라우저 링크나 텍스트에서 작품이나 목록 URL을 자동으로 추출합니다.` | 목록 URL 지원 반영 |
| `intake.summary.none` | 변경 | `추가할 수 있는 작품 URL을 찾지 못했습니다.` | `추가할 수 있는 작품이나 목록 URL을 찾지 못했습니다.` | 목록 URL 지원 반영 |
| `intake.summary.listingsOnly` | **제거** | `목록 URL {listings}개는 아직 지원하지 않습니다.` | *(삭제)* | 목록 선택 창과 `intake.summary.listingNoneAdded`로 대체 |
| `intake.summary.addedAndListings` | **제거** | `작품 {added}건을 추가했습니다. 목록 URL {listings}개는 아직 지원하지 않습니다.` | *(삭제)* | 통합 요약 규칙(7절)으로 대체 |
| `intake.summary.dupAndListings` | **제거** | `중복 {duplicates}건은 건너뛰었습니다. 목록 URL {listings}개는 아직 지원하지 않습니다.` | *(삭제)* | 통합 요약 규칙(7절)으로 대체 |
| `intake.summary.all` | **제거** | `작품 {added}건을 추가했습니다. 중복 {duplicates}건은 건너뛰었고, 목록 URL {listings}개는 아직 지원하지 않습니다.` | *(삭제)* | 통합 요약 규칙(7절)으로 대체 |

---

## 10. 와이어프레임

### 기본 창(`860 × 620`, 모달 `760 × 588`) — 여러 목록 중 `1 / 3`, 다시 받기 1개 선택

```text
+----------------------------------------------------------------------------+
| 목록 선택 (1 / 3)                                                      [X] |
| 작가 · https://hentaipaw.com/artists/1234?page=1                           |
+----------------------------------------------------------------------------+
| 작품 40개 중 16개 선택 (다시 받기 1개)    [ 새 작품 모두 선택 ] [ 모두 해제 ] |
+----------------------------------------------------------------------------+
| [v] [48x68] 봄날의 스케치북 (Korean Title Verbatim)                      |^|
|     [표지 ] [한국어]  #984210                                            | |
|--------------------------------------------------------------------------| |
| [v] [48x68] 夜のスケッチ集 (Japanese Title Verbatim)                     | |
|     [표지 ] [일본어]  #984195  [ 이미 받은 작품 ]  [ 다시 받기 ]         | |
|--------------------------------------------------------------------------| |
| [ ] [48x68] Quiet Harbor Sketches                                        | |
|     [표지 ] [영어]  #984101  [ 이미 받은 작품 ]                          | |
|--------------------------------------------------------------------------| |
| [-] [48x68] Rainy Station Anthology                                      | |
|     [표지 ] [알 수 없음]  #984088  [ 다운로드 작업에 있음 ]              |v|
+----------------------------------------------------------------------------+
| +------------------------------------------------------------------------+ |
| | 이미 받은 작품 1개를 지금 설정으로 다시 받습니다. 새 파일을 모두 받아  | |
| | 확인한 뒤 같은 위치의 기존 파일과 바꾸며, 실패하거나 취소해도 기존     | |
| | 파일은 그대로 남습니다.                                                | |
| +------------------------------------------------------------------------+ |
| [ 남은 목록 모두 닫기 ]           [ 이 목록 건너뛰기 ]  [ 작품 16개 추가 ] |
+----------------------------------------------------------------------------+
```

### 최소 창(`560 × 440`, 모달 `528 × 408`) — 1열 유지, 도구 줄·바닥글 1줄 유지

```text
+--------------------------------------------------------------+
| 목록 선택 (1 / 3)                                        [X] |
| 작가 · https://hentaipaw.com/artists/1234?page=1             |
+--------------------------------------------------------------+
| 작품 40개 중 15개 선택    [ 새 작품 모두 선택 ] [ 모두 해제 ] |
+--------------------------------------------------------------+
| [v] [48x68] 봄날의 스케치북 (긴 제목은 최대 두 줄까지     |^|
|     [표지 ] 표시되고 말줄임됩니다)                        | |
|             [한국어]  #984210                             | |
|-----------------------------------------------------------| |
| [ ] [48x68] Quiet Harbor Sketches                         | |
|     [표지 ] [영어]  #984101  [ 이미 받은 작품 ]           |v|
+--------------------------------------------------------------+
| [ 남은 목록 모두 닫기 ]  [ 이 목록 건너뛰기 ] [ 작품 15개 추가 ] |
+--------------------------------------------------------------+
```

### 상태 변형 — 보안 인증 보류 · 사이트 구조 바뀜 · 결과 없음

```text
+------------------------------------------------------------+
| 목록 선택                                              [X] |
| 검색 · https://hentaipaw.com/articles/search?keyword=...   |
+------------------------------------------------------------+
|                                                            |
|       +--------------------------------------------+       |
|       | (!) 보안 인증 필요                         |       |
|       | 사이트에서 보안 인증을 요청해 목록을       |       |
|       | 불러오지 못하고 있습니다. 인증을 마치면    |       |
|       | 자동으로 이어서 불러옵니다.                |       |
|       |                           [ 인증 창 열기 ] |       |
|       +--------------------------------------------+       |
|                                                            |
+------------------------------------------------------------+
|                                                   [ 닫기 ] |
+------------------------------------------------------------+

+------------------------------------------------------------+
| 목록 선택                                              [X] |
| 태그 · https://hentaipaw.com/tags/99                       |
+------------------------------------------------------------+
| |! 목록에서 작품 정보를 읽을 수 없습니다. 사이트 구조가    |
| |  바뀌었을 수 있습니다.                                   |
| |  site_layout_changed · missing title                     |
|                                                            |
| 일시적인 응답 오류가 아니라면 앱 업데이트가 필요할 수      |
| 있습니다.                                                  |
|                                                            |
|                       [ 다시 시도 ]                        |
+------------------------------------------------------------+
|                                                   [ 닫기 ] |
+------------------------------------------------------------+

+------------------------------------------------------------+
| 목록 선택                                              [X] |
| 검색 · https://hentaipaw.com/articles/search?keyword=...   |
+------------------------------------------------------------+
|                                                            |
|                   표시할 작품이 없습니다                   |
|        이 목록에 해당하는 작품이 없거나, 범위를            |
|                 벗어난 페이지일 수 있습니다.               |
|                                                            |
+------------------------------------------------------------+
|                                                   [ 닫기 ] |
+------------------------------------------------------------+
```

---

## 11. 백엔드 계약 사용 및 구현자 확인 목록

### 백엔드 계약 사용

- **목록 읽기 (`load_listing({ url, requestId })`) · 취소 (`cancel_listing({ requestId })`) (계약 1~6, 13~15):**
  - 화면은 `submit_text`가 돌려준 `listings` 항목의 원본 `url`(쿼리 포함)과 고유 `requestId`로 `load_listing({ url, requestId })`를 호출한다. #13이 인식하는 사이트의 **Listing** 주소만 허용된다.
  - 응답 형식: `{ kind, url, candidates: [{ articleId, title, language, completed, active }], snapshot }`. 한 쪽의 **Listing Candidate**가 사이트 순서대로 작품마다 한 번씩 들어 있으며, `completed`는 **Completed History** 존재 여부, `active`는 미완료 **Download Job** 존재 여부다. `snapshot`은 두 값을 정한 시점의 `EngineSnapshot`이며, 화면은 이를 이벤트와 같은 `revision` 기준으로 작업 목록에 반영한 뒤 배지를 정한다.
  - 응답에는 표지가 있는지 알려 주는 값이 없다. 표지는 작품 번호(`articleId`)만 지정해 #41의 `getStoredCover`·`getCover`로 받으며(화면이 표지 주소를 정하지 못함), 표지를 받지 못하면 정적 대체 그림이 남는다.
  - 읽는 중이나 보류를 기다리는 중 창을 닫거나 다음 목록으로 건너뛰면 `cancel_listing({ requestId })`를 호출해 진행 중인 목록 요청을 취소하고, 늦게 온 응답은 무시한다. 목록 요청이 성공·실패·취소돼도 진행 중인 **Download Job**의 상태와 진행률은 바뀌지 않는다(공유 보류 제외).
- **선택한 작품 추가 (`add_listing_selection({ articles: [{ articleId, redownload }] })`) (계약 10~12):**
  - 사용자가 선택한 작품들을 화면에 나온 순서대로 `articles: [{ articleId, redownload }]`에 담아 전달한다. 선택한 뒤 대기열에 들어가 화면의 선택에서 빠진 작품은 보내지 않으므로, 그사이 그 작업이 끝났더라도 새 작업이 생기지 않는다. 그 작품은 추가를 누른 때의 화면을 기준으로 화면이 세어 중복 건수에 더한다. 응답을 기다리는 동안에는 작업 소식이 먼저 와도 누를 때의 선택을 그대로 보여 준다. 완료 배지가 보인 상태에서 사용자가 직접 다시 선택한 작품은 `redownload: true`로, 그 외는 `redownload: false`로 보내므로 모달이 열린 사이 완료되어 완료 배지를 보지 못한 작품은 다시 받지 않고 건너뛴다(계약 11).
  - 응답은 기존 `SubmissionResult`와 같다. 7절 통합 요약에서 `activeDup`은 `duplicates.length`와 보내지 않은 위 작품 수의 합, `completedSkipped`는 `alreadyDownloaded.length`의 건수로 합산한다.
  - 한 번의 추가는 모두 저장되거나 하나도 저장되지 않으며, 실패 시 `EngineError`로 거부한다(계약 12).
- **인증 창 격리 (계약 17):** 인증 창 웹 페이지는 이 티켓의 새 명령(`load_listing`, `cancel_listing`, `add_listing_selection`)을 호출할 수 없다.

### 구현자 확인 목록 (Seam 2 자동화 시험 기준)

- [ ] #13이 인식하는 모든 종류의 **Listing** URL(`artist`, `tag`, `parody`, `group`, `character`, `category`, `search`, `rank`, `home`, 쿼리 포함)을 제출하면 `목록 선택` 모달이 열리고 머리글에 종류와 원본 URL이 표시된다.
- [ ] 각 행에 체크박스, `48 × 68px` 표지(#41 저장소 재사용, 표지 없는 작품은 정적 대체 그림), 사이트 원문 제목, 언어 배지(`mapped` 한국어명 / `missing` `알 수 없음`), `#{articleId}`, 상태 배지(`이미 받은 작품`, `다운로드 작업에 있음`)가 표시된다.
- [ ] **Completed History**에 있는 작품은 미선택, 나머지는 선택된 채로 시작하고, 이미 대기열에 있는 작품은 미선택·`disabled`이며 표지가 `opacity: 0.6`이다.
- [ ] `새 작품 모두 선택`은 `이미 받은 작품`을 자동 선택하지 않고 새 작품만 선택하며, 사용자가 직접 체크한 `이미 받은 작품`은 유지한다. `모두 해제`는 선택된 모든 작품을 해제한다.
- [ ] `이미 받은 작품`을 1개 이상 체크하면 해당 행에 `다시 받기` 배지가 추가되고, 도구 줄에 `(다시 받기 {count}개)`, 바닥글에 #12와 일치하는 교체 안내 줄(`listing.redownloadNotice`)이 표시된다.
- [ ] 표지가 늦게 도착하거나 실시간 스냅샷으로 배지가 바뀌거나 추가에 실패해도 사용자가 직접 바꾼 선택 상태가 유지된다.
- [ ] 아홉 가지 상태(읽는 중, 보안 인증 보류 5종 + 인증 창 열기·재거절·거부 오류, 연결 보류, 요청 제한 대기, 결과 없음, 사이트 구조 바뀜, 그 밖의 실패 + 다시 시도, 추가 중, 추가 실패)를 각각 정확히 표시한다. 대기열에 작업이 없어도 모달 안에서 보안 인증 창을 열거나 요청 제한 대기의 남은 시간을 볼 수 있고, 보류·대기가 풀리면 저절로 이어서 읽는다.
- [ ] 목록 읽기 중 요청 제한 대기가 `3초`를 넘으면 시계 아이콘과 `서버 요청 제한으로 대기 중`·남은 시간을 표시하고(`3초` 이하는 `목록을 불러오는 중...` 유지), `hold_clearance`·`hold_network`와 겹치면 보류를 우선 표시한다. 대기가 새로 보일 때 `sr.listingHoldRateLimit`을, 풀려 이어서 읽을 때 `sr.listingHoldCleared`를 1회씩만 읽으며 남은 시간이 줄 때마다 읽지 않는다.
- [ ] 읽는 중·보류 대기 중에도 `×`·`닫기`·`Escape`·배경 클릭으로 즉시 닫히며, 늦게 온 목록 응답은 화면을 바꾸지 않는다.
- [ ] 여러 **Listing**을 한 번에 제출하면 새 작품은 즉시 추가하고 #12 중복 확인을 먼저 끝낸 뒤 `목록 선택 (1 / N)`부터 차례로 연다. `이 목록 건너뛰기`(`×`·`Escape`·배경)는 현재 목록만 넘기고, `남은 목록 모두 닫기`는 남은 목록을 모두 닫는다.
- [ ] 닫기·추가 뒤 7절 표의 모든 조합에서 정확한 통합 요약 문구를 표시·낭독하고, 인식된 항목이 1개 이상인 입력란 제출은 `submit_text` 응답 직후 입력란을 비운다(드롭 초안은 유지).
- [ ] `ready` 진입 시 첫 선택 가능한 체크박스에 초점이 놓이고, 작품 목록 전체가 roving `tabIndex` 정류장 1개만 차지해 `Tab` 한 번으로 목록을 지나가며 다시 돌아오면 마지막에 있던 작품으로 초점이 복귀한다. `Space`로 선택·해제, `ArrowUp`/`ArrowDown`/`Home`/`End`로 이동, `Tab`/`Shift+Tab`으로 모달 안에 초점을 가두며, IME 조합 중 `Enter`·`Escape`를 무시한다.
