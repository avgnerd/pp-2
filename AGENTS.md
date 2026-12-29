## Agent skills

### Issue tracker

Issues live in GitHub Issues for `avgnerd/hentaipaw-downloader` (via `gh`). See `docs/agents/issue-tracker.md`.

### Triage labels

Default five canonical labels (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context layout (`GLOSSARY.md` + `docs/adr/` at the repo root). See `docs/agents/domain.md`.

## 작성 언어

모든 에이전트에 적용한다. 사람이 읽는 글은 한국어로 쓴다.

- **대상**: 코드 주석과 문서 주석, 커밋 메시지, GitHub 이슈·PR·리뷰·댓글, `docs/`와 `README.md` 등 저장소 문서.
- **원문 그대로 두는 것**: 코드 식별자, 파일 이름, 브랜치 이름, 명령어, 로그와 오류 원문, 오류 코드, 라이브러리 이름, 커밋 유형 접두사(`feat(engine):`), `Co-Authored-By` 같은 정해진 꼬리말, 트리아지 레이블.
- **도메인 용어**: `GLOSSARY.md`의 영어 용어(**Download Job** 등)를 그대로 쓴다. 화면 문구에는 `docs/ux/main-window.md`의 한국어 표시 용어를 쓴다.
- **기존 영어 글**: 일괄 번역하지 않는다. 내용을 고치는 문단이나 주석부터 한국어로 바꾼다.
- 외부에서 가져온 `.agents/skills/`는 번역하지 않는다.

## 역할별 필독 규칙

작업을 시작하기 전에 자기 역할에 해당하는 문서를 반드시 읽고 따른다(위임 지시문에 규칙 커밋이 지정돼 있으면 이 파일과 함께 해당 커밋으로 읽는다). 복사한 `docs/agents/` 세 문서는 직접 고치지 않으며, 이 저장소만의 예외가 필요하면 이 파일에 적는다(우선순위: 이 파일의 명시적 예외 > `docs/agents/` 공통 규칙 > 외부 스킬).

- **구현·수정 워커**: 코드를 읽거나 고치기 전에 `docs/agents/standards.md`를 읽는다.
- **Spec · 재검토 리뷰어**: 검토를 시작하기 전에 `docs/agents/review-brief.md`를 읽는다(`codebase-memory-mcp`를 쓰는 코드 작업이면 `docs/agents/standards.md`의 "코드 인덱스" 절도 읽는다).
- **Standards 첫 리뷰어**: 검토를 시작하기 전에 `docs/agents/review-brief.md`와 `docs/agents/standards.md`를 모두 읽는다.
- **최상위 오케스트레이터**: 작업을 시작하기 전에 `docs/agents/orchestration.md`, `docs/agents/review-brief.md`, `docs/agents/standards.md`를 읽고 따른다(세션 인계 문서에도 이 경로들을 적는다).

규칙 개정 배경과 측정 기준은 `docs/agents/committee-2026-12-27-review-rules.md`, 문서 SSOT 구조 합의는 `docs/agents/committee-2026-12-27-shared-skill-ssot.md`에 있다.

## 병합 후 확인

이 저장소만의 규칙이며 최상위 오케스트레이터가 맡는다.

- **병합 후 결함**: 병합된 기능에서 결함을 찾거나 사용자가 알리면, 먼저 재현하고 어느 PR에서 생겼는지 찾는다. 고칠 때 그 결함을 잡는 시험을 함께 넣고, 원인 PR의 `운영 기록:` 댓글에 병합 후 회귀로 더한다. 원인 PR을 찾지 못했으면 그렇게 적는다.
- **`master` 병합 전 묶음 확인**: 통합 브랜치를 `master`에 합치는 승인을 요청하기 전에, 합칠 커밋으로 만든 릴리스 빌드에서 아래를 확인하고 결과를 요청과 함께 알린다.
  - 직전 `master` 빌드와 그 뒤 스키마가 바뀐 빌드로 만든 데이터를 열어 설정, 작업, 진행률, 완료 기록이 남는지
  - 작품 수백 개가 쌓인 목록에서 시작, 추가, 목록 조작이 되는지
  - 병합된 티켓 전체의 앱 확인

## 오케스트레이터 압축과 세션 교체

이 저장소만의 규칙이며 최상위 오케스트레이터에게만 적용한다. 인계 방법은 `docs/agents/orchestration.md`의 "세션 교체"를 따른다.

- **교체 시점**: 티켓 도중에는 자동 압축을 쓰며 같은 세션을 유지한다. 티켓을 병합하고 하위 에이전트와 워크스페이스를 정리한 뒤, 인계 문서를 작성하고 그 경로와 함께 다음 티켓은 새 세션에서 시작하도록 사용자에게 알린다.
- **도중 교체**: 압축 뒤 규칙이나 결정을 빠뜨린 일이 확인되면 진행 중인 단계를 마치고 인계 문서를 남긴 다음, 사용자에게 새 세션을 제안한다.
- **압축에 대비한 기록**: 규칙 커밋, 사용자 승인, 리뷰 판정과 그 이유는 정해지는 즉시 이슈나 PR에 적는다. 대화에만 남겨 두지 않는다.
- **압축 직후**: 다음 작업을 하기 전에 아래를 확인한다. 요약과 다르면 확인한 내용을 따른다.
  1. `docs/agents/orchestration.md`, `docs/agents/review-brief.md`, `docs/agents/standards.md`를 티켓에 고정한 규칙 커밋으로 다시 읽는다.
  2. 현재 티켓의 이슈, 구현 계약 댓글, PR을 다시 읽는다.
  3. Paseo에서 하위 에이전트 상태와 대기 중인 권한 요청을 다시 조회한다.
- **압축 요약에 남길 것**: 현재 티켓과 단계, 규칙 커밋, 하위 에이전트 ID와 역할, worktree 경로, 남은 지적, 사용자 승인 내역, 다음에 할 일.
