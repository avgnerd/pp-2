## Agent skills

### Issue tracker

Issues live in GitHub Issues for `avgnerd/hentaipaw-downloader` (via `gh`). See `docs/agents/issue-tracker.md`.

### Triage labels

Default five canonical labels (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context layout (`GLOSSARY.md` + `docs/adr/` at the repo root). See `docs/agents/domain.md`.

## 보관한 worktree 정리 규칙

- **적용 대상**: 최상위 오케스트레이터만 수행한다. 하위 워커(Paseo·Dot)는 프로세스 종료나 worktree 폴더 삭제를 하지 않는다.
- **배경**: Paseo가 띄운 OpenCode 서버가 새 worktree마다 `codebase-memory-mcp.exe`를 실행하고 보관 후에도 종료하지 않는다. 이 프로세스가 worktree를 작업 폴더로 잡고 있어 `archive_workspace`가 `directoryLeftBehind`와 `Permission denied`를 반환하고 빈 폴더가 남는다.
- **자동 정리**: 아래 조건이 모두 맞으면 사용자에게 묻지 않고 해당 프로세스를 종료한 뒤 빈 폴더를 삭제하고, 종료한 PID와 삭제한 폴더를 보고한다.
  - 폴더가 오케스트레이터가 직접 보관한 worktree이고, `%USERPROFILE%\.paseo\worktrees\` 아래에 있으며, `git worktree list`에 더 이상 없다.
  - 프로세스 이름이 `codebase-memory-mcp.exe`이고, 부모가 `opencode.exe`이며, 현재 작업 폴더가 그 폴더와 정확히 같다.
  - 폴더가 비어 있다. 삭제는 재귀 옵션 없이 한다.
- **금지**: 조건이 하나라도 맞지 않거나 확인할 수 없으면 그대로 두고 보고한다. OpenCode·Paseo 자체, 다른 이름의 프로세스, 다른 폴더에서 실행 중인 `codebase-memory-mcp.exe`는 종료하지 않는다.
