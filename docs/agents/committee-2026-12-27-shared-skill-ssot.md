# 위원회 합의안: 공용 스킬(`paseo-orchestration`) 내부 중복 해소 및 SSOT 구조 (2026-12-27)

- **참여 위원**: Opus 5.6 High (`claude/claude-opus-5-6`), GPT-6.3-Astra High (`codex/gpt-6.3-astra`)
- **검토 대상**: `C:\@AI\paseo-orchestration\` 전체 파일(`SKILL.md`, `README.md`, `references/standards.md`, `references/review-brief.md`, `references/orchestration.md`, `templates/AGENTS.md`, `scripts/manage-junctions.ps1`)
- **목적**: 공용 스킬 직접 참조(모드 A)와 저장소 부트스트랩(모드 B)을 동시에 지원하면서 패키지 내부 중복·드리프트와 실제 참조 누락을 해소하는 단일 진실 원천(SSOT) 구조 합의

---

## 1. 중복 및 실제 불일치 진단

### 이미 발생한 누락·불일치

| # | 문제 | 당시 근거 |
|---|---|---|
| 1 | **모드 B 저장소에서 원본이 둘이 됨**: 저장소에 사본이 있어도 스킬 분기가 패키지 `references/`를 읽게 해 고정 커밋과 공용 최신본이 섞일 수 있었다. | `SKILL.md:12-16` ↔ `orchestration.md:7` |
| 2 | **모드 A 오케스트레이터의 Blocking 기준 누락**: 오케스트레이터 읽기 목록에 `standards.md`가 없는데 `orchestration.md`는 Blocking 기준 직접 검증을 요구했다. | `SKILL.md:16`, `orchestration.md:14,35` |
| 3 | **모드 A 리뷰어 전달 목록 불일치**: `orchestration.md`가 `AGENTS.md`와 `review-brief.md`만 전달하게 해 모드 A 기준 파일이 빠졌다. | `orchestration.md:26` ↔ `SKILL.md:15`, `review-brief.md:3` |
| 4 | **Standards 리뷰어의 구현 기준 누락**: 리뷰 기준만 읽게 안내했으나 과한 방어·추상화·시험 판단 근거는 구현 기준에 있었다. | `SKILL.md:15` ↔ `standards.md:7-9,17` |
| 5 | **요약·용어 드리프트**: `review-brief.md` Blocking 요약에서 수동 조작 예외·시험 보완 상한이 빠졌고, `standards.md`("이전 지적")와 `review-brief.md`("이전 Blocking") 용어가 어긋났다. | `standards.md:16,18` ↔ `review-brief.md:26,38,44` |
| 6 | **코드 인덱스 규칙 분할**: 폴백은 `standards.md`에, 갱신·위임·정리는 `templates/AGENTS.md`에 갈라져 있었다. | `standards.md:20-25` ↔ `templates/AGENTS.md:24-37` |
| 7 | **부트스트랩 완료 기준 모순 및 모드 A 버전 한계**: `docs/agents/`에도 `<...>`가 없어야 한다는데 복사 문서에 `<커밋>`, `<tool_name>`이 있었고, 모드 A의 "경로 고정"은 내용 고정을 보장하지 않았다. | `SKILL.md:30` ↔ `orchestration.md:7`, `review-brief.md:3` |

### 드리프트 위험이 높은 본문 중복

- 구현·리뷰·코드 인덱스 폴백 본문(`standards.md` ↔ `templates/AGENTS.md` 13줄 중 12줄 동일)
- Standards 안전성 검토 조건(**위험 변경** 목록) 4중 열거(`standards.md`, `templates/AGENTS.md`, `review-brief.md`, `orchestration.md`)
- **정상 사용**·**Blocking** 정의 3~4중 서술
- 외부 스킬 우선순위 5중 서술(`SKILL.md`, `standards.md`, `templates/AGENTS.md`, `orchestration.md`, `review-brief.md`)
- 부트스트랩 복사 절차 3중 서술(`SKILL.md`, `README.md`, `templates/AGENTS.md`)

단, 같은 주제를 다루더라도 **역할별 행동이 다른 중첩**(워커의 구조 변경 보고 → 오케스트레이터의 직접 검증 → 리뷰어의 파급 확인 등)은 제거하지 않고 유지하기로 했다.

---

## 2. 구조 대안 비교

| 대안 | 판정 | 이유 |
|---|---|---|
| 현행 유지 + CI/스크립트 drift 검사 | 기각 | 중복이 남고, 표현이 다른 의미 드리프트(Blocking 요약 누락 등)를 문자열 비교로 못 잡음 |
| 단일 원본에서 `AGENTS.md` 자동 조립 | 기각 | 빌드·마커 관리가 필요하고 저장소별 커스터마이징과 충돌(과잉 도구화) |
| 전부 단일 문서로 통합 | 기각 | 구현 워커까지 10KB 넘는 오케스트레이터 규칙을 읽게 돼 컨텍스트 부하 증가 |
| 모드 A 또는 모드 B 단일화 | 기각 | 모드 A만 쓰면 커밋 고정·원격 환경 일관성 상실, 모드 B만 쓰면 소규모 저장소 부담 증가 |
| **`references/` 3개 원본 + 얇은 `templates/AGENTS.md` + 모드 B 무수정 복사** | **채택** | 규칙마다 수정 지점이 1곳이고 두 모드가 같은 원본을 공유하며 별도 생성·동기화 도구가 불필요 |

---

## 3. 최종 합의안

### 파일별 유일 소유 범위

`references/`의 세 파일은 모드 A(`references/`)와 모드 B(`docs/agents/`) 양쪽에서 같은 폴더에 나란히 놓이므로 상대 파일명으로만 참조하며, 모드 B에서는 **수정 없이 그대로 복사**한다.

| 파일 | 유일하게 소유하는 내용 | 모드 B 배치 |
|---|---|---|
| `references/standards.md` | 구현 기준, 수정 보고 항목, 구현 관련 외부 스킬 우선순위, 선택적 코드 인덱스(`codebase-memory-mcp` 갱신·위임·조회·3단계 폴백 통합) | `docs/agents/standards.md`로 무수정 복사 |
| `references/review-brief.md` | **리뷰 정의 + 절차 전체**: **정상 사용**·**위험 변경**·**Blocking**(예외·시험 상한 포함) 정의, 축별 책임·확인 표·탐색 참고·중복 억제·재검토 순서("이전 Blocking" 통일)·보고 형식, 리뷰 관련 외부 스킬 우선순위 | `docs/agents/review-brief.md`로 무수정 복사 |
| `references/orchestration.md` | 오케스트레이터 결정(모드별 버전 규칙, 계약·위임·판정·기각·종료·세션/보관 + 인덱스 사용 시 워크스페이스 보관 후 `delete_project` 정리). 리뷰 정의는 `review-brief.md` 이름으로 참조 | `docs/agents/orchestration.md`로 무수정 복사 |
| `templates/AGENTS.md` | 프로젝트 안내, 선택적 작성 언어, 선택적 **저장소별 예외** 절, 역할별 필독 문서 포인터만 유지 | 자리표시자 채워 루트에 배치 |
| `SKILL.md` | 모드 B 우선 게이트, 역할별 읽기 분기, 3개 파일 복사 부트스트랩 절차(자리표시자 완료 검사는 `AGENTS.md` 설정 항목으로 한정) | 복사 안 함 |
| `README.md` | 사람용 설치·모드 A/B 구분 안내, Junction 경로표 유지, 부트스트랩 절차는 `SKILL.md` 링크 1줄로 축소 | 복사 안 함 |

### 역할별 읽기 경로

- **구현·수정 워커**: `standards.md`
- **Spec · 재검토 리뷰어**: `review-brief.md` (코드 인덱스 사용 환경이면 `standards.md`의 "코드 인덱스" 절 추가)
- **Standards 첫 리뷰어**: `review-brief.md` + `standards.md`
- **최상위 오케스트레이터**: `orchestration.md` + `review-brief.md` + `standards.md`

### 핵심 보완 규칙

1. **모드 B 우선 게이트 (`SKILL.md` 최상단)**: 대상 저장소(규칙 커밋 지정 시 해당 커밋 기준)의 `AGENTS.md`에 구현·리뷰 기준이 있거나 `docs/agents/` 규칙 문서를 가리키면 저장소 문서만 따르고 스킬의 `references/`는 읽지 않는다(부트스트랩·규칙 갱신 작업만 예외). 해당 `AGENTS.md`가 가리키는 문서가 누락됐으면 공용 최신본으로 자동 대체하지 않고 누락을 보고한다. (기존 `hentaipaw-downloader`처럼 기준이 `AGENTS.md` 본문에 있는 저장소를 오판하지 않도록 `AGENTS.md` 기준으로 판별한다.)
2. **저장소별 예외 절 (`templates/AGENTS.md` 선택 섹션)**: 복사한 `docs/agents/` 3개 파일은 직접 수정하지 않고, 달라지는 내용만 `AGENTS.md`의 예외 절에 적는다(예외 없으면 삭제). 우선순위는 **저장소별 명시적 예외 > 저장소 공통 규칙 > 외부 스킬**이며 `AGENTS.md`도 고정 커밋으로 읽는다.
3. **모드 A 버전 고정 한계와 패키지 git화**: 패키지 git 저장소화는 필수에서 제외(변경 이력·출처 추적용 선택 권고). `orchestration.md`에는 *"모드 A는 내용 고정을 보장하지 않으며 커밋 고정이 필요하면 모드 B를 쓴다"*고 명시한다. 패키지를 git화한 경우에만 모드 B `AGENTS.md`에 출처 패키지 커밋을 실행 기준인 저장소 커밋과 구분해 1줄 기록한다.
4. **하지 않을 것과 분리된 정리**: 생성기, 자동 동기화, CI drift 검사, `code-index.md` 별도 파일 분할은 도입하지 않는다. `scripts/manage-junctions.ps1`의 `$targetMap` 대상 목록 3중 중복 정리는 이번 문서 개편과 섞지 않고 대상 추가·변경 시 별도 정리로 둔다.

---

## 4. 위원회 이견과 조율 요약

| 쟁점 | 초기 이견 (Opus 5.6 vs Astra 6.3) | 조율 결과 |
|---|---|---|
| **Blocking·정상 사용·위험 변경 소유 파일** | Opus: `standards.md` / Astra: `review-brief.md` *(2차에서 서로 상대 안으로 맞바꿈)* | **`review-brief.md` 통합 확정** — 리뷰어와 오케스트레이터만 쓰며 둘 다 `review-brief.md`를 읽으므로 구현 워커 컨텍스트를 줄이고 요약 드리프트를 차단 |
| **모드 B 게이트·예외 절** | Opus: `docs/agents/standards.md` 존재 판별 + 예외 절 / Astra: 커밋 기준 판별·누락 시 자동 대체 금지 | 양측 보완 통합 — **`AGENTS.md` 기준(지정 커밋)**으로 판별(`hentaipaw-downloader` 등 기존 저장소 오판 방지) + 누락 시 자동 대체 금지 + 선택적 예외 절 |
| **패키지 git 저장소화** | Opus: git화 후 `git -C`로 모드 A 고정 / Astra: git화 없이 보장 수준 차이만 명시 | **필수 제외(선택 권고)** — 모드 A는 내용 고정 미보장 명시, 커밋 고정은 모드 B 사용 |
| **스크립트·README 정리** | Opus: 스크립트 무수정, `delete_project` 이동 / Astra: `$targetMap` 단일화, README 축소 | `delete_project` 이동·README 부트스트랩 1줄 축소만 포함, 스크립트 `$targetMap` 정리는 별도 분리 |

---

## 5. 공용 패키지 반영 및 검증 결과 (2026-12-27)

합의안을 `C:\@AI\paseo-orchestration\` 6개 문서에 반영하고 검증을 완료했다.

- `templates/AGENTS.md`: `6,815B` → `2,569B` (−62%)
- SSOT 단일 출현 검증: `신뢰할 수 없는 외부 입력`(정상 사용)·`권한·보안 경계`(위험 변경) → `references/review-brief.md` 각 1곳, `필요한 방어만 둔다`(구현 기준)·`codebase-memory-mcp cli`(코드 인덱스) → `references/standards.md` 각 1곳, `delete_project` → `references/orchestration.md` 1곳, `이전 지적`(구 용어) → 0건.
- 본 저장소(`hentaipaw-downloader`)에도 2026-12-28에 동일 SSOT 구조(`docs/agents/standards.md`·`review-brief.md`·`orchestration.md` 무수정 복사 + `AGENTS.md` 포인터화)를 반영했다.
