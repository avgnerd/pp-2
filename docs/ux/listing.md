# 목록 선택 창 UX 명세

- **대상 티켓:** Issue #16 (**Listing** 단일 페이지 선택 창), **Issue #46 (목록 읽기 중 서버 요청 제한 대기 표시)**, **Issue #17 (여러 쪽 모으기와 쪽 범위)**, **Issue #18 (언어 거르기와 모르는 언어 알아보기)**
- **상위 명세:** Issue #1
- **기준 문서:** [main-window.md](./main-window.md) — 창 외형(`860 × 620` 기본, `560 × 440` 최소), 타이포그래피, 간격, 모서리 반경, 모션, CJK 규칙, 기존 색 토큰, 확정 한국어 표시 용어 표, 오류 상자(`.callout`), 공유 `role="status"` 규칙을 그대로 따른다. 모달·초점 가두기·`inert` 규칙은 [settings.md](./settings.md), 제출·드래그 앤 드롭 규칙은 [url-intake.md](./url-intake.md), 중복 확인과 다시 받기 안내·교체 작업 규칙은 [redownload.md](./redownload.md), 작업 행 표지 이미지 규칙은 [queue.md 10절](./queue.md#10-작업-행-표지-이미지), 보안 인증 상태·창 열기 규칙은 [clearance.md](./clearance.md)를 그대로 잇는다.
- **구현 계약 기준:** Issue #16 "구현 계약 (#16)" 댓글(2026-12-30), Issue #17 "구현 계약" 댓글(2026-12-31), Issue #18 "구현 계약" 댓글(2026-12-31)을 보장 범위의 기준으로 삼는다.
- **플랫폼:** Windows 10·11 데스크톱 (Tauri v2, React, TypeScript, Tailwind CSS)
- **상태:** **확정(#16, 2026-12-30 · #46 · #17, 2026-12-31)** · **제안(#18, 2026-12-31)** — #16·#46·#17의 배치와 문구는 사용자 승인을 받았고, #18의 언어 거르기·알아보기 배치와 문구(`제안(#18)`)는 사용자 승인 뒤 확정한다.
- **화면 문구 규칙:** 한국어(`<html lang="ko">`)를 쓴다. 상태와 결과 설명은 `합니다체`(`-습니다`, `-입니다`)로 쓰고, 사용자가 할 일을 안내할 때는 `~해 주세요`를 쓴다. `~할 수 있습니다`는 실제 가능 여부나 선택 사항을 말할 때만 쓴다. `해요체`(`-해요`, `-하세요`)와 `-하십시오`는 쓰지 않는다. 버튼·제목·상태는 짧은 명사형으로 쓰고, 치환 값 뒤에는 받침에 따라 달라지는 조사(`은/는`, `이/가`, `을/를`, `과/와`, `으로/로`)를 붙이지 않는다. 사이트의 쪽은 화면에서 `페이지`로 쓰고, `묶음`·`배치`·`메타데이터`·`캐시`·`해석`·`후보` 같은 내부 용어는 화면에 쓰지 않는다. 오류 문구는 원인을 확신할 수 없으면 단정하지 않으며, 엔진 오류 문구와 오류 코드는 영어 그대로 둔다.
- **도메인 용어:** 본 문서의 설명에는 `GLOSSARY.md`의 영어 용어(**Listing**, **Listing Candidate**, **Article**, **Download Job**, **Completed History**, **Clearance Session**, **Metadata Sidecar**)를 쓰고, 화면 문구에는 [main-window.md](./main-window.md#korean-display-terminology-glossary-mapping)의 확정 한국어 표시 용어(`목록`, `작품`, `다운로드 작업`, `완료 기록`, `보안 인증`)를 쓴다. 대기열은 `다운로드 작업`으로 쓰고 `목록`이라 부르지 않는다.
- **만들지 않을 것(범위 밖):** 언어가 아닌 정보(작가·태그 등)로 거르기, 거르기 설정과 `언어 모르는 작품도 선택`의 창 간·실행 간 기억, 누르지 않아도 자동으로 언어 알아보기(`언어 알아보기`를 누른 뒤에 새로 모은 작품 포함), 전체 쪽 수나 남은 작품 수 예측·진행 막대, 창 안의 검색이나 정렬, 모으기 이력, 표지 크게 보기·우클릭 메뉴, 모으는 사이 사이트에서 작품이 늘거나 지워져 쪽 사이로 밀린 작품 추적, 창 닫기·앱 재시작 뒤 모으던 자리에서 이어 가기, `429`를 미리 피하도록 쪽 사이 간격 두기.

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
2. **고정 도구 줄 (`flex-shrink: 0`, `border-bottom: 1px solid var(--border-subtle)`, `background: var(--bg-subtle)`):**
   - **1행 — 선택 줄 (`padding: 8px 16px`, 높이 약 `45px`, 후보가 1개 이상인 `ready`·`submitting` 상태에서만 표시):**
     - `display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px;`
     - 왼쪽: 선택 건수 요약(4절).
     - 오른쪽: 일괄 선택 버튼 **`새 작품 모두 선택`**, **`모두 해제`**(3절).
   - **2행 — 모으기 상태 줄 (확장 행, `.listing-collection-bar`, #17):**
     - 후보가 1개 이상이거나, 2페이지 이상이 붙은 주소에서 첫 페이지 결과가 비어 있을 때(`single_page` + `empty`) 1행 바로 아래(`border-top: 1px solid var(--border-subtle)` — 1행이 있을 때)에 표시한다.
     - 평소(`collecting`, `stopped`, `batch_paused`, `complete`, `range_complete`, `single_page`)에는 `padding: 6px 16px`(높이 약 `40px`, 끝 상태처럼 버튼이 없으면 약 `31px`)의 간결한 1줄 막대로 읽은 페이지와 모으기 버튼을 보여 준다.
     - 모은 작품이 있는 채로 중간 페이지에서 실패하거나 보류·요청 제한 대기를 만나면, 별도의 3행을 쌓지 않고 **이 2행 자리 자체가 인라인 오류·보류 배너로 전환**되어 작품 목록을 가리지 않는다(5-1절).
     - 2페이지 이상이 붙은 주소에서 `페이지 범위`를 열면 이 2행 자리에서 인라인 입력 줄로 전환해 모달 위에 모달을 띄우지 않는다(5-1절).
   - **3행 — 언어 거르기 · 알아보기 줄 (확장 행, `.listing-language-bar`, 제안(#18)):**
     - 후보가 1개 이상인 `ready`·`submitting` 상태에서만 2행 바로 아래(`border-top: 1px solid var(--border-subtle)`)에 표시한다.
     - **보통의 목록(`Unknown`·`Resolving`·`Unavailable`이 모두 `0`개이고 알아보기를 실행한 적 없음):** 언어 거르기 칩만 담은 간결한 **1줄 막대**(`padding: 6px 16px`, 높이 약 `39px`)로 표시해 자리를 거의 차지하지 않게 한다.
     - **언어를 모르는 작품이 1개 이상 있거나 알아보기를 실행한 목록:** 언어 거르기 칩 줄 아래에 **하위 1줄**(높이 약 `36px`)을 더해 0건이 아닌 언어 상태 건수, `언어 모르는 작품도 선택`(거르는 중일 때만), `언어 알아보기`·`알아보기 취소`·`실패 {n}개 다시 알아보기`를 둔다(5-2절). 알아보기만 단독으로 보류·요청 제한 대기를 만나면 이 하위 줄 자체가 인라인 보류 배너(`.listing-resolve-hold`)로 전환되고, 쪽 모으기와 함께 보류되면 2행 하나의 통합 배너로 합쳐 같은 안내가 두 번 나오지 않게 한다.
3. **본문 (`flex: 1; min-height: 0; overflow-y: auto`):**
   - 작품이 아직 0개인 초기 상태에서는 5절의 중앙 화면(`loading`, `hold_*`, `empty`, `error`)을 표시한다. 후보가 1개 이상 모이면 `<ul role="list" aria-label="목록의 작품" class="divide-y divide-divider">` 안에 작품을 쪽 번호 순서(같은 쪽 안에서는 사이트 순서)로 작품마다 한 번씩 표시하며, 뒤쪽 페이지가 도착하는 동안에도 계속 훑어보고 고를 수 있다(#17 계약 2·3). 거르는 중에는 선택한 언어와 언어를 모르는 작품(및 5-2절의 선택 유지 예외)만 표시한다.
   - **짧은 창(`@media (max-height: 500px)`, `560 × 440` 최소 창 포함) 보호 규칙:** 모달 높이가 `408px` 이하로 줄어드는 짧은 창에서는 중첩 스크롤 없이 작품이 가려지지 않도록, 고정 도구 줄(1행 + 2행 + 3행)과 본문 목록을 하나의 스크롤 영역(`flex: 1; min-height: 0; overflow-y: auto`) 안에 함께 흐르게 한다(머리글과 바닥글만 고정; [queue.md](./queue.md)의 `max-height: 540px` 도구 모음 고정 해제와 같은 원칙). 이렇게 하면 인라인 보류·실패 배너, 언어 거르기·알아보기 줄, 다시 받기 안내가 겹쳐도 스크롤할 때 작품 목록 높이가 줄어들지 않는다.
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
| **도구 줄 1행(선택 줄) 1줄 배치** *(좌 `작품 400개 중 17개 선택 (다시 받기 2개)` `~230px` + 우 `새 작품 모두 선택` `~110px` + `8px` + `모두 해제` `~74px` = `~422px`)* | **1줄 유지** (여유 `~304px`) | **1줄 유지** (가용 `494px`, 여유 `~72px`) |
| **도구 줄 2행(모으기 상태 줄) 1줄 배치** *(예: `1~5페이지 불러옴 · 6페이지 불러오는 중...` `~265px` + `불러오기 멈추기` `~104px` = `~377px`; `페이지 범위` 입력 폼 `~386px`)* | **1줄 유지** (여유 `~340px`) | **1줄 유지** (가용 `494px`, 여유 `~108px`; 긴 범위 문구·다중 버튼 시 자연스럽게 줄바꿈) |
| **도구 줄 3행(언어 거르기 · 알아보기 줄, `#18`)** *(보통 목록: `언어` + `전체` + 4개 언어 칩 `~360px`, 최대 6개 + `언어 N개 더 보기` `~626px`; 모르는 작품 있음 시 하위 1줄 `~36px` 추가)* | **보통 1줄 (`39px`)** · 모르는 작품 있음 **2줄 (`~75px`)** | **보통 1줄 (`~39px`, 5개 이상 시 줄바꿈)** · 모르는 작품 있음 **2~3줄** (가로 넘침 없음) |
| **바닥글 버튼 행** *(좌 `남은 목록 모두 닫기` `~128px` + 우 `이 목록 건너뛰기` `~108px` + `작품 400개 추가` `~122px` + 간격 `20px` = `~378px`)* | **1줄 유지** (여유 `~348px`) | **1줄 유지** (가용 `494px`, 여유 `~116px`) |
| **본문 가용 높이 / 보이는 행 수** *(기본 바닥글 `61px`, 모으기 `40px` + 보통 언어 줄 `39px` 포함, 제목 2줄 행 `93px` 기준)* | **`335px` / 약 3.6행** *(모르는 작품 하위 줄 포함 시 `299px` / 약 3.2행, 고정 유지)* | **초기 노출 약 1.7행, 스크롤 시 `279px` / 약 3.0행** *(`max-height: 500px`에서 1~3행 도구 줄 모두 고정 해제)* |
| **본문 가용 높이 / 보이는 행 수** *(인라인 보류·실패 배너 `~76px` + 모르는 작품 하위 줄 포함 `~75px` + 다시 받기 안내 `62px` 동시 표시)* | **`201px` / 약 2.2행** *(고정 유지)* | **스크롤 시 `217px` / 약 2.3행** *(`max-height: 500px`에서 도구 줄 고정 해제)* |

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
     - `language.kind === 'mapped'`일 때만 `lang={language.code}`를 설정해 [main-window.md 4절](./main-window.md#4-content-edge-cases-and-cjk-handling)의 일본어·중국어 글꼴과 줄바꿈 규칙을 그대로 적용한다. 언어 알아보기로 `mapped` 언어가 밝혀지면 `lang` 속성도 즉시 갱신한다.
   - **2줄 — 언어·작품 번호·상태 배지 (`#listing-item-meta-{articleId}`, `display: flex; flex-wrap: wrap; align-items: center; gap: 6px`):**
     - **언어 상태 배지 (항상 표시, `제안(#18)`):** **Listing Candidate**의 네 가지 언어 상태(`Known`, `Unknown`, `Resolving`, `Unavailable`)를 색만이 아니라 한국어 문구와 스피너로 서로 구별한다(#18 계약 1). 기존 메인 대기열 작업 행의 `row.languageMissing`(`알 수 없음`)은 유지하고, 목록 선택 창 행에서는 아래 표를 따른다.

| 언어 상태 | 행 배지 문구 | 톤 (기존 색 토큰 재사용) | 툴팁(`title`) · `aria-label` |
| --- | --- | --- | --- |
| **`Known`** (`mapped`) | `languageText` 한국어 이름(예: `한국어`, `일본어`) | 중립 `.pill` (`--bg-subtle`, `1px solid var(--border-subtle)`, `--text-secondary`) | 기존 `LanguagePill`과 동일 |
| **`Known`** (`unrecognized`, 공백 제외 이름 있음) | 사이트 원문 이름(`max-w-[140px] truncate`) | 중립 `.pill` (위와 동일) | `title={name}`, `aria-label="언어: {name}"` |
| **`Unknown`** *(카드에서 읽지 못했고 아직 알아보지 않음)* | **`언어 미확인`** | 중립 `.pill` (`--bg-subtle`, `1px solid var(--border-control)`, `--text-secondary`) | `title="목록에서 언어를 읽지 못했습니다. '언어 알아보기'로 확인할 수 있습니다."`, `aria-label="언어: 미확인"` |
| **`Resolving`** *(알아보는 중 또는 차례 대기)* | `12px` `.spinner` + **`언어 확인 중...`** | 활성 `.pill` (`--status-active-bg`, `1px solid var(--accent)`, `--status-active-text`) | `title="작품 페이지에서 언어를 확인하는 중입니다."`, `aria-label="언어: 확인 중"` |
| **`Unavailable` — 문서에 언어 없음** | **`언어 없음`** | 차분한 중립 `.pill` (`--bg-subtle`, `1px solid var(--border-subtle)`, `--text-muted`) | `title="작품 페이지에도 언어 정보가 없습니다."`, `aria-label="언어: 정보 없음"` |
| **`Unavailable` — 요청 실패** | **`언어 확인 실패`** | 실패 `.pill` (`--status-failed-bg`, `1px solid var(--status-failed-border)`, `--status-failed-text`) | `title="언어를 확인하지 못했습니다: {한국어 오류 문구}"` *(오류 코드가 없으면 `언어를 확인하지 못했습니다. 다시 시도할 수 있습니다.`)*, `aria-label="언어: 확인 실패"` |

     - **작품 번호:** `#{articleId}` (`text-meta`, `--text-muted`, `tabular-nums`). 같은 제목의 다른 판본을 구별한다.
     - **상태 배지 (해당할 때만 표시, 우선순위: `다운로드 작업에 있음` > `이미 받은 작품`):**
       - 거르는 중에 직접 선택해 둔 작품이 알아보기 결과 다른 언어로 밝혀져 예외적으로 남아 있는 경우에는(5-2절, #18 계약 10) 상태 배지 뒤에 **`다른 언어 · 선택 유지`** 배지(`--status-warn-bg` / `--status-warn-text`, 툴팁 `선택한 언어와 다르지만 직접 선택해 두어 그대로 남겼습니다. 거르기를 바꾸면 새 조건을 따릅니다.`)를 함께 표시한다. 거르기를 바꾸기 전에 사용자가 그 행의 체크를 풀면 배지만 **`다른 언어`**(`--bg-subtle` / `--text-secondary`, 툴팁 `선택한 언어와 다르지만 지금 거르기를 바꾸기 전까지 자리를 유지합니다.`)로 바꾼다.

| 작품 상태 | 배지 표시 | 색 토큰 (기존 재사용) | 체크박스 · 행 상호작용 |
| --- | --- | --- | --- |
| **새 작품** *(대기열·완료 기록 모두 없음)* | 배지 없음 | — | 기본 **선택됨**, 호버 `--bg-hover` |
| **이미 받은 작품** *(미선택)* | `이미 받은 작품` | `--status-done-bg` / `--status-done-text` | 기본 **미선택**, 호버 `--bg-hover`, 툴팁 `이미 받은 작품입니다. 선택하면 지금 설정으로 다시 받아 기존 파일과 바꿉니다.` |
| **이미 받은 작품** *(사용자가 직접 선택)* | `이미 받은 작품` + `다시 받기` | 완료(`--status-done-*`) + 다시 받기(`--status-warn-bg` / `--status-warn-text`) | **선택됨** (`Force Re-download` 대상), 호버 `--bg-hover` |
| **이미 대기열에 있음** *(미완료 작업 `queued`·`resolving`·`downloading`·`paused`)* | `다운로드 작업에 있음` | `--status-queued-bg` / `--status-queued-text` | **미선택 · `disabled`**, 호버 없음, 표지 `opacity: 0.6`, 제목 `--text-secondary`, 툴팁 `이미 다운로드 작업에 있어 선택할 수 없습니다.` |

### 모달이 열린 사이 실시간 갱신과 사용자 선택 유지 (계약 9·11)

- **사용자 선택 기록 보존(계약 9, #18 계약 10):** 표지가 늦게 도착하거나, 다른 작품의 상태가 바뀌거나, 언어 알아보기가 진행·완료되거나, 추가에 실패해도 사용자가 직접 바꾼 선택(`checked`·`unchecked` 변경 기록)은 초기화하지 않는다.
- **열린 사이 대기열에 들어간 작품:** 메인 스냅샷(`EngineSnapshot.jobs`)에 미완료 작업이 생기면 해당 행은 즉시 `다운로드 작업에 있음` 배지·`disabled`로 바뀌고 선택 건수에서 빠진다.
- **열린 사이 백그라운드 작업이 완료된 작품:** 목록을 열었을 때 `다운로드 작업에 있음`이었던 작품이 열린 사이 `completed`로 끝나면, `이미 받은 작품` 배지로 바뀌고 사용자가 직접 체크한 적이 없으므로 미선택 상태로 남는다. 반대로 목록을 열 때 완료 배지가 없었던 작품이 열린 사이 완료되어 사용자가 완료 배지를 보지 못한 채 추가를 누른 경우, 백엔드가 `Force Re-download`로 올리지 않고 건너뛰어 결과 건수에 반영한다(계약 11).

---

## 3. `새 작품 모두 선택`과 `모두 해제`

실수로 많은 완료 작품을 한꺼번에 `Force Re-download`해 기존 파일을 바꾸는 사고를 막기 위해, 일괄 선택은 **새 작품만** 다룬다.

| 버튼 | 동작 | 비활성(`disabled`) 조건 |
| --- | --- | --- |
| **`새 작품 모두 선택`** (`rowButton`) | 선택 가능한 작품 중 **`이미 받은 작품` 배지가 없는 작품만** 모두 선택한다. **언어로 거르는 중에는 지금 거르기 조건에 맞는 새 작품만 고르고**, `언어 모르는 작품도 선택`이 꺼져 있으면 언어를 모르는 작품은 고르지 않으며 숨은 작품의 선택도 건드리지 않는다(#18 계약 5). 선택되지 않은 `이미 받은 작품`은 건드리지 않으며, 사용자가 이미 직접 체크해 둔 `이미 받은 작품`은 유지한다. `모두 해제`로 바뀌어 있던 새로 들어오는 작품의 기본 선택 규칙도 원래대로(거르기 조건에 맞는 새 작품 자동 선택) 되돌린다(#17 계약 11). | 지금 거르기 조건(및 `언어 모르는 작품도 선택`)에 맞는 미선택 새 작품이 `0`개이고 새 작품 자동 선택 규칙이 이미 켜져 있을 때, 또는 `submitting` 중일 때. `모두 해제` 뒤에 사용자가 새 작품을 하나씩 다시 골라 남은 새 작품이 `0`개여도, 자동 선택이 꺼져 있으면 활성 상태를 유지한다. |
| **`모두 해제`** (`rowButton`) | 현재 선택된 **모든 작품**(새 작품과 사용자가 직접 체크한 `이미 받은 작품`, 그리고 **거르기로 숨은 작품까지 모두 포함** — #18 계약 5)을 해제한다. 이 버튼을 누른 뒤 새로 모이는 작품도 선택하지 않은 상태로 들어온다(#17 계약 11). | 보이는 작품과 숨은 작품을 합쳐 선택된 작품이 `0`개이거나 `submitting` 중일 때. *(거르는 중 보이는 선택은 `0`개여도 숨은 작품에 선택이 남아 있으면 활성 상태를 유지해 숨은 선택까지 한 번에 풀 수 있게 한다.)* |

- **툴팁(`title`):**
  - `새 작품 모두 선택`: 거르지 않을 때는 기존 `이미 받은 작품과 이미 다운로드 작업에 있는 작품은 제외하고 새 작품만 모두 선택합니다.`, 거르는 중에는 `지금 거르기 조건에 맞는 새 작품만 선택합니다. 이미 받은 작품과 다운로드 작업에 있는 작품은 제외합니다.` (`제안(#18)`)
  - `모두 해제` *(확정(#17, 2026-12-31) 갱신)*: 거르지 않을 때는 기존 `선택한 작품을 모두 해제합니다. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.`, 거르는 중에는 `숨은 작품을 포함해 선택한 작품을 모두 해제합니다. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.` (`제안(#18)`)
- **왜 이 방식인가:**
  1. 버튼 이름 자체가 `새 작품 모두 선택`이므로, 누르기 전에 `이미 받은 작품`이 딸려 체크되지 않는다는 사실이 분명하다.
  2. 이미 받은 작품만 1~2개 골라 다시 받고 싶을 때는 `모두 해제` → 원하는 `이미 받은 작품` 체크 → 추가의 3단계로 바로 끝난다.
  3. 이미 받은 작품 40개를 한 클릭으로 실수 재다운로드하는 위험을 구조적으로 차단한다.
  4. `모두 해제` 뒤 새로 들어오는 작품이 해제 상태로 유지되는 점은 별도 배너나 꼬리표를 붙이지 않는다(최소 창 `528px`에서 도구 줄 1행 줄바꿈을 막기 위함). 대신 작품이 늘어날 때 `작품 {total}개 중 0개 선택` 숫자가 바로 드러나고, 마우스 툴팁(`listing.deselectAllTooltip`)과 더 불러올 페이지가 남아 있을 때의 화면 낭독기 안내(`sr.listingDeselectedAllMore`)로 분명히 알린다.

---

## 4. 선택 건수, 다시 받기 안내, 추가 버튼

### 도구 줄 왼쪽: 선택 건수 요약

[main-window.md](./main-window.md#korean-display-terminology-glossary-mapping)의 확정 표시 용어 규칙(`작품 40개 중 12개 선택`)을 그대로 따른다. 전체 개수(`{total}`)는 지금까지 모은 모든 **Listing Candidate** 수(중복 제거, 이미 대기열에 있는 작품 포함)이며, 새 페이지가 도착할 때마다 즉시 갱신된다. 언어로 거르는 중에는 숨은 작품을 추가하지 않으므로(#18 계약 4) **화면에 보이는 작품 수와 그중 선택된 수, 그리고 거르기로 숨은 작품 수**를 함께 표시한다(`제안(#18)`).

- **거르지 않을 때:**
  - 다시 받기 작품이 선택되지 않았을 때: **`작품 {total}개 중 {selected}개 선택`** (`text-meta`, `--text-secondary`, `tabular-nums`)
  - 다시 받기 작품이 1개 이상 선택되었을 때: **`작품 {total}개 중 {selected}개 선택 (다시 받기 {redownload}개)`** (`다시 받기 {redownload}개` 부분은 `--status-warn-text`, `font-weight: 500`)
- **언어로 거르는 중일 때 (`제안(#18)`):**
  - 다시 받기 없음: **`보이는 작품 {visible}개 중 {selected}개 선택 · {hidden}개 숨김`**
  - 다시 받기 1개 이상(보이는 선택 기준): **`보이는 작품 {visible}개 중 {selected}개 선택 (다시 받기 {redownload}개) · {hidden}개 숨김`**

### 바닥글: 다시 받기 안내 줄 (#12와 일관)

사용자가 `이미 받은 작품` 배지가 있는 작품을 1개 이상 체크했을 때만(거르는 중에는 **보이는 선택 중** 다시 받기 작품이 1개 이상일 때만) 바닥글 버튼 행 바로 위(`margin-bottom: 10px`)에 경고 안내 줄(`.listing-redownload-notice`, `id="listing-redownload-notice"`, `background: var(--status-warn-bg)`, `border: 1px solid var(--status-warn-border)`, `border-radius: var(--radius-sm)`, `padding: 6px 10px`, `text-meta`, `--status-warn-text`)을 표시한다.

- **문구:** `이미 받은 작품 {count}개를 지금 설정으로 다시 받습니다. 새 파일을 모두 받아 확인한 뒤 같은 위치의 기존 파일과 바꾸며, 실패하거나 취소해도 기존 파일은 그대로 남습니다.`
- **#12와의 일관성:** [redownload.md 1절](./redownload.md#1-중복-확인-대화상자)의 교체 안전·범위 안내(`duplicate.replaceInfo`·`duplicate.replaceScope`)와 같은 원칙(새 파일 전체 확인 뒤 교체, 지금 설정으로 같은 위치만 교체, 실패·취소 시 기존 파일 유지)을 2줄로 압축해 어긋남이 없게 한다.
- **스크린 리더 소음 방지:** 이 안내 줄에는 `role="alert"`를 붙이지 않고(체크박스마다 반복 발화 방지), 아래 추가 버튼에 `aria-describedby="listing-redownload-notice"`로 연결해 추가 버튼에 초점이 갈 때 읽히게 한다.

### 바닥글 오른쪽: 주요 추가 버튼 (`primaryButton`, `min-width: 120px`)

| 상태 | 버튼 문구 | 활성 / ARIA |
| --- | --- | --- |
| `ready`, 선택 `0`개 | `선택한 작품 추가` | `disabled` |
| `ready`, 선택 `1`개 이상 | `작품 {count}개 추가` | 활성 (`{count}`는 보이는 선택 건수와 항상 같다. `selectedRedownload > 0`이면 `aria-describedby="listing-redownload-notice"`; 모으기·알아보기 진행 중 또는 보류 대기 중이면 아래 상황별 툴팁 표시) |
| `submitting` (추가 응답 대기 중) | `추가 중...` + `12px` `.spinner` | `aria-disabled="true"`, `aria-busy="true"` (초점 유지, 중복 클릭 무시) |

- **모으는 중·알아보는 중·보류 대기 중 추가 클릭 (#17 계약 12, #18 계약 4·12):** 진행 중인 페이지 모으기와 언어 알아보기를 **둘 다** 즉시 멈추고, 버튼을 누른 시점에 화면에 선택되어 있던(숨지 않은) 작품만 추가한다. 버튼 문구 자체는 `작품 {count}개 추가`를 그대로 유지해 상태에 따라 버튼 폭이 흔들리거나 바닥글이 줄바꿈되는 일을 막고, 호버 툴팁으로 동작을 안내한다(모으기만 진행 중: 기존 `listing.addWhileCollectingTooltip`, 알아보기만 진행 중: `언어 알아보기를 멈추고 지금 선택한 작품만 추가합니다.`, 둘 다 진행 중: `불러오기와 언어 알아보기를 멈추고 지금 선택한 작품만 추가합니다.` — `제안(#18)`). 추가에 실패하면 모으기·알아보기는 멈춘 상태로 남고, 창·모은 작품·알아낸 언어·선택이 모두 유지되어 다시 추가하거나 이어서 진행할 수 있다.

---

## 5. 상태별 화면

아직 모은 작품이 하나도 없을 때(`items.length === 0`)의 초기 본문 상태는 기존 9가지 중 1~7번 화면을 그대로 쓴다(`loading`, `hold_clearance`, `hold_network`, `hold_rate_limit`, `empty`, `error`에서는 선택 줄과 추가 버튼을 숨긴다; 단, 2페이지 이상 주소에서 `empty`가 된 경우만 모으기 상태 줄을 보여 다른 페이지로 바꿀 수 있게 한다). 첫 페이지 결과가 도착해 작품이 1개 이상 모이면 즉시 `ready` 목록 화면으로 전환하고, 이후 페이지 모으기 상태·중간 실패·중간 보류는 5-1절의 모으기 상태 줄에 표시한다.

### 상태 요약표

| 상태 | 본문 표시 | 바닥글 동작 | 닫기(`×`·`Escape`·배경) |
| --- | --- | --- | --- |
| **1. 읽는 중** (`loading`, 작품 0개) | 가운데 정렬 `.spinner` + `목록을 불러오는 중...` (`aria-busy="true"`) | `닫기` *(또는 `이 목록 건너뛰기`)*, 다건 시 왼쪽 `남은 목록 모두 닫기` | 즉시 닫힘(목록 요청 취소, 늦은 응답 무시 — 계약 14) |
| **2. 보안 인증 보류** (`hold_clearance`, 작품 0개) | 가운데 정렬 보류 안내 상자(아래 5종 상세) + `인증 창 열기` 등 버튼 + 필요 시 오류 `.callout` | 위와 같음 | 즉시 닫힘(목록 요청 취소 — 계약 14) |
| **3. 연결 보류** (`hold_network`, 작품 0개) | 가운데 정렬 경고 상자(끊어진 연결 아이콘 + `서버에 연결할 수 없음` + 안내 문구, 수동 버튼 없음) | 위와 같음 | 즉시 닫힘(목록 요청 취소 — 계약 14) |
| **4. 요청 제한 대기** (`hold_rate_limit`, #46, 작품 0개) | 가운데 정렬 경고 상자(시계 아이콘 + `서버 요청 제한으로 대기 중` + 남은 시간 안내 문구, 수동 버튼 없음) | 위와 같음 | 즉시 닫힘(목록 요청 취소 — #46 계약 8) |
| **5. 결과 없음** (`empty`, 작품 0개) | 가운데 정렬 중립 안내(`표시할 작품이 없습니다` + `이 목록에 해당하는 작품이 없거나, 범위를 벗어난 페이지일 수 있습니다.`) *(2페이지 이상 주소이면 위쪽 모으기 상태 줄에 `1페이지부터 불러오기`·`페이지 범위` 표시)* | 위와 같음 | 즉시 닫힘 |
| **6. 사이트 구조 바뀜** (`error`, `site_layout_changed`, 작품 0개) | 표준 `.callout`(`role="alert"`, `목록에서 작품 정보를 읽을 수 없습니다. 사이트 구조가 바뀌었을 수 있습니다.` + `{code} · {message}`) + 보조 안내 + **`다시 시도`** 버튼 | 위와 같음 | 즉시 닫힘 |
| **7. 그 밖의 실패** (`error`, 작품 0개) | 표준 `.callout`(`role="alert"`, 아래 `listingLoadErrorText` 매핑 + 선택 `문제 경로:` + 영문 상세) + **`다시 시도`** 버튼 | 위와 같음 | 즉시 닫힘 |
| **8. 작품 선택 · 여러 페이지 모으기 · 언어 거르기** (`ready`, 작품 1개 이상) | 선택 줄 + 모으기 상태 줄(5-1절) + **언어 거르기 · 알아보기 줄(5-2절)** + 후보 목록(모으는 중·알아보는 중에도 훑어보고 선택 가능) | 닫기/건너뛰기 + `작품 {count}개 추가` *(진행 중·보류 중 눌러도 즉시 멈추고 보이는 선택만 추가)* | 즉시 닫힘(진행 중 모으기·알아보기 취소, 늦은 응답 무시 — #17 계약 10, #18 계약 13) |
| **9. 추가하는 중** (`submitting`) | 선택 줄·모으기 상태 줄·언어 거르기 줄·체크박스 모두 비활성(체크 상태 유지) | 닫기·건너뛰기·모두 닫기 `disabled`, 추가 버튼 `추가 중...` (`aria-disabled="true"`) | 무시(응답 끝날 때까지 대기) |
| **10. 추가 실패** (`ready` + `addFailure`) | 선택 줄 + 모으기 상태 줄 + 언어 거르기 줄(알아낸 언어·거르기 유지) + 후보 목록(사용자 선택 100% 유지 — 계약 12, #18 계약 12) | 버튼 행 바로 위에 닫기(`×`) 있는 `.callout`(`role="alert"`) + 닫기/건너뛰기 + `작품 {count}개 추가` 활성 | 즉시 닫힘 |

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
  - 모으기가 끝났거나 멈춘 뒤에는 메인 대기열이나 표지의 요청 제한 때문에 작품 목록을 가리지 않는다. 모으는 중(작품이 1개 이상 모인 뒤)에 요청 제한 대기를 만나면 5-1절의 인라인 보류 배너로 표시한다.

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

### 5-1. 여러 페이지 모으기, 페이지 범위, 부분 실패·보류 (확정(#17, 2026-12-31))

전체 페이지 수는 알 수 없으므로 `N / 전체` 표기나 진행 막대는 쓰지 않는다. 지금까지 읽은 페이지 표기(`{pages}`)는 연속 구간을 `~`로 묶어 보여 준다(1페이지만 읽었으면 `1`, 1~10페이지면 `1~10`, 5페이지를 먼저 읽은 뒤 1~2페이지를 읽는 중이면 `1~2, 5`처럼 아직 읽지 않은 페이지를 읽은 것처럼 잘못 보이지 않게 한다).

#### 모으기 상태별 표시와 버튼 (모으기 상태 줄 `.listing-collection-bar`)

| 모으기 상태 | 왼쪽 표시 (`text-meta`, `--text-secondary`, `tabular-nums`) | 오른쪽 버튼 (`rowButton`, `gap: 8px`) | 비고 |
| --- | --- | --- | --- |
| **모으는 중** (`collecting`) | `12px` `.spinner` + `{pages}페이지 불러옴 · {nextPage}페이지 불러오는 중...` *(범위 모드: `{pages}페이지 불러옴 (범위 {from}~{to}) · {nextPage}페이지 불러오는 중...`)* | **`불러오기 멈추기`** | `submitting` 중 비활성. 툴팁: `지금 진행 중인 페이지 불러오기를 멈춥니다. 이미 불러온 작품과 선택은 그대로 남습니다.` |
| **사용자가 멈춤** (`stopped`) | `{pages}페이지 불러옴 · 불러오기 멈춤` *(범위 모드: `{pages}페이지 불러옴 (범위 {from}~{to}) · 불러오기 멈춤`)* | **`페이지 {count}개 더 불러오기`** *(범위 모드에서는 `1페이지부터 불러오기`, `페이지 범위` 함께 표시)* | `{count}`는 설정한 페이지 수(범위 모드에서는 남은 페이지 수와 설정값 중 작은 값). 툴팁: `아직 불러오지 않은 페이지부터 최대 {count}개를 이어서 불러옵니다.` |
| **설정한 페이지 수까지 읽어 멈춤** (`batch_paused`) | `{pages}페이지 불러옴 · 이어서 불러올 수 있음` *(범위 모드: `{pages}페이지 불러옴 (범위 {from}~{to}) · 이어서 불러올 수 있음`)* | **`페이지 {count}개 더 불러오기`** *(범위 모드에서는 `1페이지부터 불러오기`, `페이지 범위` 함께 표시)* | 설정에서 바꾼 값은 이 버튼을 눌러 새로 시작하는 불러오기부터 `{count}`에 반영된다(#17 계약 13). |
| **목록의 끝까지 모음** (`complete`) | `{pages}페이지 불러옴 · 목록 끝` | 없음 *(단, 2페이지 이상 주소에서 시작해 1페이지 쪽을 아직 안 읽었으면 `1페이지부터 불러오기`, `페이지 범위` 표시)* | 다음 페이지 없음·빈 페이지·앞선 페이지 되풀이로 끝났을 때(#17 계약 4). |
| **지정한 페이지 범위 완료** (`range_complete`) | `{pages}페이지 불러옴 · 지정 범위 완료` | **`1페이지부터 불러오기`**, **`페이지 범위`** | 지정한 `{from}~{to}`를 모두 읽었으나 목록의 끝은 아닐 때 `목록 끝`과 구분한다. |
| **한 페이지만 읽음** (`single_page`, 2페이지 이상 주소 초기 상태) | `{page}페이지만 불러옴` *(첫 페이지가 비어 `empty`일 때는 `{page}페이지에 작품 없음`)* | **`1페이지부터 불러오기`**, **`페이지 범위`** (`aria-expanded`) | 2페이지 이상이 붙은 주소에서만 처음에 이 상태로 열린다(#17 계약 7). 일반 1페이지 목록에서는 표시하지 않는다. |
| **중간 페이지 실패** (`page_error`, 작품 1개 이상) | 인라인 오류 배너(`.listing-page-error`, 아래 상세) | **`{failedPage}페이지부터 다시 불러오기`** | 앞에서 모은 작품과 선택·추가 기능은 그대로 유지(#17 계약 8). |
| **중간 페이지 보류 · 요청 제한 대기** (`page_hold_*`, 작품 1개 이상) | 인라인 보류 배너(`.listing-page-hold`, 아래 상세) | 보안 인증 보류 시 **`인증 창 열기`** 등 + 항상 **`불러오기 멈추기`** | 작품 목록을 가리지 않고 보류 풀리면 자동 재개(#17 계약 9). |

#### 2페이지 이상이 붙은 주소의 `1페이지부터 불러오기`와 `페이지 범위` (#17 계약 7)

- **`1페이지부터 불러오기`:** 1페이지부터 설정한 페이지 수 단위로 차례로 모은다. 이미 읽어 둔 페이지(예: 처음 연 5페이지)는 다시 요청하지 않고 건너뛰며, 이미 모은 작품과 선택은 그대로 유지한다. 툴팁: `1페이지부터 최대 {count}페이지씩 불러옵니다. 이미 불러온 페이지와 작품 선택은 그대로 남습니다.`
- **`페이지 범위` 인라인 입력 폼:** `페이지 범위` 버튼을 누르면 모달을 겹쳐 띄우지 않고 **모으기 상태 줄 자리**에 1줄 인라인 입력 폼(`role="group"`, `aria-label="페이지 범위"`)을 연다.
  - 구성(`display: flex; flex-wrap: wrap; align-items: center; gap: 6px 8px`):
    - 레이블 `페이지 범위` (`text-meta`, weight `500`, `--text-secondary`)
    - 시작 입력란 `<input id="listing-range-start" type="text" inputMode="numeric" dir="ltr" aria-label="시작 페이지" placeholder="시작" />` (`width: 56px`, `height: 28px`, `--font-mono`, `tabular-nums`, `padding: 0 8px`, `border: 1px solid var(--border-control)`, `--radius-md`) — 열릴 때 현재 페이지 번호(예: `5`)를 미리 채우고 전체 선택해 두어 바로 덮어쓰거나 `Tab`으로 끝 입력란으로 넘어갈 수 있게 한다.
    - 물결표 `~` (`aria-hidden="true"`, `--text-muted`)
    - 끝 입력란 `<input id="listing-range-end" type="text" inputMode="numeric" dir="ltr" aria-label="끝 페이지" placeholder="끝" />` (`width: 56px`, 같은 규격, 초기 빈 값) + 단위 `페이지` (`text-meta`, `--text-secondary`)
    - 동작 버튼: **`불러오기`** (`height: 28px`, `padding: 0 12px`, `text-meta`, 주요 버튼 색 토큰 `--accent`/`--accent-text`), **`취소`** (`rowButton`).
  - **입력 검증 (제출 시 검사, 입력 중 즉시 경고 금지):** `불러오기` 클릭 또는 두 입력란에서 `Enter`(IME 비조합)를 누를 때 검사하며, 오류가 있으면 입력 행 바로 아래에 `#listing-range-error` (`role="alert"`, `text-meta`, `--status-failed-text`, `margin-top: 6px`)를 표시하고 첫 번째 잘못된 입력란에 `aria-invalid="true"`·`aria-describedby="listing-range-error"`와 초점을 둔다. 두 입력란 중 하나를 수정하면 오류를 즉시 지운다.
    - 둘 중 하나라도 비어 있음 → `시작 페이지와 끝 페이지를 모두 입력해 주세요.`
    - `0`, 음수, 소수, 숫자가 아닌 글자 → `페이지 번호는 1 이상의 숫자로 입력해 주세요.`
    - 시작이 끝보다 큼(`start > end`) → `시작 페이지는 끝 페이지보다 클 수 없습니다.`
  - **실행 규칙:** 지정한 `{from}~{to}`를 설정한 페이지 수 단위로 모으며, 이미 읽은 페이지는 다시 요청하지 않고 건너뛴다. 지정한 모든 페이지를 이미 읽었으면 요청 없이 즉시 `range_complete`로 마친다. `취소` 버튼이나 폼 안의 `Escape`는 폼만 닫고 `페이지 범위` 버튼으로 초점을 되돌린다.

#### 모은 작품이 있는 채로 실패하거나 보류될 때 (#17 계약 8·9)

작품이 하나도 없을 때(`items.length === 0`)는 기존 중앙 화면(5절 2~4·6~7번)을 그대로 쓴다. 작품이 1개 이상 모인 뒤에는 **작품 목록을 가리지 않고 모으기 상태 줄 자리만 인라인 배너로 바꾼다.**

- **중간 페이지 실패 (`.listing-page-error`, `id="listing-page-error"`):**
  - 외형: 표준 `.callout` 실패 톤(`--status-failed-bg`, 왼쪽 직선 `3px solid var(--status-failed-border)`, 하단 `1px solid var(--border-subtle)`, `padding: 8px 16px`).
  - 배치(`display: flex; flex-wrap: wrap; align-items: flex-start; justify-content: space-between; gap: 8px 12px`):
    - 왼쪽 텍스트 열(`min-width: 0; flex: 1`): 한국어 오류 문구 `<p role="alert" class="text-meta font-medium text-failed-text">{failedPage}페이지 불러오기 실패: {message}</p>` (`listingLoadErrorText` 재사용), `site_layout_changed`일 때 보조 안내(`listing.error.layoutHint`), `role="alert"` 바깥의 선택 `문제 경로:` 및 영문 상세 `{code} · {message}`(`lang="en"`, `text-tech`, `--text-muted`).
    - 오른쪽 버튼(`flex-shrink: 0; margin-left: auto`): **`{failedPage}페이지부터 다시 불러오기`** (`rowButton`).
- **중간 페이지 보류 · 요청 제한 대기 (`.listing-page-hold`, `id="listing-page-hold"`):**
  - 외형: 5절 2~4번과 같은 톤 토큰(`--status-warn-*`, `--status-active-*`, `--status-failed-*`)·아이콘(`14 × 14px` 또는 `12 × 12px` `.spinner`)·하단 `1px solid` 대응 테두리(`padding: 8px 16px`).
  - 배치(`display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 12px`):
    - 왼쪽 안내 묶음(`min-width: 0; flex: 1`): 아이콘 + 제목 행(`{보류 제목}` + ` · {pages}페이지 불러옴 ({nextPage}페이지 대기 중)` — `--text-secondary`) + 본문(`listing.hold.*` 본문 재사용; 요청 제한 대기이면 남은 시간 표시). `clearanceFailed`이면 `ClearanceStatus.error` `.callout`(`role="alert"` 생략), `open_clearance_window` 거부 시 `#listing-clearance-open-error` `.callout`(`role="alert"`)을 아래에 붙인다.
    - 오른쪽 버튼 묶음(`flex-shrink: 0; margin-left: auto; display: flex; flex-wrap: wrap; gap: 8px`): 보안 인증 보류일 때 기존 `OpenWindowButton`(`인증 창 열기` / `인증 창 앞으로 가져오기` / `인증 창 다시 열기` / `확인 중...` / `창 여는 중...`) + **항상 `불러오기 멈추기`**(`rowButton`).
  - **최소 대기 시간·우선순위·동작:** 요청 제한 대기의 `3초` 초과 진입·시간 표기·우선순위(`hold_clearance` > `hold_network` > `hold_rate_limit`)는 5절 4번과 같다. 기다리는 중에도 아래 작품 선택·`불러오기 멈추기`·`작품 {count}개 추가`·`닫기`/`건너뛰기`가 모두 동작하며, 보류가 풀리면 자동으로 이어서 모은다.

#### 새 작품이 더해질 때의 스크롤·초점 유지 (#17 계약 2·3)

- **뒤에 추가될 때(일반 1→2→3페이지 순차 모으기):** 현재 `scrollTop`과 초점을 그대로 둔다.
- **앞에 끼어들 때(2페이지 이상 주소에서 `1페이지부터 불러오기`·`페이지 범위`로 더 앞쪽 페이지 작품이 쪽 번호 순서대로 현재 위치 위에 삽입될 때):** 삽입 직전 화면 맨 위에 보이던 작품 행의 위치 차이만큼 `scrollTop`을 보정해, 사용자가 보고 있던 작품이 아래로 밀려 튀지 않게 유지한다.
- **초점 뺏기 금지:** 작품이 새로 도착하거나 보류·실패가 생겨도 사용자가 작품 체크박스·도구 줄·바닥글에 두고 있던 초점은 옮기지 않는다.

### 5-2. 언어 거르기와 모르는 언어 알아보기 (`제안(#18)`)

카드에 국기가 있는 보통의 목록에서는 거르기 칩 1줄만 가볍게 보여 주고, 언어를 모르는 작품(`Unknown`, `Resolving`, `Unavailable`)이 있을 때만 상태 건수·`언어 모르는 작품도 선택`·`언어 알아보기` 하위 줄을 열어 조용히 빠지는 작품이 없게 한다.

#### 언어 거르기 막대 (`.listing-language-bar`, 도구 줄 3행 1줄째)

- **표시 시점:** 후보가 1개 이상(`items.length > 0`)이면 항상 표시한다. 확인된 언어(`Known`)가 1종류뿐이어도 뒤쪽 페이지가 모이기 전에 미리 거르기를 켤 수 있게 표시하며, 확인된 언어가 아직 `0`개(모두 `Unknown`·`Resolving`·`Unavailable`)이면 거르기 칩 줄을 생략하고 아래의 언어 상태·알아보기 줄만 1줄로 표시한다.
- **배치 (`display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 6px 16px`):**
  - 왼쪽 레이블 **`언어`** (`text-meta`, `font-weight: 500`, `--text-secondary`, `margin-right: 2px`).
  - 토글 버튼 묶음(`<div role="group" aria-label="언어 거르기">`):
    1. **`전체`** 버튼 (`aria-pressed={selectedLanguages.size === 0}`): 거르기를 켜지 않았을 때 눌린 상태이며, 거르는 중에 누르면 선택한 언어를 한 번에 모두 풀어 거르기를 해제한다.
    2. **언어별 토글 칩** (`button.listing-lang-chip`, `aria-pressed={selected}`): 모은 작품에 존재하는 `Known` 언어마다 1개씩 표시한다. 문구는 `{언어 이름} {건수}`(건수는 `tabular-nums`, 비선택 시 `--text-muted`, 선택 시 `--status-active-text`; 건수 뒤에 `.sr-only` `개`를 붙여 `한국어 18개`로 읽히게 한다). `mapped`는 `languageText` 한국어 이름(BCP 47 코드 대소문자 무시로 묶음), 공백 제외 이름이 있는 `unrecognized`는 사이트 원문 이름(`max-w-[140px] truncate`, `title={name}`)을 그대로 쓴다.
    - **모양(기존 컴포넌트 재사용):** `height: 26px`, `padding: 0 10px`, `text-meta`, `--radius-md`, `white-space: nowrap`. 비선택은 `rowButton` 톤(`--bg-card`, `1px solid var(--border-control)`, `--text-primary`, 호버 `--bg-hover`), 선택은 `rowAccentButton` 톤(`--status-active-bg`, `1px solid var(--accent)`, `--status-active-text`, `font-weight: 600`, 호버 `--active-hover-bg`).
    - **복수 선택과 해제:** 언어 칩을 하나 이상 누르면 누른 언어들이 함께 선택된다(툴팁: `선택한 언어의 작품만 봅니다. 여러 언어를 함께 고를 수 있습니다.`). 이미 선택된 칩을 다시 누르면 그 언어만 빠지며, 마지막 선택 언어를 끄거나 `전체`를 누르면 거르기가 풀리고 숨기 전의 선택 상태가 돌아온다(#18 계약 2·4).
    - **칩 순서 안정성(페이지 추가·알아보기 중 튐 방지):** 처음 확인된 시점의 언어들은 건수 내림차순(동률은 한국어 이름순)으로 배치하고, 이후 새 페이지나 언어 알아보기로 처음 나타난 언어는 **기존 칩 순서를 바꾸지 않고 맨 뒤에 이어 붙인다.**
    - **언어 수가 많을 때(`8`개 이상):** 기본 창에서 1줄에 들어오도록 처음 6개 언어(이미 선택된 언어가 7번째 이후에 있으면 함께 표시)만 먼저 보여 주고 끝에 **`언어 {count}개 더 보기`**(`aria-expanded="false"`, `rowButton` 톤) 버튼을 둔다(`7`개 이하는 모두 펼쳐 1개만 접히는 낭비를 막는다). 펼치면 모든 언어 칩을 줄바꿈해 보여 주고 끝에 **`접기`**(`aria-expanded="true"`) 버튼을 둔다. 도구 줄 안에 별도 스크롤 상자는 두지 않는다.
- **거르기 결과와 0개 방어 화면:**
  - 거르면 **선택한 언어의 작품**과 **언어를 모르는 작품(`Unknown`, `Resolving`, `Unavailable`)**이 함께 보이고, 다른 언어로 확인된 작품만 숨는다(#18 계약 2). 숨은 작품 수는 도구 줄 1행에 `{hidden}개 숨김`으로 표시한다(4절).
  - 모은 작품에 있는 언어로만 거르므로 보통은 보이는 작품이 1개 이상 남지만, 만약 거른 결과 보이는 작품이 `0`개가 되면 도구 줄(1~3행)은 유지한 채 본문에 가운데 정렬 안내(`선택한 언어에 해당하는 작품이 없습니다` + **`거르기 해제`** `rowButton`)를 표시한다.

#### 언어 상태 요약, `언어 모르는 작품도 선택`, `언어 알아보기` (도구 줄 3행 2줄째)

- **표시 조건:** 모은 작품 중 `Unknown`·`Resolving`·`Unavailable`이 1개 이상이거나, 이 창에서 `언어 알아보기`를 한 번 이상 실행했을 때만 표시한다. 언어를 모르는 작품이 하나도 없는 보통의 목록에서는 DOM에서 생략한다(알아보기가 모두 `Known`으로 끝난 뒤에는 급격한 높이 튐을 막고 결과를 확인할 수 있도록 완료 1줄을 남긴다).
- **배치 (`display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 6px 12px; padding: 6px 16px; border-top: 1px solid var(--border-subtle)`):**
  - **왼쪽 묶음 (`display: flex; flex-wrap: wrap; align-items: center; gap: 6px 12px; min-width: 0`):**
    1. **네 가지 언어 상태 건수 (#18 계약 1):** 건수가 **`0`인 상태는 생략**하고 `1`개 이상인 상태만 `·`로 이어 `tabular-nums`로 표시한다 — **`언어 확인됨 {known}`**, **`미확인 {unknown}`**, **`확인 중 {resolving}`**, **`확인 불가 {unavailable}`**. (모든 작품이 `Known`인 보통 목록에서는 각 언어 거르기 칩의 건수가 확인된 작품 수를 그대로 보여 준다.)
    2. **알아보기 진행·결과 문구:**
       - 알아보는 중(`resolving > 0`): `12px` `.spinner` + **`언어 알아보는 중... ({done} / {total})`** (`{done}`은 이번 실행에서 `Known` 또는 `Unavailable`로 끝난 수, `{total}`은 이번 실행 대상 전체 수).
       - 모두 확인 완료(`failed === 0`, `unknown === 0`, `unavailable === 0`): **`언어 확인 완료 ({count}개 확인됨)`**.
       - 확인 완료 + 실패 있음(`failed > 0`): **`확인 완료 · {failed}개 실패`** (`--status-failed-text`, `font-weight: 500`).
       - 확인 완료 + 언어 없음만 있음(`failed === 0`, `unavailable > 0`): **`확인 완료`**.
       - 사용자가 취소함: **`확인 취소됨`**.
    3. **`언어 모르는 작품도 선택` 체크박스 (`#listing-include-unknown`, #18 계약 3):**
       - **표시 조건:** 언어로 **거르는 중이고** `Unknown`·`Resolving`·`Unavailable` 작품이 1개 이상일 때만 표시한다. 거르지 않을 때는 언어를 모르는 새 작품도 이미 기본 선택 상태이므로 꺼진 체크박스를 보여 혼동을 주지 않는다.
       - **기본값과 유지 범위:** 창을 열거나 다음 **Listing**으로 넘어갈 때마다 **꺼짐(미선택)**으로 시작한다. 같은 창 안에서 거르기를 껐다 다시 켜는 동안에는 현재 설정을 유지한다.
       - **켜고 끌 때의 선택 건수 변화:** 거르는 중에 꺼져 있으면 사용자가 직접 고르지 않은 언어를 모르는 작품(`Unknown`·`Resolving`·`Unavailable`)은 선택되지 않은 채로 보인다. 켜면 #16 계약 8번 규칙(이미 대기열·완료 기록에 없고 사용자가 직접 해제하지 않은 새 작품)대로 즉시 선택되어 1행 선택 건수와 추가 버튼 건수가 늘어나고, 다시 끄면 직접 고른 작품만 남기고 해제되어 건수가 줄어든다. 툴팁: `언어로 거를 때 언어를 확인하지 못한 새 작품도 자동으로 선택합니다. 직접 고른 작품은 이 설정과 관계없이 유지됩니다.`
  - **오른쪽 동작 버튼 묶음 (`margin-left: auto; display: flex; flex-wrap: wrap; align-items: center; gap: 8px; flex-shrink: 0`, 모두 `rowButton`, `submitting` 중 비활성):**

| 상황 | 표시 버튼 | 동작과 툴팁(`title`) |
| --- | --- | --- |
| 알아보는 중 아님, `Unknown > 0` | **`언어 알아보기 ({unknown})`** | 누른 시점에 모은 `Unknown` 작품의 **Article** 문서를 읽어 언어를 알아낸다(거르지 않을 때도 사용 가능 — #18 계약 6). 누른 뒤 새로 모은 `Unknown` 작품은 자동으로 끼워 넣지 않으며, 끝난 뒤 다시 눌러 알아본다. 툴팁: `언어가 확인되지 않은 작품 {unknown}개에서 언어를 알아봅니다.` |
| 알아보는 중 아님, 요청 실패 `Unavailable > 0` | **`실패 {failed}개 다시 알아보기`** | 요청에 실패한 `Unavailable` 작품만 다시 알아본다(문서에 언어가 없어 `언어 없음`이 된 작품은 재시도하지 않는다 — #18 계약 9). `Unknown > 0`과 함께 있으면 두 버튼을 나란히 표시한다. 툴팁: `언어를 확인하지 못한 작품 {failed}개를 다시 알아봅니다.` |
| 알아보는 중 (`resolving > 0`) | **`알아보기 취소`** | 진행 중인 요청을 바로 그만두고 새로 요청하지 않는다. 이미 알아낸 언어는 남고 나머지는 `Unknown`으로 돌아간다(#18 계약 8). 툴팁: `진행 중인 언어 알아보기를 취소합니다. 이미 확인한 언어는 남습니다.` |

#### 보류와 요청 제한 대기 — 중복 안내 방지 (#18 계약 11·12)

언어 알아보기와 쪽 모으기는 함께 실행할 수 있으며, 어느 하나가 멈추거나 실패해도 다른 하나는 계속된다. 두 작업이 보안 인증 보류(`clearanceRequired`), 연결 보류(`networkBlocked`), `429` 요청 제한 대기(`3초` 초과 진입·우선순위 `hold_clearance` > `hold_network` > `hold_rate_limit`은 5절 4번과 동일)를 만나면 작품 목록을 가리지 않고 아래 세 경우로 나누어 **같은 안내를 한 번만** 표시한다.

1. **쪽 모으기만 기다림:** 기존 5-1절의 2행 인라인 보류 배너(`.listing-page-hold`)를 그대로 쓴다.
2. **언어 알아보기만 기다림:** 2행(모으기 상태나 중간 페이지 실패 배너)을 덮어쓰지 않고, 3행의 언어 상태 하위 줄 자리만 인라인 보류 배너(`.listing-resolve-hold`, `.listing-page-hold`와 같은 톤·아이콘·테두리)로 바꾼다.
   - 제목 행: `{보류 제목} · 언어 알아보기 ({done} / {total}) 대기 중`
   - 본문: 언어 알아보기 전용 본문(`listing.resolveHold.*`, 예: `사이트에서 보안 인증을 요청해 언어 알아보기를 진행하지 못하고 있습니다. 인증을 마치면 자동으로 이어갑니다.`, `약 {remaining} 후 언어 알아보기를 자동으로 이어갑니다.`).
   - 버튼: 보안 인증 보류일 때 기존 `OpenWindowButton` + **항상 `알아보기 취소`**(`rowButton`).
3. **쪽 모으기와 언어 알아보기가 같은 이유로 함께 기다림:** 2행 자리의 **단일 통합 인라인 보류 배너(`.listing-page-hold`) 하나만** 표시하고, 3행에는 보류 배너나 `인증 창 열기` 버튼을 중복 표시하지 않는다(3행은 언어 거르기 칩과 상태 건수·체크박스만 간결히 유지).
   - 제목 행: `{보류 제목} · {pages}페이지 불러옴 ({nextPage}페이지 대기 중) · 언어 알아보기 ({done} / {total}) 대기 중`
   - 본문: 통합 본문(`listing.bothHold.*`, 예: `사이트에서 보안 인증을 요청해 목록 불러오기와 언어 알아보기를 진행하지 못하고 있습니다. 인증을 마치면 자동으로 이어집니다.`, `약 {remaining} 후 목록 불러오기와 언어 알아보기를 자동으로 이어갑니다.`).
   - 버튼: 보안 인증 보류일 때 `OpenWindowButton` 1개 + **`불러오기 멈추기`** + **`알아보기 취소`**. `불러오기 멈추기`만 누르면 쪽 모으기는 멈추고 언어 알아보기만 남아 2번 모양으로 전환되며, `알아보기 취소`만 누르면 1번 모양으로 돌아간다.
- 보류나 대기를 기다리는 중에도 작품 선택, 거르기 전환, `불러오기 멈추기`, `알아보기 취소`, `작품 {count}개 추가`, `닫기`/`이 목록 건너뛰기`가 모두 동작하며, 풀리면 기다리던 작업이 자동으로 이어진다.

#### 알아보기 중 스크롤·선택·초점 유지 (#18 계약 10)

- **직접 고른 작품의 선택 유지:** 거르는 중에 사용자가 직접 체크한 `Unknown`·`Resolving`·`Unavailable` 작품이 거르기에 맞지 않는 언어로 밝혀져도 숨기지 않고 선택된 채로 남기며, 2절의 **`다른 언어 · 선택 유지`** 배지로 이유를 알린다. 거르기를 바꾸면(언어 칩 전환 또는 `전체`) 그때부터 모든 작품이 새 조건을 따른다. 거르기를 바꾸기 전에 사용자가 그 행의 체크를 직접 풀면 커서 아래에서 행이 갑자기 사라지지 않도록 `다른 언어` 배지로만 바꾸어 자리를 유지한다.
- **배경 숨김 시 스크롤 위치 보정:** 거르는 중 체크하지 않은 작품이 다른 언어로 밝혀져 목록에서 숨을 때, 보고 있던 화면 위쪽 행이 숨어 목록이 위로 튀지 않도록 5-1절 앞쪽 페이지 삽입과 같은 기준 행 보정(`keepPlace`)으로 `scrollTop`을 유지한다.
- **초점 뺏기 금지:** 알아보기가 진행·완료되거나 다른 행이 숨어도 사용자가 두고 있던 초점은 뺏지 않는다. 초점을 가진 비선택 행 자체가 알아보기 결과로 숨었을 때만 8절 규칙에 따라 스크롤 없이 가장 가까운 보이는 체크박스로 초점을 옮긴다.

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
| **`ready`** *(작품이 `0`개에서 `1`개 이상으로 처음 진입, 선택 가능한 작품 1개 이상)* | **첫 번째 선택 가능한 작품의 체크박스** | 열리자마자 `Space`로 고르고 화살표로 훑어 내려갈 수 있으며, `Tab` 한 번으로 목록을 지나 바닥글로 이동한다. 이후 추가 페이지가 도착할 때는 초점을 다시 옮기지 않는다. |
| **`ready`** *(모든 작품이 이미 대기열에 있어 선택 불가)* | 바닥글 **`닫기`** *(또는 **`이 목록 건너뛰기`**)* | 활성 체크박스가 없으므로 바로 닫거나 다음 목록으로 넘길 수 있게 한다. |
| **`hold_clearance`** *(작품 0개)* | 본문 보안 인증 동작 버튼 (`인증 창 열기` 등) | 바로 `Enter`로 인증 창을 열거나 앞으로 가져올 수 있다. *(작품 1개 이상일 때 중간 보류가 생겨도 바깥 초점은 뺏지 않는다.)* |
| **`hold_network`** *(작품 0개)* | 모달 컨테이너 (`role="dialog"`, `tabIndex={-1}`) | 본문에 동작 버튼이 없으며, 실수 `Enter`로 닫히지 않게 한다. |
| **`hold_rate_limit`** *(#46, 작품 0개)* | 모달 컨테이너 (`role="dialog"`, `tabIndex={-1}`) | 본문에 동작 버튼이 없으며, 실수 `Enter`로 닫히지 않게 한다. 남은 시간이 줄어들 때 초점을 다시 옮기지 않는다. |
| **`empty`** *(작품 0개)* | 바닥글 **`닫기`** *(또는 **`이 목록 건너뛰기`**)* | 추가할 작품이 없으므로 바로 닫거나 다음 목록으로 넘긴다. *(2페이지 이상 주소에서도 실수 `Enter`로 범위 실행이 되지 않게 닫기에 둔다.)* |
| **`error`** *(`site_layout_changed` 포함, 작품 0개)* | 본문 **`다시 시도`** 버튼 | 오류를 들은 뒤 바로 재시도할 수 있다. *(작품 1개 이상일 때 중간 실패가 나도 바깥 초점은 뺏지 않는다.)* |
| **`submitting` / 추가 실패** | 바닥글 추가 버튼 유지 (`aria-disabled="true"`) | 대기 중 초점 유실을 막고, 실패 시 바로 재시도할 수 있다. 오류 `×` 클릭 시에도 추가 버튼으로 복귀. |
| **모달 완전 닫힘** | 메인 창 `#article-url-input` | `inert` 해제 후 다음 URL을 바로 입력할 수 있게 한다. |

#### 모으기 상태 변화로 초점을 가진 버튼이 사라질 때의 초점 이동 (#17)

초점이 모으기 상태 줄 바깥(체크박스·선택 줄·바닥글)에 있었으면 상태를 바꿔도 초점을 뺏지 않는다. **초점이 사라진 버튼(또는 닫힌 범위 폼) 안에 있었을 때만** 아래 규칙으로 옮긴다.

| 초점이 있던 곳 | 바뀐 상태 | 초점 이동 대상 |
| --- | --- | --- |
| **`불러오기 멈추기`** | `batch_paused` 또는 `stopped` | **`페이지 {count}개 더 불러오기`** |
| **`불러오기 멈추기`** | `page_error` | **`{failedPage}페이지부터 다시 불러오기`** |
| **`불러오기 멈추기`** | `complete` 또는 `range_complete` | **`1페이지부터 불러오기`** *(없으면 작품 목록 활성 체크박스 `stop`, 선택 불가 시 `닫기`/`이 목록 건너뛰기`)* |
| **`불러오기 멈추기`** | `page_hold_*` | 인라인 보류 배너 안 **`불러오기 멈추기`** 유지 |
| **`페이지 {count}개 더 불러오기`** · **`{failedPage}페이지부터 다시 불러오기`** · **`1페이지부터 불러오기`** | `collecting` | **`불러오기 멈추기`** |
| **인라인 보류 배너 보안 인증 버튼** | 보류 해제 → `collecting` *(또는 즉시 종료)* | **`불러오기 멈추기`** *(즉시 종료 시 위 `불러오기 멈추기` 규칙 적용)* |
| **`페이지 범위`** 버튼 | 인라인 범위 폼 열림 | **`#listing-range-start`** *(기존 값 전체 선택)* |
| **인라인 범위 폼 내부** | `취소`·`Escape`로 폼 닫힘 / 유효 제출로 `collecting` 진입 | 닫힘 → **`페이지 범위`** 버튼 / 실행 → **`불러오기 멈추기`** *(이미 모두 읽은 범위면 `페이지 범위` 버튼)* |

#### 언어 거르기 · 알아보기 상태 변화로 초점 대상이 사라질 때 (`제안(#18)`)

초점이 언어 거르기·알아보기 줄이나 숨는 행 바깥에 있었으면 상태를 바꿔도 초점을 뺏지 않는다. **초점이 사라진 요소 안에 있었을 때만** 아래 규칙으로 옮기며, 배경 알아보기 결과로 옮길 때는 `{ preventScroll: true }`를 적용해 보고 있던 위치를 유지한다.

| 초점이 있던 곳 | 바뀐 상태 | 초점 이동 대상 |
| --- | --- | --- |
| **`언어 알아보기 ({n})`** · **`실패 {n}개 다시 알아보기`** | 알아보기 시작 (`resolving`) | **`알아보기 취소`** |
| **`알아보기 취소`** *(언어 상태 줄 또는 알아보기 보류 배너)* | 취소됨 또는 끝남 — `Unknown > 0` 남음 | **`언어 알아보기 ({n})`** |
| **`알아보기 취소`** *(언어 상태 줄 또는 알아보기 보류 배너)* | 취소됨 또는 끝남 — `Unknown === 0`, `Failed > 0` | **`실패 {n}개 다시 알아보기`** |
| **`알아보기 취소`** *(언어 상태 줄 또는 알아보기 보류 배너)* | 모두 끝남(`Unknown === 0`, `Failed === 0`) | 언어 필터 **`전체`** 버튼 *(없으면 작품 목록 활성 체크박스 `stop`, 선택 불가 시 `닫기`/`이 목록 건너뛰기`)* |
| **`알아보기 취소`** *(통합 보류 배너에서 클릭, 쪽 모으기 보류 유지)* | 알아보기만 취소됨 | 보류 배너 안 **`불러오기 멈추기`** |
| **`불러오기 멈추기`** *(통합 보류 배너에서 클릭, 알아보기 보류 유지)* | 쪽 모으기만 멈춤 | 모으기 상태 줄의 **`페이지 {count}개 더 불러오기`** *(기존 #17 규칙 유지)* |
| **알아보기 전용 보류 배너의 보안 인증 버튼** | 보류 해제 → 계속 알아보는 중 *(또는 즉시 종료)* | **`알아보기 취소`** *(즉시 종료 시 위 `알아보기 취소` 종료 규칙 적용)* |
| **`언어 모르는 작품도 선택`** 체크박스 | 마지막 미확인 작품이 `Known`이 되어 체크박스 숨김 | 언어 필터 **`전체`** 버튼 (`{ preventScroll: true }`) |
| **거르기 칩 클릭으로 기억하던 목록 정류장(`reached`)이 숨음** | 초점은 클릭한 칩에 유지 | 목록의 roving `tabIndex` 정류장(`stop`)만 가장 가까운 보이는 선택 가능 체크박스로 갱신 |
| **초점을 둔 비선택 작품 행 체크박스** | 알아보기 결과로 거르기에 맞지 않아 행이 숨김 | 가장 가까운 보이는 선택 가능 체크박스(`{ preventScroll: true }`; 없으면 **`전체`** 버튼 → `닫기`/`이 목록 건너뛰기`) |

### 키보드 조작 (`Space` 선택 포함)과 `Tab` 초점 가두기

모든 `Enter`·`Space`·`Escape` 핸들러에 한국어 IME 가드(`isComposing`: `event.isComposing || event.key === 'Process' || event.keyCode === 229`)와 연타 방지(`useRepeatGuard`)를 적용한다.

- **작품 목록 roving `tabIndex`:** 작품 40개를 지날 때 `Tab`을 최대 40번 누르지 않도록, 작품 목록 전체를 **`Tab` 정류장 1개**로 묶는다. 현재 활성 작품 체크박스 1개만 `tabIndex={0}`이고 나머지 체크박스는 `tabIndex={-1}`이다(`Dialog`의 초점 가두기 `:is(button, input):enabled:not([tabindex="-1"])`가 자동으로 활성 체크박스 1개만 포함한다). 화살표·`Home`·`End`나 포인터로 다른 선택 가능한 작품으로 옮기면 그 작품이 활성 정류장이 되며, `Tab`으로 목록을 벗어났다가 다시 돌아오면 **마지막에 있던 작품**에 초점이 간다(그사이 그 작품이 대기열에 들어가 `disabled`가 되었으면 가장 가까운 다음·이전 선택 가능한 작품으로 옮긴다).

| 키 | 위치 | 동작 |
| --- | --- | --- |
| **`Space`** | 작품 체크박스 | 해당 작품을 즉시 선택·해제한다(네이티브 체크박스 동작). |
| **`Enter`** | 작품 체크박스 | 아무 동작도 하지 않는다(체크 전환 의도로 `Enter`를 눌렀을 때 의도치 않게 추가되는 일을 막는다). |
| **`ArrowDown` / `ArrowUp`** | 작품 체크박스 | 다음·이전 선택 가능한 작품 체크박스로 초점과 활성 정류장(`tabIndex={0}`)을 옮기고 보이게 스크롤한다(끝에서는 이동하지 않음; 이미 대기열에 있는 `disabled` 항목은 건너뜀). |
| **`Home` / `End`** | 작품 체크박스 | 첫 번째·마지막 선택 가능한 작품 체크박스로 초점과 활성 정류장(`tabIndex={0}`)을 옮긴다. |
| **`Tab` / `Shift+Tab`** | 모달 안 어디서나 | 모달 안 활성 정류장 사이를 순환한다(`×` → `새 작품 모두 선택` → `모두 해제` → 모으기 상태 줄의 활성 버튼·입력란(`불러오기 멈추기` / `페이지 {count}개 더 불러오기` / `1페이지부터 불러오기`·`페이지 범위` 또는 범위 폼 4개 / `{page}페이지부터 다시 불러오기` / 인라인 보류 보안 인증 버튼·`불러오기 멈추기`·*(통합 보류 시)* `알아보기 취소`) → **언어 거르기 · 알아보기 줄(`전체` → 보이는 언어 칩들 → `언어 {n}개 더 보기`/`접기` → `언어 모르는 작품도 선택` 체크박스 → 알아보기 보류 보안 인증 버튼 → `언어 알아보기`/`알아보기 취소`/`실패 {n}개 다시 알아보기`)** → **작품 목록의 활성 체크박스 1개** *(또는 보이는 작품 0개 시 `거르기 해제`)* → 추가 오류 `×` → `남은 목록 모두 닫기` → `닫기`/`이 목록 건너뛰기` → `작품 {count}개 추가`). |
| **`Enter`** | `#listing-range-start`, `#listing-range-end` | IME 비조합 시 범위 입력을 검증하고 유효하면 불러오기를 시작한다. |
| **`Escape`** | 모달 안 어디서나 | `submitting` 중에는 무시. 인라인 `페이지 범위` 폼이 열려 있으면 모달을 닫지 않고 폼만 닫아 `페이지 범위` 버튼으로 초점을 되돌린다. 그 외에는 남은 목록이 있으면 `이 목록 건너뛰기`, 단일·마지막 목록이면 모달 닫기. |

### 스크린 리더와 단일 공유 알림 영역 조율

앱 전체의 단일 숨김 polite 영역(`<div role="status" aria-live="polite" aria-atomic="true" class="sr-only">`) 하나만 유지하며, 모달 안에 별도의 `role="status"`를 두지 않는다. **여러 페이지를 모으는 동안 페이지가 한 장 도착할 때마다 읽지 않으며, 언어를 알아보는 동안 작품이 하나씩 밝혀질 때마다도 읽지 않는다.**

- **모달이 열린 동안:** `clearance.pauseNews()`·`downloader.pauseJobNews()`로 메인 창 진행률 틱을 버리고 완료·실패·보류 전환을 지연 큐에 모은다.
- **모달 안에서 바로 알리는 변화 (공유 `role="status"` 1회 발화):**
  - 첫 페이지 도착(작품 0개 → 1개 이상):
    - 1페이지만 있는 목록(`complete`) → 기존 `sr.listingLoaded` (`목록을 불러왔습니다. 작품 {total}개 중 {selected}개가 선택되었습니다.`)
    - 뒤쪽 페이지를 이어서 모으기 시작(`collecting`) → `sr.listingCollectingStarted` (`목록을 불러오는 중입니다. 작품 {total}개 중 {selected}개가 선택되었습니다. 나머지 페이지를 이어서 불러옵니다.`)
    - 2페이지 이상 주소의 단일 페이지 완료(`single_page`) → `sr.listingSinglePageLoaded` (`{page}페이지를 불러왔습니다. 작품 {total}개 중 {selected}개가 선택되었습니다. 1페이지부터 또는 페이지 범위를 정해 더 불러올 수 있습니다.`)
    - 설정값이 `1`페이지여서 첫 페이지 후 곧바로 `batch_paused` → 아래 `sr.listingBatchPaused`
  - 추가 모으기 시작(`페이지 {count}개 더 불러오기`·`1페이지부터 불러오기`·`페이지 범위` 실행·`{page}페이지부터 다시 불러오기`) → `sr.listingMoreStarted` (`페이지를 더 불러오는 중입니다.`)
  - 사용자가 `불러오기 멈추기`로 멈춤(`stopped`) → `sr.listingStopped` (`페이지 불러오기를 멈췄습니다. {pages}페이지, 작품 {total}개 중 {selected}개가 선택되었습니다.`) *(추가·닫기·건너뛰기 때문에 자동으로 멈출 때는 읽지 않는다.)*
  - 설정한 페이지 수까지 읽어 멈춤(`batch_paused`) → `sr.listingBatchPaused` (`{pages}페이지를 불러왔습니다. 작품 {total}개 중 {selected}개가 선택되었습니다. 다음 페이지를 더 불러올 수 있습니다.`)
  - 여러 페이지 모으기가 목록 끝에 도달(`complete`) → `sr.listingCompleted` (`목록의 끝까지 모두 불러왔습니다. {pages}페이지, 작품 {total}개 중 {selected}개가 선택되었습니다.`)
  - 지정한 페이지 범위 완료(`range_complete`) → `sr.listingRangeCompleted` (`지정한 페이지 범위를 모두 불러왔습니다. {pages}페이지, 작품 {total}개 중 {selected}개가 선택되었습니다.`)
  - 결과 없음(`empty`) → `표시할 작품이 없습니다.`
  - 일괄 선택·해제(`새 작품 모두 선택`, `모두 해제`) → 거르지 않을 때는 기존 `작품 {total}개 중 {selected}개 선택됨.` *(더 불러올 페이지가 남아 있는 상태에서 `모두 해제`는 `sr.listingDeselectedAllMore`)*. **거르는 중에는** `새 작품 모두 선택` → `보이는 작품 {visible}개 중 {selected}개 선택됨.`, `모두 해제` → `숨은 작품을 포함해 모든 선택을 해제했습니다.` *(더 불러올 페이지가 남아 있으면 `이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.` 이어 붙임)*. 개별 체크박스 전환은 네이티브 체크박스 상태 낭독에 맡겨 중복하지 않는다.
  - **언어 거르기 · `언어 모르는 작품도 선택` (`제안(#18)`):**
    - 언어 칩을 눌러 거르기 적용·변경 → `sr.listingFilterApplied` (`언어 거르기를 적용했습니다. 보이는 작품 {visible}개 중 {selected}개 선택됨, {hidden}개 숨김.`, 보이는 작품 0개면 `sr.listingFilterEmpty` `선택한 언어에 해당하는 작품이 없습니다. {hidden}개 숨김.`). *(페이지 추가나 알아보기 진행으로 건수가 바뀔 때는 다시 읽지 않는다.)*
    - `전체` 또는 마지막 언어 칩 해제·`거르기 해제`로 거르기 풀기 → `sr.listingFilterCleared` (`언어 거르기를 풀었습니다. 작품 {total}개 중 {selected}개 선택됨.`).
    - `언어 모르는 작품도 선택` 전환 → `sr.listingFilteredSelectionChanged` (`보이는 작품 {visible}개 중 {selected}개 선택됨.`).
  - **언어 알아보기 시작 · 끝 · 취소 (`제안(#18)`):**
    - `언어 알아보기 ({n})` 또는 `실패 {n}개 다시 알아보기` 시작 → `sr.listingResolveStarted` (`작품 {count}개의 언어를 알아보는 중입니다.`).
    - 알아보기 끝(정상 완료) → 결과에 따라 1회 읽음: 모두 확인됨(`sr.listingResolveCompletedAll`), 언어 없음 포함·실패 없음(`sr.listingResolveCompletedNoLang`), 실패 포함(`sr.listingResolveCompletedFailed` 또는 언어 없음 함께 시 `sr.listingResolveCompletedMixed`).
    - `알아보기 취소` 클릭 → `sr.listingResolveCancelled` (`언어 알아보기를 취소했습니다. 확인됨 {resolved}개, 미확인 {remaining}개입니다.`). *(추가·닫기·건너뛰기로 자동 취소될 때는 읽지 않는다.)*
  - 여러 목록에서 다음 목록으로 이동:
    - 앞선 목록 추가 후 이동 → `작품 {added}건을 추가했습니다. 다음 목록을 불러오는 중입니다. ({current} / {total})`
    - 앞선 목록 건너뛰기 후 이동 → `다음 목록을 불러오는 중입니다. ({current} / {total})`
  - 모달 안 보류 · 요청 제한 대기 발생·해제(작품 0개 중앙 상자와 작품 1개 이상 인라인 배너 공통) → 쪽 모으기만 활성일 때는 기존 `sr.listingHold*`, **언어 알아보기만 활성일 때는** `sr.listingResolveHold*`, **둘 다 활성일 때는** `sr.listingBothHold*`를 1회 읽는다(`sr.listingHoldClearanceRejected`는 문구가 공통이므로 그대로 재사용한다). 이미 같은 종류의 보류가 안내된 상태에서 다른 작업을 시작하거나 멈춰도 보류를 중복 낭독하지 않는다.
    - 요청 제한 대기 상자·배너 본체와 남은 시간 문단에는 `aria-live`를 붙이지 않는다. 상자·배너가 새로 나타날 때(`3초` 초과) 시작 시점의 남은 시간과 함께 해당 `HoldRateLimit` 알림을 1회만 읽고, 남은 시간이 줄거나 `곧 ...`으로 바뀌거나 대기가 늘어나도 다시 읽지 않는다.
    - 대기가 끝나고 아직 진행 중이면 해당 `HoldCleared` 알림을 1회 읽는다. 대기가 끝남과 동시에 작업이 완료·묶음 멈춤·실패에 도달하면 해당 결과 알림이 대신 알리고, 사용자가 멈추거나 취소하거나 창을 닫거나 건너뛴 경우에는 읽지 않는다.
    - `hold_clearance`·`hold_network`와 겹칠 때는 화면에 실제로 보이는 상자·배너 전환만 알린다(`hold_rate_limit` → 보류는 새 보류 알림만, 보류 → `hold_rate_limit`는 `HoldRateLimit`만 1회, 보류 중 가려진 요청 제한 변화는 읽지 않음).
  - 모달 안 보안 인증 확인 실패(`ClearanceStatus.state === 'failed'`) → 기존 `sr.clearanceFailed` (`보안 인증 확인 실패: {message}`).
- **`role="alert"` 전용 대상(공유 `role="status"`와 중복 금지):** 목록 초기 읽기 실패(`#listing-load-error`, `site_layout_changed` 포함), 중간 페이지 실패(`#listing-page-error`), 페이지 범위 입력 검증 오류(`#listing-range-error`), 선택 창 안 `open_clearance_window` 거부 오류(`#listing-clearance-open-error`), 작품 추가 실패(`#listing-add-error`).
- **모달이 완전히 닫힐 때:** **최종 통합 제출 요약 문구 → 지연된 보안 인증 알림 → 지연된 보류 알림 → 지연된 작업 알림** 순으로 `' '`로 이어 한 번에 읽고 `3초` 진행률 정숙 구간(`QUIET_WINDOW`)을 시작한다.

### 고대비(`forced-colors`), 모션 감소, 색 토큰

- **새 CSS 색 토큰 없음:** 기존 디자인 토큰(`main-window.md`, `settings.md`, `clearance.md`)만 재사용한다.
- **Windows 고대비 (`@media (forced-colors: active)`):**
  - `.dialog`(`2px solid CanvasText`), `.pill`(`1px solid ButtonText`), `.job-cover`(`border-color: CanvasText; background: Canvas;`, 대체 그림 `GrayText`, `img { opacity: 1; }`), `.callout`(`border-left: 3px solid ButtonText`)는 기존 규칙을 그대로 따른다.
  - 체크박스는 네이티브 `<input type="checkbox">`이므로 기존 `input:not([type='checkbox'], [type='radio'])` 규칙에 따라 시스템 고대비 표시를 유지한다. 페이지 범위 입력란(`#listing-range-start`, `#listing-range-end`)은 기존 텍스트 입력란 규칙(`1px solid ButtonText`, `aria-invalid="true"` 시 `border-width: 2px`)을 따른다.
  - 다시 받기 안내 줄(`.listing-redownload-notice`), 보류 안내 상자(`.listing-hold-box`), 모으기 상태 줄(`.listing-collection-bar`), 인라인 보류 배너(`.listing-page-hold`, `.listing-resolve-hold`), 언어 거르기 줄(`.listing-language-bar`)는 `border-color: CanvasText; background: Canvas; color: CanvasText;`를 적용하고, 인라인 페이지 실패 배너(`.listing-page-error`)는 `border-left: 3px solid ButtonText; border-bottom: 1px solid CanvasText; background: Canvas; color: CanvasText;`를 적용한다.
  - 선택된 언어 거르기 칩(`button.listing-lang-chip[aria-pressed='true']`)은 `queue-tabs > [aria-selected='true']`와 같게 `border-color: Highlight; background: Highlight; color: HighlightText; forced-color-adjust: none;`(내부 건수 `color: inherit`)를 적용해 비선택 칩(`1px solid ButtonText`)과 뚜렷하게 구분한다.
- **모션 감소 (`@media (prefers-reduced-motion: reduce)`):** 모달 열림·닫힘(`--duration-fast: 0ms`), 표지 전환(`--duration-fast: 0ms`), 언어 칩 상태 전환(`--duration-fast: 0ms`), 행의 `언어 확인 중...`과 상태 줄의 `언어 알아보는 중...` `.spinner` 회전 정지(`animation: none`)가 모두 기존 규칙대로 적용된다.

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
| `listing.deselectAllTooltip` *(확정(#17, 2026-12-31)에서 갱신)* | `선택한 작품을 모두 해제합니다.` | `모두 해제` `title` 툴팁 |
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

*(기존 키 재사용: `row.replaceBadge` `다시 받기`, `row.languageMissing` `알 수 없음`·`row.languageMissingAria` `언어: 알 수 없음`*(#18에서 목록 선택 창 행은 4가지 언어 상태 배지로 대체)*, `hold.*.title`, `clearance.action.*`, `action.errorDismissAria`, `sr.clearanceFailed`, `error.ipc.unavailable`, `failed.pathLabel`.)*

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

### 새로 추가하는 문구 (`확정(#17, 2026-12-31)`)

> **상태: 확정(#17, 2026-12-31).** 사용자 승인을 받았다.

| 키 | 한국어 문구 | 쓰는 곳 |
| --- | --- | --- |
| `listing.pages.collecting` | `{pages}페이지 불러옴 · {nextPage}페이지 불러오는 중...` | 모으기 상태 줄(일반 모으는 중) |
| `listing.pages.collectingRange` | `{pages}페이지 불러옴 (범위 {from}~{to}) · {nextPage}페이지 불러오는 중...` | 모으기 상태 줄(지정 범위 모으는 중) |
| `listing.pages.stopped` | `{pages}페이지 불러옴 · 불러오기 멈춤` | 모으기 상태 줄(사용자가 멈춤) |
| `listing.pages.stoppedRange` | `{pages}페이지 불러옴 (범위 {from}~{to}) · 불러오기 멈춤` | 모으기 상태 줄(지정 범위에서 사용자가 멈춤) |
| `listing.pages.batchPaused` | `{pages}페이지 불러옴 · 이어서 불러올 수 있음` | 모으기 상태 줄(설정한 페이지 수까지 읽어 멈춤) |
| `listing.pages.batchPausedRange` | `{pages}페이지 불러옴 (범위 {from}~{to}) · 이어서 불러올 수 있음` | 모으기 상태 줄(지정 범위에서 설정한 페이지 수까지 읽어 멈춤) |
| `listing.pages.complete` | `{pages}페이지 불러옴 · 목록 끝` | 모으기 상태 줄(목록의 끝까지 모음) |
| `listing.pages.rangeComplete` | `{pages}페이지 불러옴 · 지정 범위 완료` | 모으기 상태 줄(지정 범위만 끝까지 모음) |
| `listing.pages.singlePage` | `{page}페이지만 불러옴` | 모으기 상태 줄(2페이지 이상 주소 초기 상태) |
| `listing.pages.singlePageEmpty` | `{page}페이지에 작품 없음` | 모으기 상태 줄(2페이지 이상 주소의 첫 페이지가 비어 있을 때) |
| `listing.pages.stop` | `불러오기 멈추기` | 모으는 중·인라인 보류 배너의 멈추기 버튼 |
| `listing.pages.stopTooltip` | `지금 진행 중인 페이지 불러오기를 멈춥니다. 이미 불러온 작품과 선택은 그대로 남습니다.` | `불러오기 멈추기` `title` 툴팁 |
| `listing.pages.loadMore` | `페이지 {count}개 더 불러오기` | 멈춤·묶음 완료 후 이어서 모으기 버튼 |
| `listing.pages.loadMoreTooltip` | `아직 불러오지 않은 페이지부터 최대 {count}개를 이어서 불러옵니다.` | `페이지 {count}개 더 불러오기` `title` 툴팁 |
| `listing.pages.retryFrom` | `{page}페이지부터 다시 불러오기` | 중간 페이지 실패 인라인 배너의 재시도 버튼 |
| `listing.pages.loadAll` | `1페이지부터 불러오기` | 2페이지 이상 주소·지정 범위 완료 시 1페이지부터 모으기 버튼 |
| `listing.pages.loadAllTooltip` | `1페이지부터 최대 {count}페이지씩 불러옵니다. 이미 불러온 페이지와 작품 선택은 그대로 남습니다.` | `1페이지부터 불러오기` `title` 툴팁 |
| `listing.pages.rangeToggle` | `페이지 범위` | 인라인 페이지 범위 입력 폼 열기 버튼 |
| `listing.pages.rangeLabel` | `페이지 범위` | 인라인 페이지 범위 입력 폼 레이블 |
| `listing.pages.rangeStartAria` | `시작 페이지` | 범위 시작 입력란 `aria-label` |
| `listing.pages.rangeEndAria` | `끝 페이지` | 범위 끝 입력란 `aria-label` |
| `listing.pages.rangeStartPlaceholder` | `시작` | 범위 시작 입력란 `placeholder` |
| `listing.pages.rangeEndPlaceholder` | `끝` | 범위 끝 입력란 `placeholder` |
| `listing.pages.rangeUnit` | `페이지` | 범위 끝 입력란 뒤 단위 표시 |
| `listing.pages.rangeSubmit` | `불러오기` | 인라인 페이지 범위 폼 실행 버튼 |
| `listing.pages.rangeCancel` | `취소` | 인라인 페이지 범위 폼 닫기 버튼 |
| `listing.pages.rangeErrorEmpty` | `시작 페이지와 끝 페이지를 모두 입력해 주세요.` | 범위 입력 빈 값 오류(`role="alert"`) |
| `listing.pages.rangeErrorInvalid` | `페이지 번호는 1 이상의 숫자로 입력해 주세요.` | 범위 입력 0·음수·비숫자 오류(`role="alert"`) |
| `listing.pages.rangeErrorOrder` | `시작 페이지는 끝 페이지보다 클 수 없습니다.` | 범위 입력 시작 > 끝 오류(`role="alert"`) |
| `listing.pages.errorSummary` | `{page}페이지 불러오기 실패: {message}` | 중간 페이지 실패 인라인 배너 한국어 오류(`role="alert"`) |
| `listing.pages.holdProgress` | `{pages}페이지 불러옴 ({nextPage}페이지 대기 중)` | 인라인 보류·요청 제한 배너 제목 옆 진행 표시 |
| `listing.addWhileCollectingTooltip` | `불러오기를 멈추고 지금 선택한 작품만 추가합니다.` | 모으는 중·보류 대기 중 주요 추가 버튼 `title` 툴팁 |
| `sr.listingCollectingStarted` | `목록을 불러오는 중입니다. 작품 {total}개 중 {selected}개가 선택되었습니다. 나머지 페이지를 이어서 불러옵니다.` | 첫 페이지 도착 후 뒤쪽 페이지를 이어서 모으기 시작할 때 공유 `role="status"` |
| `sr.listingSinglePageLoaded` | `{page}페이지를 불러왔습니다. 작품 {total}개 중 {selected}개가 선택되었습니다. 1페이지부터 또는 페이지 범위를 정해 더 불러올 수 있습니다.` | 2페이지 이상 주소의 단일 페이지 완료 시 공유 `role="status"` |
| `sr.listingMoreStarted` | `페이지를 더 불러오는 중입니다.` | 다음 페이지·1페이지부터·범위·실패 페이지 재시도 시작 시 공유 `role="status"` |
| `sr.listingStopped` | `페이지 불러오기를 멈췄습니다. {pages}페이지, 작품 {total}개 중 {selected}개가 선택되었습니다.` | 사용자가 `불러오기 멈추기`를 눌렀을 때 공유 `role="status"` |
| `sr.listingBatchPaused` | `{pages}페이지를 불러왔습니다. 작품 {total}개 중 {selected}개가 선택되었습니다. 다음 페이지를 더 불러올 수 있습니다.` | 설정한 페이지 수까지 읽어 멈췄을 때 공유 `role="status"` |
| `sr.listingCompleted` | `목록의 끝까지 모두 불러왔습니다. {pages}페이지, 작품 {total}개 중 {selected}개가 선택되었습니다.` | 여러 페이지 모으기가 목록 끝에 도달했을 때 공유 `role="status"` |
| `sr.listingRangeCompleted` | `지정한 페이지 범위를 모두 불러왔습니다. {pages}페이지, 작품 {total}개 중 {selected}개가 선택되었습니다.` | 지정한 페이지 범위를 모두 읽었을 때 공유 `role="status"` |
| `sr.listingDeselectedAllMore` | `작품 {total}개 중 0개 선택됨. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.` | 더 불러올 페이지가 남아 있는 상태에서 `모두 해제`를 눌렀을 때 공유 `role="status"` |

### 기존 문구 변경 (`확정(#17, 2026-12-31)`)

| 키 | 기존 문구 *(확정(#16))* | 변경 문구 *(확정(#17, 2026-12-31))* | 이유 |
| --- | --- | --- | --- |
| `listing.deselectAllTooltip` | `선택한 작품을 모두 해제합니다.` | `선택한 작품을 모두 해제합니다. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.` | #17 계약 11의 해제 유지 규칙 안내 |

### 새로 추가하는 문구 (`제안(#18)`)

> **상태: 제안(#18, 2026-12-31).** 사용자 승인 뒤 확정해 `src/text.ts`에 반영한다.

| 키 | 한국어 문구 | 쓰는 곳 |
| --- | --- | --- |
| `listing.selectionFiltered` | `보이는 작품 {visible}개 중 {selected}개 선택 · {hidden}개 숨김` | 거르는 중 도구 줄 1행 선택 건수(다시 받기 없음) |
| `listing.selectionFilteredWithRedownload` | `보이는 작품 {visible}개 중 {selected}개 선택 (다시 받기 {redownload}개) · {hidden}개 숨김` | 거르는 중 도구 줄 1행 선택 건수(보이는 다시 받기 1개 이상, `다시 받기 {redownload}개`만 `--status-warn-text`) |
| `listing.selectNewFilteredTooltip` | `지금 거르기 조건에 맞는 새 작품만 선택합니다. 이미 받은 작품과 다운로드 작업에 있는 작품은 제외합니다.` | 거르는 중 `새 작품 모두 선택` `title` 툴팁 |
| `listing.deselectAllFilteredTooltip` | `숨은 작품을 포함해 선택한 작품을 모두 해제합니다. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.` | 거르는 중 `모두 해제` `title` 툴팁 |
| `listing.addWhileResolvingTooltip` | `언어 알아보기를 멈추고 지금 선택한 작품만 추가합니다.` | 알아보기만 진행·대기 중 추가 버튼 `title` 툴팁 |
| `listing.addWhileBusyTooltip` | `불러오기와 언어 알아보기를 멈추고 지금 선택한 작품만 추가합니다.` | 모으기와 알아보기가 함께 진행·대기 중 추가 버튼 `title` 툴팁 |
| `listing.badge.langUnknown` | `언어 미확인` | 행의 `Unknown` 언어 상태 배지 |
| `listing.badge.langUnknownAria` | `언어: 미확인` | 행의 `Unknown` 언어 상태 배지 `aria-label` |
| `listing.badge.langUnknownTooltip` | `목록에서 언어를 읽지 못했습니다. '언어 알아보기'로 확인할 수 있습니다.` | 행의 `Unknown` 언어 상태 배지 `title` 툴팁 |
| `listing.badge.langResolving` | `언어 확인 중...` | 행의 `Resolving` 언어 상태 배지 |
| `listing.badge.langResolvingAria` | `언어: 확인 중` | 행의 `Resolving` 언어 상태 배지 `aria-label` |
| `listing.badge.langResolvingTooltip` | `작품 페이지에서 언어를 확인하는 중입니다.` | 행의 `Resolving` 언어 상태 배지 `title` 툴팁 |
| `listing.badge.langNone` | `언어 없음` | 행의 `Unavailable`(문서에 언어 없음) 배지 |
| `listing.badge.langNoneAria` | `언어: 정보 없음` | 행의 `Unavailable`(문서에 언어 없음) 배지 `aria-label` |
| `listing.badge.langNoneTooltip` | `작품 페이지에도 언어 정보가 없습니다.` | 행의 `Unavailable`(문서에 언어 없음) 배지 `title` 툴팁 |
| `listing.badge.langFailed` | `언어 확인 실패` | 행의 `Unavailable`(요청 실패) 배지 |
| `listing.badge.langFailedAria` | `언어: 확인 실패` | 행의 `Unavailable`(요청 실패) 배지 `aria-label` |
| `listing.badge.langFailedTooltip` | `언어를 확인하지 못했습니다. 다시 시도할 수 있습니다.` | 행의 `Unavailable`(요청 실패, 상세 오류 없음) `title` 툴팁 |
| `listing.badge.langFailedReasonTooltip` | `언어를 확인하지 못했습니다: {message}` | 행의 `Unavailable`(요청 실패, `EngineError` 매핑 문구 있음) `title` 툴팁 |
| `listing.badge.pinnedSelected` | `다른 언어 · 선택 유지` | 거르는 중 직접 고른 작품이 다른 언어로 밝혀져 선택된 채 남을 때의 행 배지 |
| `listing.badge.pinnedSelectedTooltip` | `선택한 언어와 다르지만 직접 선택해 두어 그대로 남겼습니다. 거르기를 바꾸면 새 조건을 따릅니다.` | `다른 언어 · 선택 유지` 배지 `title` 툴팁 |
| `listing.badge.pinnedUnchecked` | `다른 언어` | 위 행의 체크를 거르기 변경 전에 직접 풀었을 때의 행 배지 |
| `listing.badge.pinnedUncheckedTooltip` | `선택한 언어와 다르지만 지금 거르기를 바꾸기 전까지 자리를 유지합니다.` | `다른 언어` 배지 `title` 툴팁 |
| `listing.lang.label` | `언어` | 도구 줄 3행 언어 거르기 레이블 |
| `listing.lang.groupAria` | `언어 거르기` | 언어 거르기 칩 묶음(`role="group"`) `aria-label` |
| `listing.lang.all` | `전체` | 언어 거르기 해제·전체 보기 토글 버튼 |
| `listing.lang.chipTooltip` | `선택한 언어의 작품만 봅니다. 여러 언어를 함께 고를 수 있습니다.` | 언어 거르기 칩 `title` 툴팁 |
| `listing.lang.countSr` | `개` | 언어 거르기 칩 숫자 뒤 `.sr-only` 단위 |
| `listing.lang.more` | `언어 {count}개 더 보기` | 언어가 8개 이상일 때 접힌 언어 펼치기 버튼 |
| `listing.lang.less` | `접기` | 펼친 언어 목록 접기 버튼 |
| `listing.lang.emptyTitle` | `선택한 언어에 해당하는 작품이 없습니다` | 거른 결과 보이는 작품이 0개일 때 방어적 빈 상태 제목 |
| `listing.lang.clearFilter` | `거르기 해제` | 위 빈 상태의 거르기 해제 버튼 |
| `listing.lang.stateKnown` | `언어 확인됨 {count}` | 언어 상태 요약(`Known > 0`, 모르는 작품 줄 표시 시) |
| `listing.lang.stateUnknown` | `미확인 {count}` | 언어 상태 요약(`Unknown > 0`) |
| `listing.lang.stateResolving` | `확인 중 {count}` | 언어 상태 요약(`Resolving > 0`) |
| `listing.lang.stateUnavailable` | `확인 불가 {count}` | 언어 상태 요약(`Unavailable > 0`) |
| `listing.lang.includeUnknown` | `언어 모르는 작품도 선택` | `[Include unknown languages]` 체크박스 레이블 |
| `listing.lang.includeUnknownTooltip` | `언어로 거를 때 언어를 확인하지 못한 새 작품도 자동으로 선택합니다. 직접 고른 작품은 이 설정과 관계없이 유지됩니다.` | `언어 모르는 작품도 선택` `title` 툴팁 |
| `listing.lang.resolve` | `언어 알아보기 ({count})` | `Unknown` 작품 알아보기 시작 버튼 |
| `listing.lang.resolveTooltip` | `언어가 확인되지 않은 작품 {count}개에서 언어를 알아봅니다.` | `언어 알아보기 ({count})` `title` 툴팁 |
| `listing.lang.retryFailed` | `실패 {count}개 다시 알아보기` | 요청 실패 `Unavailable` 작품만 재시도 버튼 |
| `listing.lang.retryFailedTooltip` | `언어를 확인하지 못한 작품 {count}개를 다시 알아봅니다.` | `실패 {count}개 다시 알아보기` `title` 툴팁 |
| `listing.lang.resolvingProgress` | `언어 알아보는 중... ({done} / {total})` | 알아보기 진행 중 상태 표시 |
| `listing.lang.cancelResolve` | `알아보기 취소` | 알아보기 진행 중·보류 배너의 취소 버튼 |
| `listing.lang.cancelResolveTooltip` | `진행 중인 언어 알아보기를 취소합니다. 이미 확인한 언어는 남습니다.` | `알아보기 취소` `title` 툴팁 |
| `listing.lang.resolveDoneAll` | `언어 확인 완료 ({count}개 확인됨)` | 알아보기 완료(모두 `Known`이 되었을 때) |
| `listing.lang.resolveDone` | `확인 완료` | 알아보기 완료(실패 없음, `언어 없음` 남음) |
| `listing.lang.resolveDoneFailed` | `확인 완료 · {count}개 실패` | 알아보기 완료(실패 1개 이상) |
| `listing.lang.resolveCancelled` | `확인 취소됨` | 사용자가 알아보기를 취소한 뒤 상태 표시 |
| `listing.resolveHold.progress` | `언어 알아보기 ({done} / {total}) 대기 중` | 알아보기 전용·통합 보류 배너의 진행 표시 |
| `listing.resolveHold.clearance.body` | `사이트에서 보안 인증을 요청해 언어 알아보기를 진행하지 못하고 있습니다. 인증을 마치면 자동으로 이어갑니다.` | 알아보기 전용 보안 인증 보류(`rejected: false`, 창 미열림) 본문 |
| `listing.resolveHold.clearanceVerifying.body` | `열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 언어 알아보기를 자동으로 이어갑니다.` | 알아보기 전용 보안 인증 보류(`verifying`) 본문 |
| `listing.resolveHold.clearanceChecking.body` | `보안 인증 결과를 확인하는 중입니다. 통과하면 언어 알아보기를 자동으로 이어갑니다.` | 알아보기 전용 보안 인증 보류(`checking`) 본문 |
| `listing.resolveHold.clearanceRejected.body` | `보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 언어 알아보기를 자동으로 이어갑니다.` | 알아보기 전용 보안 인증 보류(`rejected: true`) 본문 |
| `listing.resolveHold.network.body` | `서버 연결이 계속 실패해 언어 알아보기를 진행하지 못하고 있습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어갑니다.` | 알아보기 전용 연결 보류 본문 |
| `listing.resolveHold.rateLimit.body` | `약 {remaining} 후 언어 알아보기를 자동으로 이어갑니다.` | 알아보기 전용 요청 제한 대기(남은 시간 `> 0`) 본문 |
| `listing.resolveHold.rateLimit.bodySoon` | `곧 언어 알아보기를 자동으로 이어갑니다.` | 알아보기 전용 요청 제한 대기(`0초` 도달 직후) 본문 |
| `listing.bothHold.clearance.body` | `사이트에서 보안 인증을 요청해 목록 불러오기와 언어 알아보기를 진행하지 못하고 있습니다. 인증을 마치면 자동으로 이어집니다.` | 통합 보안 인증 보류(`rejected: false`, 창 미열림) 본문 |
| `listing.bothHold.clearanceVerifying.body` | `열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 목록 불러오기와 언어 알아보기가 자동으로 이어집니다.` | 통합 보안 인증 보류(`verifying`) 본문 |
| `listing.bothHold.clearanceChecking.body` | `보안 인증 결과를 확인하는 중입니다. 통과하면 목록 불러오기와 언어 알아보기가 자동으로 이어집니다.` | 통합 보안 인증 보류(`checking`) 본문 |
| `listing.bothHold.clearanceRejected.body` | `보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 목록 불러오기와 언어 알아보기가 자동으로 이어집니다.` | 통합 보안 인증 보류(`rejected: true`) 본문 |
| `listing.bothHold.network.body` | `서버 연결이 계속 실패해 목록 불러오기와 언어 알아보기를 진행하지 못하고 있습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.` | 통합 연결 보류 본문 |
| `listing.bothHold.rateLimit.body` | `약 {remaining} 후 목록 불러오기와 언어 알아보기를 자동으로 이어갑니다.` | 통합 요청 제한 대기(남은 시간 `> 0`) 본문 |
| `listing.bothHold.rateLimit.bodySoon` | `곧 목록 불러오기와 언어 알아보기를 자동으로 이어갑니다.` | 통합 요청 제한 대기(`0초` 도달 직후) 본문 |
| `sr.listingFilterApplied` | `언어 거르기를 적용했습니다. 보이는 작품 {visible}개 중 {selected}개 선택됨, {hidden}개 숨김.` | 언어 거르기 적용·변경 시 공유 `role="status"` |
| `sr.listingFilterEmpty` | `선택한 언어에 해당하는 작품이 없습니다. {hidden}개 숨김.` | 거른 결과 보이는 작품 0개일 때 공유 `role="status"` |
| `sr.listingFilterCleared` | `언어 거르기를 풀었습니다. 작품 {total}개 중 {selected}개 선택됨.` | 언어 거르기 해제 시 공유 `role="status"` |
| `sr.listingFilteredSelectionChanged` | `보이는 작품 {visible}개 중 {selected}개 선택됨.` | 거르는 중 `새 작품 모두 선택`·`언어 모르는 작품도 선택` 전환 시 공유 `role="status"` |
| `sr.listingFilteredDeselectedAll` | `숨은 작품을 포함해 모든 선택을 해제했습니다.` | 거르는 중 `모두 해제`(남은 페이지 없음) 시 공유 `role="status"` |
| `sr.listingFilteredDeselectedAllMore` | `숨은 작품을 포함해 모든 선택을 해제했습니다. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.` | 거르는 중 `모두 해제`(남은 페이지 있음) 시 공유 `role="status"` |
| `sr.listingResolveStarted` | `작품 {count}개의 언어를 알아보는 중입니다.` | 알아보기·실패 재시도 시작 시 공유 `role="status"` |
| `sr.listingResolveCompletedAll` | `언어 알아보기를 마쳤습니다. 작품 {resolved}개의 언어를 확인했습니다.` | 알아보기 완료(모두 확인됨) 시 공유 `role="status"` |
| `sr.listingResolveCompletedNoLang` | `언어 알아보기를 마쳤습니다. 확인됨 {resolved}개, 언어 없음 {noLanguage}개입니다.` | 알아보기 완료(실패 없음, 언어 없음 있음) 시 공유 `role="status"` |
| `sr.listingResolveCompletedFailed` | `언어 알아보기를 마쳤습니다. 확인됨 {resolved}개, 실패 {failed}개입니다. 실패한 작품은 다시 알아볼 수 있습니다.` | 알아보기 완료(실패 있음, 언어 없음 없음) 시 공유 `role="status"` |
| `sr.listingResolveCompletedMixed` | `언어 알아보기를 마쳤습니다. 확인됨 {resolved}개, 언어 없음 {noLanguage}개, 실패 {failed}개입니다. 실패한 작품은 다시 알아볼 수 있습니다.` | 알아보기 완료(언어 없음·실패 모두 있음) 시 공유 `role="status"` |
| `sr.listingResolveCancelled` | `언어 알아보기를 취소했습니다. 확인됨 {resolved}개, 미확인 {remaining}개입니다.` | 사용자가 `알아보기 취소` 클릭 시 공유 `role="status"` |
| `sr.listingResolveHoldClearance` | `보안 인증이 필요해 언어 알아보기를 보류했습니다. 인증 창을 열어 주세요.` | 알아보기 전용 보안 인증 보류 진입 시 공유 `role="status"` |
| `sr.listingResolveHoldNetwork` | `서버 연결이 계속 실패해 언어 알아보기를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요.` | 알아보기 전용 연결 보류 진입 시 공유 `role="status"` |
| `sr.listingResolveHoldRateLimit` | `서버 요청 제한으로 대기 중입니다. 약 {remaining} 후 언어 알아보기를 자동으로 이어갑니다.` | 알아보기 전용 요청 제한 대기 표시 시 공유 `role="status"` 1회 |
| `sr.listingResolveHoldCleared` | `언어 알아보기를 이어가는 중입니다.` | 알아보기 전용 보류·대기 해제 후 계속 진행 중일 때 공유 `role="status"` |
| `sr.listingBothHoldClearance` | `보안 인증이 필요해 목록 불러오기와 언어 알아보기를 보류했습니다. 인증 창을 열어 주세요.` | 통합 보안 인증 보류 진입 시 공유 `role="status"` |
| `sr.listingBothHoldNetwork` | `서버 연결이 계속 실패해 목록 불러오기와 언어 알아보기를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요.` | 통합 연결 보류 진입 시 공유 `role="status"` |
| `sr.listingBothHoldRateLimit` | `서버 요청 제한으로 대기 중입니다. 약 {remaining} 후 목록 불러오기와 언어 알아보기를 자동으로 이어갑니다.` | 통합 요청 제한 대기 표시 시 공유 `role="status"` 1회 |
| `sr.listingBothHoldCleared` | `목록 불러오기와 언어 알아보기를 이어가는 중입니다.` | 통합 보류·대기 해제 후 계속 진행 중일 때 공유 `role="status"` |

*(기존 키 재사용: `listing.hold.clearanceFailed.body`, `sr.listingHoldClearanceRejected`, `hold.*.title`, `clearance.action.*`.)*

### 기존 문구 변경 (`제안(#18)`)

| 자리 | 기존 사용 문구 *(확정(#16))* | 변경 문구 *(제안(#18))* | 이유 |
| --- | --- | --- | --- |
| 목록 선택 창 행의 언어 배지(`missing`) | `row.languageMissing` (`알 수 없음`, `aria-label="언어: 알 수 없음"`) | 상태별 4종: `언어 미확인` / `언어 확인 중...` / `언어 없음` / `언어 확인 실패` | #18 계약 1의 네 가지 언어 상태(`Known`, `Unknown`, `Resolving`, `Unavailable`)를 행에서 서로 구별하기 위함. 메인 대기열 작업 행의 `row.languageMissing`(`알 수 없음`)은 그대로 유지한다. |

---

## 10. 와이어프레임

### 기본 창(`860 × 620`, 모달 `760 × 588`) — 언어 거르기와 알아보기 네 가지 상황 (`제안(#18)`)

```text
(1) 거르지 않은 보통 목록 (모두 Known — 언어 줄 1줄만 가볍게 표시)
+----------------------------------------------------------------------------+
| 목록 선택                                                              [X] |
| 작가 · https://hentaipaw.com/artists/1234                                  |
+----------------------------------------------------------------------------+
| 작품 40개 중 36개 선택                   [ 새 작품 모두 선택 ] [ 모두 해제 ]|
| -------------------------------------------------------------------------- |
| 1페이지 불러옴 · 목록 끝                                                   |
| -------------------------------------------------------------------------- |
| 언어  [*전체*]  [일본어 22]  [한국어 13]  [영어 5]                         |
+----------------------------------------------------------------------------+
| [v] [48x68] 봄날의 스케치북 (Korean Title Verbatim)                      |^|
|     [표지 ] [한국어]  #984210                                            | |
|--------------------------------------------------------------------------| |
| [v] [48x68] 夜のスケッチ集 (Japanese Title Verbatim)                     | |
|     [표지 ] [일본어]  #984195                                            |v|
+----------------------------------------------------------------------------+
|                                                 [ 닫기 ] [ 작품 36개 추가 ] |
+----------------------------------------------------------------------------+

(2) 거른 상태에서 언어를 모르는 작품이 있음 (한국어 선택, 기본 포함 꺼짐)
+----------------------------------------------------------------------------+
| 보이는 작품 17개 중 12개 선택 · 23개 숨김 [ 새 작품 모두 선택 ] [ 모두 해제 ]|
| -------------------------------------------------------------------------- |
| 1페이지 불러옴 · 목록 끝                                                   |
| -------------------------------------------------------------------------- |
| 언어  [전체]  [일본어 20]  [*한국어 13*]  [영어 3]                         |
| 언어 확인됨 36 · 미확인 4   [ ] 언어 모르는 작품도 선택   [ 언어 알아보기 (4) ]|
+----------------------------------------------------------------------------+
| [v] [48x68] 봄날의 스케치북                                              |^|
|     [표지 ] [한국어]  #984210                                            | |
|--------------------------------------------------------------------------| |
| [ ] [48x68] Untitled Sketchbook (국기 없음 — 선택 안 된 채로 표시)        | |
|     [표지 ] [언어 미확인]  #984205                                       |v|
+----------------------------------------------------------------------------+
|                                                 [ 닫기 ] [ 작품 12개 추가 ] |
+----------------------------------------------------------------------------+

(3) 알아보는 중 (직접 고른 작품이 다른 언어로 밝혀져 선택 유지된 경우 포함)
+----------------------------------------------------------------------------+
| 보이는 작품 17개 중 14개 선택 · 23개 숨김 [ 새 작품 모두 선택 ] [ 모두 해제 ]|
| -------------------------------------------------------------------------- |
| 1페이지 불러옴 · 목록 끝                                                   |
| -------------------------------------------------------------------------- |
| 언어  [전체]  [일본어 21]  [*한국어 14*]  [영어 3]                         |
| (o) 언어 알아보는 중... (2 / 4) · 언어 확인됨 38 · 확인 중 2               |
|     [ ] 언어 모르는 작품도 선택                              [ 알아보기 취소 ]|
+----------------------------------------------------------------------------+
| [v] [48x68] 夜のスケッチ集 (직접 골랐다가 일본어로 밝혀짐)                |^|
|     [표지 ] [일본어]  #984205  [ 다른 언어 · 선택 유지 ]                 | |
|--------------------------------------------------------------------------| |
| [ ] [48x68] Rainy Station Anthology                                      | |
|     [표지 ] [(o) 언어 확인 중...]  #984199                               |v|
+----------------------------------------------------------------------------+
|                                                 [ 닫기 ] [ 작품 14개 추가 ] |
+----------------------------------------------------------------------------+

(4) 일부 실패 (완료 후 실패한 작품만 다시 시도, 언어 없음과 실패를 행에서 구분)
+----------------------------------------------------------------------------+
| 보이는 작품 17개 중 14개 선택 · 23개 숨김 [ 새 작품 모두 선택 ] [ 모두 해제 ]|
| -------------------------------------------------------------------------- |
| 1페이지 불러옴 · 목록 끝                                                   |
| -------------------------------------------------------------------------- |
| 언어  [전체]  [일본어 21]  [*한국어 14*]  [영어 3]                         |
| 확인 완료 · 1개 실패 · 언어 확인됨 38 · 확인 불가 2                        |
| [ ] 언어 모르는 작품도 선택                      [ 실패 1개 다시 알아보기 ] |
+----------------------------------------------------------------------------+
| [ ] [48x68] Rainy Station Anthology (요청 실패)                          |^|
|     [표지 ] [언어 확인 실패]  #984199                                    | |
|--------------------------------------------------------------------------| |
| [ ] [48x68] Silent Album (작품 페이지에도 언어 없음)                      | |
|     [표지 ] [언어 없음]  #984190                                         |v|
+----------------------------------------------------------------------------+
|                                                 [ 닫기 ] [ 작품 14개 추가 ] |
+----------------------------------------------------------------------------+

(참고: 쪽 모으기와 언어 알아보기가 같은 이유로 함께 보류될 때 — 2행 통합 배너 1개만 표시)
+----------------------------------------------------------------------------+
| (!) 보안 인증 필요 · 1~3페이지 불러옴 (4페이지 대기 중)                    |
|     · 언어 알아보기 (2 / 4) 대기 중                                        |
|     사이트에서 보안 인증을 요청해 목록 불러오기와 언어 알아보기를 진행하지 |
|     못하고 있습니다. 인증을 마치면 자동으로 이어집니다.                    |
|                        [ 인증 창 열기 ] [ 불러오기 멈추기 ] [ 알아보기 취소 ]|
+----------------------------------------------------------------------------+
```

### 기본 창(`860 × 620`, 모달 `760 × 588`) — 여러 페이지 모으는 중 (`#17`)

```text
+----------------------------------------------------------------------------+
| 목록 선택 (1 / 3)                                                      [X] |
| 작가 · https://hentaipaw.com/artists/1234                                  |
+----------------------------------------------------------------------------+
| 작품 120개 중 98개 선택 (다시 받기 1개)  [ 새 작품 모두 선택 ] [ 모두 해제 ]|
| -------------------------------------------------------------------------- |
| (o) 1~3페이지 불러옴 · 4페이지 불러오는 중...           [ 불러오기 멈추기 ] |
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
|     [표지 ] [언어 미확인]  #984088  [ 다운로드 작업에 있음 ]             |v|
+----------------------------------------------------------------------------+
| [ 남은 목록 모두 닫기 ]          [ 이 목록 건너뛰기 ]  [ 작품 98개 추가 ]  |
+----------------------------------------------------------------------------+
```

### 기본 창(`860 × 620`) — 2페이지 이상 주소(한 페이지만 읽음 · 범위 입력 열림, `#17`)

```text
+----------------------------------------------------------------------------+
| 목록 선택                                                              [X] |
| 작가 · https://hentaipaw.com/artists/1234?page=5                           |
+----------------------------------------------------------------------------+
| 작품 40개 중 35개 선택                   [ 새 작품 모두 선택 ] [ 모두 해제 ]|
| -------------------------------------------------------------------------- |
| 5페이지만 불러옴                   [ 1페이지부터 불러오기 ] [ 페이지 범위 ] |
+----------------------------------------------------------------------------+
| [v] [48x68] 봄날의 스케치북 ...                                          |^|
| ...                                                                      |v|
+----------------------------------------------------------------------------+
|                                                 [ 닫기 ] [ 작품 35개 추가 ] |
+----------------------------------------------------------------------------+

(「페이지 범위」를 눌렀을 때 모으기 상태 줄 자리)
+----------------------------------------------------------------------------+
| 페이지 범위  [ 5   ] ~ [ 15  ] 페이지                [ 불러오기 ] [ 취소 ] |
+----------------------------------------------------------------------------+
```

### 기본 창(`860 × 620`) — 모은 작품이 있는 채로 중간 페이지 실패 · 중간 보류 (`#17`)

```text
+----------------------------------------------------------------------------+
| 목록 선택                                                              [X] |
| 태그 · https://hentaipaw.com/tags/99                                       |
+----------------------------------------------------------------------------+
| 작품 120개 중 104개 선택                 [ 새 작품 모두 선택 ] [ 모두 해제 ]|
| -------------------------------------------------------------------------- |
| |! 4페이지 불러오기 실패: 네트워크 연결 문제나     [ 4페이지부터 다시 불러오기 ]|
| |  시간 초과로 서버와 통신하지 못했습니다.                                 |
| |  network_error · timed out                                               |
+----------------------------------------------------------------------------+
| [v] [48x68] 봄날의 스케치북 ...  (이미 불러온 작품 선택·추가 그대로 가능)|^|
| ...                                                                      |v|
+----------------------------------------------------------------------------+
|                                                [ 닫기 ] [ 작품 104개 추가 ] |
+----------------------------------------------------------------------------+

(모은 작품이 있는 채로 보안 인증 보류 · 요청 제한 대기 시 모으기 상태 줄 자리)
+----------------------------------------------------------------------------+
| (!) 보안 인증 필요 · 1~3페이지 불러옴 (4페이지 대기 중)                    |
|     사이트에서 보안 인증을 요청해 목록을 불러오지 못하고 있습니다.         |
|     인증을 마치면 자동으로 이어서 불러옵니다.                              |
|                                       [ 인증 창 열기 ] [ 불러오기 멈추기 ] |
+----------------------------------------------------------------------------+
| (시계) 서버 요청 제한으로 대기 중 · 1~3페이지 불러옴 (4페이지 대기 중)     |
|        약 12초 후 목록을 자동으로 이어서 불러옵니다.    [ 불러오기 멈추기 ] |
+----------------------------------------------------------------------------+
```

### 최소 창(`560 × 440`, 모달 `528 × 408`) — 1열 유지, `max-height: 500px`에서 도구 줄 함께 스크롤

```text
+--------------------------------------------------------------+
| 목록 선택 (1 / 3)                                        [X] |
| 작가 · https://hentaipaw.com/artists/1234                    |
+--------------------------------------------------------------+
| 작품 400개 중 320개 선택  [ 새 작품 모두 선택 ] [ 모두 해제 ]|^|
| ------------------------------------------------------------ | |
| 1~10페이지 불러옴 · 이어서 불러올 수 있음                    | |
|                                    [ 페이지 10개 더 불러오기 ]| |
| ------------------------------------------------------------ | |
| [v] [48x68] 봄날의 스케치북 (긴 제목은 최대 두 줄까지        | |
|     [표지 ] 표시되고 말줄임됩니다)                           | |
|             [한국어]  #984210                                | |
|--------------------------------------------------------------| |
| [ ] [48x68] Quiet Harbor Sketches                            | |
|     [표지 ] [영어]  #984101  [ 이미 받은 작품 ]              |v|
+--------------------------------------------------------------+
| [ 남은 목록 모두 닫기 ] [ 이 목록 건너뛰기 ] [ 작품 320개 추가 ]|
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

- **목록 읽기 (`load_listing({ url, requestId, page? })`) · 취소 (`cancel_listing({ requestId })`) (계약 1~6, 13~15):**
  - 화면은 `submit_text`가 돌려준 `listings` 항목의 원본 `url`(쿼리 포함)과 고유 `requestId`로 `load_listing({ url, requestId, page? })`를 호출한다. 한 번에 한 쪽을 읽으며, `page`를 주면 `url`에서 쪽 번호만 바꿔 읽고 빼면 `url` 그대로 읽는다. #13이 인식하는 사이트의 **Listing** 주소만 허용된다.
  - 응답 형식: `{ kind, url, candidates: [{ articleId, title, language, completed, active }], page, hasNext, snapshot }`. `page`는 읽은 쪽의 번호로, 주소에 없으면 `1`이고 주소의 번호를 읽을 수 없었으면 `null`이다. `hasNext`는 다음 쪽이 있는지다. 한 쪽의 **Listing Candidate**가 사이트 순서대로 작품마다 한 번씩 들어 있으며, `completed`는 **Completed History** 존재 여부, `active`는 미완료 **Download Job** 존재 여부다. `snapshot`은 두 값을 정한 시점의 `EngineSnapshot`이며, 화면은 이를 이벤트와 같은 `revision` 기준으로 작업 목록에 반영한 뒤 배지를 정한다.
  - 응답에는 표지가 있는지 알려 주는 값이 없다. 표지는 작품 번호(`articleId`)만 지정해 #41의 `getStoredCover`·`getCover`로 받으며(화면이 표지 주소를 정하지 못함), 표지를 받지 못하면 정적 대체 그림이 남는다.
  - 읽는 중이나 보류를 기다리는 중 창을 닫거나 다음 목록으로 건너뛰면 `cancel_listing({ requestId })`를 호출해 진행 중인 목록 요청을 취소하고, 늦게 온 응답은 무시한다. 목록 요청이 성공·실패·취소돼도 진행 중인 **Download Job**의 상태와 진행률은 바뀌지 않는다(공유 보류 제외).
- **선택한 작품 추가 (`add_listing_selection({ articles: [{ articleId, redownload }] })`) (계약 10~12):**
  - 사용자가 선택한 작품들을 화면에 나온 순서대로 `articles: [{ articleId, redownload }]`에 담아 전달한다. 선택한 뒤 대기열에 들어가 화면의 선택에서 빠진 작품은 보내지 않으므로, 그사이 그 작업이 끝났더라도 새 작업이 생기지 않는다. 그 작품은 추가를 누른 때의 화면을 기준으로 화면이 세어 중복 건수에 더한다. 응답을 기다리는 동안에는 작업 소식이 먼저 와도 누를 때의 선택을 그대로 보여 준다. 완료 배지가 보인 상태에서 사용자가 직접 다시 선택한 작품은 `redownload: true`로, 그 외는 `redownload: false`로 보내므로 모달이 열린 사이 완료되어 완료 배지를 보지 못한 작품은 다시 받지 않고 건너뛴다(계약 11).
  - 응답은 기존 `SubmissionResult`와 같다. 7절 통합 요약에서 `activeDup`은 `duplicates.length`와 보내지 않은 위 작품 수의 합, `completedSkipped`는 `alreadyDownloaded.length`의 건수로 합산한다.
  - 한 번의 추가는 모두 저장되거나 하나도 저장되지 않으며, 실패 시 `EngineError`로 거부한다(계약 12).
- **인증 창 격리 (계약 17):** 인증 창 웹 페이지는 이 티켓의 새 명령(`load_listing`, `cancel_listing`, `add_listing_selection`)을 호출할 수 없다.

- **여러 페이지 모으기 (#17 계약 1~10, 12, 13, 16):**
  - 쪽 번호가 없거나 `1`인 **Listing**은 첫 페이지부터 한 페이지씩 순차 요청해 설정한 페이지 수(기본 `10`, `1~50`)만큼 읽고 멈춘다. 원래 쿼리는 모든 페이지 요청에 유지하며, 각 페이지의 **Listing Candidate**는 다음 페이지를 기다리지 않고 바로 화면에 합친다(중복 `articleId` 1회만 표시, 쪽 번호·사이트 순서 유지).
  - 다음 페이지가 없거나, 작품이 없는 페이지거나, 앞에서 읽은 페이지가 되풀이되면 모으기를 끝내고 `목록 끝`을 표시한다(2페이지 이상 주소로 먼저 읽어 둔 페이지 때문에 끝난 것으로 잘못 보지 않는다).
  - `불러오기 멈추기`, 추가 실행, 창 닫기, 다음 목록 건너뛰기 시 진행 중인 요청을 즉시 취소하고 늦은 응답은 무시한다. `페이지 {count}개 더 불러오기`와 `1페이지부터 불러오기`·`페이지 범위`는 이미 읽은 페이지를 다시 요청하지 않는다.
  - 화면은 어느 페이지든 #13이 인식하는 사이트의 **Listing** 주소만 요청할 수 있고, 인증 창 웹 페이지는 목록·추가 관련 명령을 호출할 수 없다.

- **언어 거르기와 알아보기 (#18 계약 1~18):**
  - 화면은 언어 알아보기 대상의 작품 번호(`articleId`)만 지정하며 요청 주소를 정하지 못한다. 인증 창 웹 페이지는 새 언어 알아보기·취소 명령을 호출할 수 없다(#18 계약 18).
  - 알아보기 요청은 앱 전체 동시 2개 이하와 #15 앱 전체 동시 요청 수 한도를 지키며, 작품 하나를 알아낼 때마다 화면에 바로 반영된다(#18 계약 6·7). `Unavailable` 결과는 **Article** 문서에 언어가 없는 경우(`언어 없음`)와 요청 실패(`언어 확인 실패`, 재시도 대상)를 구분해 전달하며, 요청 실패 시 `EngineError`가 있으면 행 배지 툴팁에 한국어 이유를 표시한다(#18 계약 1·9).
  - 취소, 추가 실행, 창 닫기, 다음 목록 전환 시 진행 중인 알아보기를 즉시 취소하고 늦게 온 응답은 화면을 바꾸지 않는다(#18 계약 8·12·13).
  - 알아보기 중 챌린지·연결 실패·`429` 대기를 만나면 기존 `EngineSnapshot.hold`와 `RateLimitState`(알아보기 요청 대기 포함)를 통해 단일 보류 규칙(5-2절)으로 표시하고, 풀리면 자동으로 이어진다(#18 계약 11).
  - 알아보면서 읽은 **Article** 메타데이터의 1시간 메모리 캐시(후속 **Download Job**·재조회 재사용, `Start over` 시 캐시 미사용)는 엔진이 처리하며, 창을 다시 열었을 때는 누르지 않아도 이전 결과를 미리 띄우지 않는다(#18 계약 14~16).

### 구현자 확인 목록 (Seam 2 자동화 시험 기준)

- [ ] #13이 인식하는 모든 종류의 **Listing** URL(`artist`, `tag`, `parody`, `group`, `character`, `category`, `search`, `rank`, `home`, 쿼리 포함)을 제출하면 `목록 선택` 모달이 열리고 머리글에 종류와 원본 URL이 표시된다.
- [ ] 각 행에 체크박스, `48 × 68px` 표지(#41 저장소 재사용, 표지 없는 작품은 정적 대체 그림), 사이트 원문 제목, 언어 배지(`Known` 한국어명·원문 이름 / `Unknown` `언어 미확인` / `Resolving` `언어 확인 중...` / `Unavailable` `언어 없음`·`언어 확인 실패`), `#{articleId}`, 상태 배지(`이미 받은 작품`, `다운로드 작업에 있음`)가 표시된다.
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

#### 여러 페이지 모으기 (#17)

- [ ] 1페이지(또는 쪽 번호 없음) 목록을 열면 첫 페이지 작품이 도착하자마자 표시되고, 뒤쪽 페이지가 순차로 쌓이는 동안 선택·초점·스크롤 위치가 유지되며 중복 작품은 한 번만 쪽 번호 순서대로 보인다.
- [ ] 설정한 페이지 수에 도달하면 `이어서 불러올 수 있음`과 `페이지 {count}개 더 불러오기`를 표시하고, `불러오기 멈추기`는 진행 중 요청을 즉시 취소하며, 목록 끝에 도달하면 `목록 끝`을 표시하고 더 요청하지 않는다.
- [ ] 2페이지 이상이 붙은 주소는 처음에 해당 페이지만 읽고 `1페이지부터 불러오기`·`페이지 범위`를 표시한다. 범위 입력의 빈 값·0/비숫자·`시작 > 끝` 검증 오류(`role="alert"`)를 표시하고, `Escape`로 범위 폼만 닫으며, 이미 읽은 페이지는 다시 요청하지 않고 앞쪽 페이지 삽입 시 보고 있던 스크롤 위치를 유지한다.
- [ ] 모은 작품이 1개 이상인 상태에서 실패·보류·요청 제한 대기가 발생하면 작품 목록을 가리지 않고 모으기 상태 줄 자리에 인라인 배너(`{page}페이지부터 다시 불러오기`, `인증 창 열기`·`불러오기 멈추기`, 남은 시간)를 표시한다. 작품이 0개일 때는 기존 중앙 화면을 유지한다.
- [ ] `모두 해제` 뒤에 도착한 새 작품은 해제 상태로 들어오고 `새 작품 모두 선택`을 누르면 자동 선택으로 돌아온다. 모으는 중·보류 중 추가를 누르면 모으기를 멈추고 누른 때 고른 작품만 추가하며, 추가 실패 시 창·작품·선택이 남아 이어서 모을 수 있다.
- [ ] 모으는 중 페이지마다 화면 낭독기가 읽지 않고, 시작·멈춤·묶음 완료·목록 끝·지정 범위 완료·단일 페이지·보류 진입/해제에서만 공유 `role="status"`로 1회씩 읽는다(오류는 `role="alert"` 전용). 상태 변화로 초점이 있던 모으기 버튼이 사라지면 8절 표대로 초점을 옮기고, 바깥 초점은 뺏지 않는다.

#### 언어 거르기와 알아보기 (`제안(#18)`)

- [ ] 모든 작품이 `Known`인 보통 목록에서는 언어 거르기 1줄(`전체` + 언어별 건수 칩)만 보이고 알아보기·상태 건수 하위 줄은 숨는다. 언어가 `8`개 이상이면 `6`개(선택 언어 포함) + `언어 {n}개 더 보기`/`접기`로 접히며, 새 페이지나 알아보기로 늘어난 언어는 기존 칩 순서를 흔들지 않고 뒤에 붙는다.
- [ ] 언어 칩을 하나 이상 고르면 선택한 언어와 언어를 모르는 작품(`Unknown`·`Resolving`·`Unavailable`)만 보이고 다른 언어의 `Known` 작품만 숨으며, 도구 줄 1행의 보이는 선택 건수·`{hidden}개 숨김`과 추가 버튼 건수가 일치한다. 거르기를 풀면 숨기 전 선택이 돌아온다.
- [ ] 거르는 중 언어를 모르는 작품은 미선택으로 보이고 `언어 모르는 작품도 선택`(창마다 기본 꺼짐, 거르는 중·모르는 작품 있을 때만 표시)을 켜고 끌 때 선택 건수가 즉시 반영된다. `새 작품 모두 선택`은 거르기 조건에 맞는 새 작품만 고르고, `모두 해제`는 숨은 작품까지 모두 해제한다.
- [ ] 행 배지가 `Known`, `Unknown`(`언어 미확인`), `Resolving`(`언어 확인 중...`), `Unavailable`(`언어 없음` / `언어 확인 실패`)을 서로 구별하고, 0건이 아닌 상태 건수만 표시한다. `언어 알아보기 ({n})`는 진행(`{done} / {total}`), `알아보기 취소`, 완료 결과, `실패 {n}개 다시 알아보기`(실패 작품만)가 동작한다.
- [ ] 알아보는 중 사용자가 직접 고른 작품이 다른 언어로 밝혀져도 `다른 언어 · 선택 유지` 배지와 함께 선택된 채 남고, 거르기를 바꾸면 새 조건을 따른다. 비선택 행이 숨을 때 스크롤 위치와 초점이 튀지 않으며, 상태 변화로 사라진 버튼의 초점은 8절 표대로 옮긴다.
- [ ] 알아보기 중 보류·`429` 대기 시 작품 목록을 가리지 않고, 쪽 모으기와 같은 이유로 함께 기다리면 2행 통합 배너 1개만 표시한다. 화면 낭독기는 작품마다 읽지 않고 거르기 변경, 알아보기 시작·끝·취소, 보류 전환에서만 공유 `role="status"`로 1회씩 읽는다.
