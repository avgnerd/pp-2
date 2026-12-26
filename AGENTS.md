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

## 오케스트레이터 운영 규칙

최상위 오케스트레이터에게만 적용한다. "병합"은 티켓 브랜치가 통합 브랜치에 들어간 것을 뜻한다.

### 리뷰어 컨텍스트 위생

- 티켓마다, 검토 축(Spec, Standards)마다 새 리뷰어를 만든다.
- 재확인을 맡기기 전에 `get_agent_status`의 `lastUsage.contextWindowUsedTokens`를 확인한다. 120k 미만이면 같은 리뷰어에게 맡기고, 그 이상이면 새 리뷰어에게 변경 범위, 이슈, 남은 지적만 전달한다.
- 리뷰어에게는 변경 범위, 이슈, 기준 문서만 준다. 작업자의 주장과 다른 축의 지적은 빼서 독립적으로 판단하게 한다.

### 세션 교체

- 같은 역할의 새 세션을 만들면 이전 세션은 **교체됨**으로 보고 더 일을 맡기지 않는다. 한 역할에 활성 세션은 하나만 둔다.
- 교체 순서:
  1. 이전 세션의 턴과 백그라운드 작업이 끝났는지 확인한다.
  2. 남은 지적과 결정을 이슈나 PR에 한국어로 옮긴다. 작업자는 커밋하지 않은 변경이 없는지도 확인한다.
  3. 새 세션을 만들고 변경 범위, 이슈, 기준 문서, 남은 지적만 전달한다. 이전 대화는 넘기지 않는다.
  4. 새 세션이 시작되면 이전 세션을 보관한다. 티켓 병합을 기다리지 않는다.
- 리뷰어는 120k 이상이거나 사용량을 확인할 수 없으면 교체한다.
- 작업자는 컨텍스트 창의 절반을 넘으면 다음 작업을 맡기기 전에 교체한다. 작업 도중에는 교체하지 않는다.
- 오케스트레이터가 새 세션으로 넘어갈 때는 진행 상태와 하위 에이전트 ID를 인계 문서로 남긴다. 하위 에이전트가 남아 있으면 이전 오케스트레이터 세션을 보관하지 않는다.

### 하위 에이전트 보관

- 티켓을 병합하면 그 티켓의 리뷰어, 구현, UI, 설계 에이전트를 모두 보관한다. 병합 전에는 지적을 고쳐야 할 수 있으므로 각 역할의 현재 세션은 유휴 상태여도 남겨 둔다. 교체된 세션은 "세션 교체"를 따른다.
- 오케스트레이터가 직접 만든 에이전트만 보관한다.
- 보관한 에이전트의 대화 기록은 `archive-purge` 플러그인이 영구 삭제할 수 있다(기본 7일). 남길 내용은 보관 전에 이슈, PR, 문서로 옮긴다.

### 워크스페이스 보관

- 티켓을 병합하면 그 티켓의 워크스페이스를 묻지 않고 보관한다. 보관하면 Paseo가 worktree 폴더를 삭제하므로 먼저 아래를 모두 확인한다.
  - 커밋하지 않은 변경이 없다.
  - 모든 커밋이 통합 브랜치에 들어 있다.
  - `git status --ignored`에 나오는 파일이 모두 다시 만들 수 있는 것이다.
- 하나라도 맞지 않거나 `force`가 필요하면 그대로 두고 사용자에게 묻는다.
- 보관 후 폴더가 남으면 아래 "보관한 worktree 정리 규칙"을 따른다.

## 보관한 worktree 정리 규칙

- **적용 대상**: 최상위 오케스트레이터만 수행한다. 하위 워커(Paseo·Dot)는 프로세스 종료나 worktree 폴더 삭제를 하지 않는다.
- **배경**: Paseo가 띄운 OpenCode 서버가 새 worktree마다 `codebase-memory-mcp.exe`를 실행하고 보관 후에도 종료하지 않는다. 이 프로세스가 worktree를 작업 폴더로 잡고 있어 `archive_workspace`가 `directoryLeftBehind`와 `Permission denied`를 반환하고 빈 폴더가 남는다.
- **자동 정리**: 아래 조건이 모두 맞으면 사용자에게 묻지 않고 해당 프로세스를 종료한 뒤 빈 폴더를 삭제하고, 종료한 PID와 삭제한 폴더를 보고한다.
  - 폴더가 오케스트레이터가 직접 보관한 worktree이고, `%USERPROFILE%\.paseo\worktrees\` 아래에 있으며, `git worktree list`에 더 이상 없다.
  - 프로세스 이름이 `codebase-memory-mcp.exe`이고, 부모가 `opencode.exe`이며, 현재 작업 폴더가 그 폴더와 정확히 같다.
  - 폴더가 비어 있다. 삭제는 재귀 옵션 없이 한다.
- **금지**: 조건이 하나라도 맞지 않거나 확인할 수 없으면 그대로 두고 보고한다. OpenCode·Paseo 자체, 다른 이름의 프로세스, 다른 폴더에서 실행 중인 `codebase-memory-mcp.exe`는 종료하지 않는다.
