# 위원회 합의안: `crates/engine/src/engine.rs` 분리 리팩터링 설계 (2026-12-30)

- **참여 위원**: Opus 5.6 XHigh (`claude/claude-opus-5-6`), GPT-6.3-Astra XHigh (`codex/gpt-6.3-astra`)
- **검토 대상**: `origin/integration/1-downloader` (`a323f30`)의 `crates/engine/src/engine.rs`(6,403줄: 제품 5,840 + 시험 563)·`storage.rs`(3,538줄: 제품 2,955 + 시험 583)·`transport.rs`(2,661줄), `#46` 진행 브랜치 `feat/46-rate-limit`(`146a41e`, `engine.rs` 6,548줄·`transport.rs` 3,321줄), 이슈 #15·#17·#18·#19·#36·#38·#40·#43·#46, `AGENTS.md` 및 `docs/agents/` 규칙 문서
- **목적**: `#15` 동시 스케줄러 착수 전 거대 파일(`engine.rs`, `storage.rs`) 분리의 시점·대상 범위·모듈 경계·순수 이동 원칙·워커 실행 및 동작 무변화 검증 전략 합의

---

## 1. 대상 범위와 착수 시점

- **권장 순서**: **`#46` 병합 → `engine.rs` 순수 분리(단독 티켓) → `#15` → `#43` → `#17` → `#18`**
  - `#15`는 슬롯 배정(`plan_claim_indices`)·호출자 4곳·`execute_job` **Slide** 루프·`fetch_with_clearance`를 동시에 건드리므로 `#15` 전에 경계를 고정하는 편이 유리하다.
  - `#43`은 `.subscribe()`를 쓰는 기존 엔진 시험 5곳 중 3곳(`download_job.rs:1009`, `durable_queue.rs:131`, `submission_queue.rs:99`)이 `#15` 스케줄러 회귀 관찰에 쓰이고, 이중 스냅샷 복제 병목의 실측 근거가 아직 없으므로 `#15` 뒤로 둔다. 단, `#15`의 새 시험은 `subscribe_updates()`만 쓰며, 복제가 실측 병목으로 드러나면 `#43`을 앞당긴다.
  - 분리 티켓이 열려 있는 동안 다른 브랜치는 `engine.rs`를 수정하지 않는다(`#17`의 UX 문서 작업은 병행 가능).
- **보류 및 제외 대상**:
  - **`storage.rs`(3,538줄)**: 최근 3티켓 변경 +2줄, `#46` 0줄로 현시점 분리 실익이 작다. `#38`·`#40` 또는 `#15`·`#19`에서 DB 저장 경계가 실제 마찰을 일으킬 때 별도 순수 이동 티켓으로 재판단한다.
  - **`transport.rs`(`#46` 후 3,321줄, 제품 1,878줄)**: `#19`·`#36` 직전에 재검토한다.
  - **`crates/engine/tests/engine/`·`lib.rs`·`cover.rs`·`replacement.rs` 등 타 파일**: 수정하지 않는다(diff 0줄 자체가 동작 무변화 증거).
- **기대치 설정과 효과 측정**:
  - `engine.rs`는 전체 diff 중 `#14` 4%(351/8,162), `#16` 11%(692/6,440), `#46` +165줄이었으므로 분리는 멀티 레이어 PR 크기 축소가 아니라 **티켓별 읽을 엔진 제품 코드 범위 축소**(`#43` 23%, `#17` 30%, `#18` 39%, `#15` 55%)가 목적이다.
  - `#15`·`#17`의 운영 기록에서 워커 토큰·소요 시간과 리뷰어 최대 컨텍스트를 측정한다. 읽을 양이 30%로 줄어드는 `#17`에서도 Standards가 75%를 넘으면 파일 크기가 주원인이 아니므로 같은 이유로 `storage.rs`·`transport.rs`를 나누지 않는다.

---

## 2. `engine.rs` 최종 모듈 분리 설계

기존 `viewer.rs` + `viewer/flight.rs` 선례에 따라 **`crates/engine/src/engine.rs`(루트) + 제품 서브모듈 8개 + 시험 파일 1개**로 구성한다. Rust 하위 모듈은 부모의 비공개 항목을 볼 수 있으므로 `Inner`·`State`·`Attempt`를 루트에 비공개로 두어 필드 공개 확대를 0으로 유지한다. 새 트레이트·래퍼·상태 구조체는 도입하지 않는다.

아래 행 번호는 `a323f30` 기준이며, 실제 착수 시 `#46` 병합 커밋에서 다시 추출한다. 예상 줄 수는 `#46` HEAD(`146a41e`) 기준 추정치다.

| 파일 | 예상 줄 수 | `a323f30` 행 범위 | 핵심 소유 심볼 및 책임 |
|---|---:|---|---|
| `engine.rs` (루트) | ~1,050 | 58–59, 186–240, 324–359, 442–689, 736–897, 920–1071, 1465–1486, 1629–1666, 1708–1747, 2015–2046, 2473–2499, 2848–2865, 2996–3014, 3094–3110, 3142–3187, 3999–4004, 5463–5473, 5735–5760 | `Inner`·`State`·`Attempt`·`ActiveDbOps`(`pub(crate)` 유지), `open`/`shutdown`, `run_db_op`/`run_file_op`/`run_db_for_attempt`, `cover`·`stored_cover`, 설정, `completed_history` + `reset_completed_history`, 공통 오류 함수 |
| `engine/queue.rs` | ~1,020 | 41, 111–184, 376–440, 726–733, 1073–1137, 1289–1343, 1586–1627, 1749–2013, 2122–2471, 3016–3073, 4027–4048 | `MAX_ACTIVE_JOBS`, `plan_claim_indices`, 제출·제어·종료·복구 **4대 슬롯 배정 경로 전체**, `spawn_recovery_scheduler` |
| `engine/cleanup.rs` | ~880 | 691–724, 1345–1463, 1488–1584, 1675–1706, 2501–2661, 3075–3092, 3580–3997 | `PostProcessingGuard`, `remove_job`·`clear_completed_jobs`·`delete_job_files`, `DeletingOutputsGuard`, `spawn_staging_cleanup`, 잔여물·staging 정리 |
| `engine/worker.rs` | ~790 | 2048–2059, 4050–4134, 4176–4865 | `run_job`, `execute_job`(575줄 통째 이동), `begin_publishing`(비공개), `ReplacementPublish`, `publish_replacement_target` |
| `engine/slides.rs` | ~700 | 2061–2120, 2663–2708, 4157–4174, 4975–5461, 5762–5839 | `PreparedDownload`, 최초·재개 준비, 검증 기록·무효화·초기화, `update_progress_locked`(DB 잠금 호출 3곳과 결집 → 비공개), `report_slide_mismatch`, `archive_entries`, `accept_slide_body` (`worker → slides` 단방향) |
| `engine/rollback.rs` | ~520 | 3189–3578, 4136–4155, 4867–4973 | `RollbackOutcome`, 시작·실행 전·경합 교체 복원, `settle_backup_ancestors` |
| `engine/requests.rs` | ~450 | 361–374, 2867–2994, 5475–5733 + 전용 시험 6373–6402 | `ActiveHold`(`kind`만 `pub(super)`), 보류 전이·세션 세대·`ProbeTurn`, `wait_for_hold_clear`, `fetch_with_clearance`, `#46` `429` 재시도·전송 오류 매핑 |
| `engine/updates.rs` | ~300 | 48–56, 61–109, 899–918, 1670–1673, 2710–2846, 3125–3140 + `#46` 요청 제한 발행 3개 + 전용 시험 6337–6371 | `SpeedTracker`, `snapshot`·`subscribe`·`subscribe_updates`, `Inner::snapshot`, `revision`·발행 전체, `progress_ticker`, `#46` 요청 제한 동기화·발행 |
| `engine/listing_requests.rs` | ~270 (+시험) | 43–46, 242–322, 1139–1287, 3112–3122, 4006–4025 + 전용 시험 6001–6082 | `ListingRequests`·`ListingRequestGuard`, `load_listing`·`cancel_listing`·`cancel_listing_requests` (파서 `crate::listing`과 혼동 방지) |
| `engine/tests.rs` | ~410 | 5849–5999, 6084–6335 | 공통 시험 대역(`UnusedTransport`/`UnusedClearance`/`UnusedTrash`, `test_inner_with_running`) 및 교차 모듈 시험 2개(`settle_backup_ancestors`, `ListingRaceTransport` — 시험용 공개 확대 0) |

### `pub(super)` 공개 범위 (~40개 심볼 · 필드 4개)

- `updates`(9): `SpeedTracker`, `Inner::snapshot`, `snapshot_locked`, `publish_locked`, `publish_snapshot_locked`, `record_received_bytes`, `progress_ticker`, `sync_rate_limit_locked`, `publish_rate_limit_changes`
- `requests`(2): `ActiveHold`(필드 `kind`), `fetch_with_clearance`
- `listing_requests`(2): `ListingRequests`, `cancel_listing_requests`
- `slides`(8): `PreparedDownload`, `ResumedOutputContext`(필드 3개), `prepare_fresh_download`, `prepare_resumed_download`, `archive_entries`, `record_verified_slide_for_attempt`, `report_slide_mismatch`, `accept_slide_body`
- `rollback`(8): `RollbackOutcome`, `ended_replacement_error`, `rollback_replacement_for_job`, `roll_back_replacement`, `recover_unfinished_replacements_at_startup`, `roll_back_replacement_before_attempt`, `roll_back_competing_replacements`, `settle_backup_ancestors`
- `cleanup`(8): `PostProcessingGuard`, `begin_post_processing`, `deleting_output_keys`, `is_output_path_deleting`, `cleanup_pending_at_startup`, `cleanup_pending_leftovers`, `cleanup_staging`, `spawn_staging_cleanup`
- `queue`(2): `finish_job`, `spawn_recovery_scheduler`
- `worker`(1): `run_job`

---

## 3. 순수 이동 원칙, 실행 순서 및 검증 전략

### 허용 / 금지 범위

- **허용**: 비공개 서브모듈 선언(`mod`), `use`·경로 조정, 기존 `impl DownloaderEngine`/`impl Inner` 분산, 위 `pub(super)`, 그로 인한 `rustfmt` 줄바꿈(100자 초과 시그니처 예상: `finish_job`, `cleanup_pending_at_startup`, `run_job`, `archive_entries`), 전용 단위 시험 3개의 소유 모듈 이동.
- **금지**: 이름 변경, 함수 추출·합치기, 중복 제거, 시그니처·오류 문구·로그·원자 연산·가드 수명 변경, 주석 번역·개정(4768행의 오배치 문서 주석도 수정하지 않고 `ReplacementPublish`와 함께 이동 후 보고만 함), 시험 삭제·단언 완화·타임아웃 조정, `engine.rs`·`engine/*` 외 파일 수정.

### 커밋 분할 순서 (3개 워커 세션, 모듈당 1커밋, 피호출 모듈 우선)

| 세션 | 커밋 순서 | 비고 |
|---|---|---|
| **A** | `updates` → `requests` → `listing_requests` | `#46` 추가 영역 포함, 커밋마다 fmt·clippy·관련 시험 통과 |
| **B** | `slides` → `rollback` → `cleanup` | `cleanup` 완료 후 컨텍스트 확인, 150K~200K 초과 시 교체 |
| **C** | `queue` → `worker` → `tests` (+ 선택: 루트 `engine.rs` 머리글 잠금 순서 안내 주석 별도 1커밋) | 원문 이동 검증 완료 후 주석 커밋 분리 |

- **워커 필수 안전 지침**: 본문 재타이핑 금지(스크립트/원문 블록 그대로 이동), `engine.rs` 전체 재독 금지(배정표+컴파일 오류로 진행), 루트 `use`와 `E0255` 충돌하는 모듈명 금지(`replacement`, `staging`, `storage`, `archive`, `naming`, `output`, `sidecar`), `Instant`(tokio)/`StdInstant`(std) 별칭 유지, UTF-8(BOM 없음) 유지(PowerShell 5.1 인코딩 깨짐 방지), 허용 목록 밖 변경이 필요하면 즉시 멈추고 보고.
- **중단 안전성**: 커밋마다 독립 컴파일·시험 통과가 필수이므로, 뒤쪽 커밋에서 불가피한 로직 변경이 드러나면 그 앞 커밋까지만 병합할 수 있다.

### 검증 · 리뷰 · 릴리스 앱 확인

1. **심볼별 토큰 단위 본문 동일성 대조(필수, 오케스트레이터 수행)**: 이동 전후 각 심볼의 본문을 공백·끝 쉼표만 정규화해(문자열 리터럴 공백 보존) 비교하며, 허용 목록 밖 차이가 0건이어야 한다. `git diff --color-moved=dimmed-zebra --color-moved-ws=allow-indentation-change`는 보조로 쓴다.
2. **시험 목록·CI**: `cargo test -p hentaipaw-engine -- --list` 비교(이동한 단위 시험 3개의 경로 차이 외 개수·이름 일치), 전체 CI(`fmt`, `clippy -D warnings`, `cargo test --workspace`, Tauri 비의존성, 프런트엔드, NSIS, smoke) 통과. 이 PC 실행 시 `-- --skip real_recycle_bin --skip real_trash` 유지.
3. **위험 변경 판정 및 리뷰**:
   - **Spec 1명 + Standards 1명**(예상 추가 ~5,700~5,900줄 < `+10,000`줄).
   - **조건부 위험 변경 비해당, 구조 수정 비해당**(허용 밖 본문 차이 1건이라도 발견되면 즉시 승격·중단).
   - **Standards 지시**: 기존 본문의 동시성 결함 전면 재탐색을 배제하고, 아래 7개 불변식 + `Instant`/`StdInstant` 별칭의 **이동 전후 동일성**(이름 해석·가시성·잠금/가드 수명·비동기 경계·발행 순서·시험 검출력)을 확인한다. 우연히 찾은 기존 Blocking은 원인별 대표 1건만 보고하고 후속 이슈로 이관한다.
     - DB → 상태 잠금 순서 (`queue`, `slides`, `cleanup`, `rollback`, `listing_requests`, 루트)
     - 취소와 공개 시작의 DB 잠금 직렬화 (`worker`, `queue`)
     - 검증 기록 커밋 뒤 같은 DB 잠금 내 진행률 갱신 (`slides`)
     - `revision` 증가와 발행의 단일 상태 잠금 (`updates`)
     - 보류 번호·세션 세대·`ProbeTurn` (`requests`)
     - 종료 깃발·`tasks` 등록·`ActiveDbOps` 대기 (루트, `queue`, `requests`, `cleanup`)
     - `cleanup_turn` → `lifecycle` → `deletion_gate` 순서 (`cleanup`, `worker`)
   - 수정 커밋에서 제품 동작 변화·기존 시험 약화가 없으면 규칙대로 재검토 생략 가능.
4. **릴리스 앱 확인**: 격리된 로컬 시험 서버에서 경량 1회(추가 → 받기 → 일시정지·재개 → 완료 → 재시작 유지, **Listing** 창 열기·닫기) + 완료 결과물 열기·작은 시험 작품 1개 삭제·**Completed History** 유지 확인. (심볼 대조에서 허용 밖 차이가 나오면 `#46` 60초 `429` 포함 6개 시나리오 전체 확대.)

---

## 4. 보너스 발견 (`#15` 후속 검증 항목)

두 위원이 `#46`(`146a41e`)의 `transport.rs`에서 `RateLimitWaiter::Job(String)` 키가 `#15`의 **같은 Download Job 내 복수 Slide 동시 대기** 시 다음 두 문제를 일으킬 수 있음을 교차 확인했다.

- **같은 서버 대기**: 한 요청이 끝나며 `WaiterRegistration::drop`이 작업의 표시를 지우면 남은 요청이 깨어나 재등록하며 표시가 깜빡이고 `#46` 계약 12번("시작과 끝을 한 번씩 알린다")이 깨질 수 있다.
- **서로 다른 서버 대기**: 두 요청이 같은 키에 다른 마감을 번갈아 덮어써 대기가 끝날 때까지 서로를 계속 깨우는 busy-loop가 생길 수 있다.

이번 분리 티켓에서는 수정하지 않고, `#15` 이슈의 검증 항목으로 이관한다.

---

## 5. 위원회 이견과 조율 요약

| 쟁점 | 초기 이견 (Opus 5.6 vs Astra 6.3) | 최종 합의 |
|---|---|---|
| **`#43` 순서** | Opus: `분리 → #43 → #15` / Astra: `분리 → #15 → #43` | **Astra 수용(`분리 → #15 → #43`)** — `.subscribe()` 5곳 중 3곳이 `#15` 회귀 관찰에 쓰이며 이중 복제 병목 실측 없음(`#15` 새 시험은 `subscribe_updates()`만 사용) |
| **모듈 명칭·경계·시험** | Opus: `worker`에 진행률·검증, 루트에 `snapshot`·`ActiveHold`, 시험 `test_support.rs` / Astra: `slides`에 진행률·검증, `updates`에 `snapshot`·구독, `listings`에 표지, 시험 `tests.rs` | **절충** — `worker`·`listing_requests` 명칭 유지, 검증·진행률→`slides`(`worker→slides` 단방향), `snapshot`·구독→`updates`, `ActiveHold`→`requests`, 표지·`reset_completed_history`→루트, 단위 시험 전용 3개는 각 모듈·나머지+공용은 `tests.rs`(시험용 공개 확대 0) |
| **커밋 수·비이동 커밋** | Opus: 6커밋 + C6(잠금 순서 주석 + `replacement.rs:5` 정리) / Astra: 9커밋, 타 파일 무수정 | **모듈당 1커밋(피호출 우선) + 타 파일 무수정** — diff를 `engine.rs`·`engine/*`로 한정(루트 머리글 잠금 순서 주석만 마지막 별도 커밋으로 선택 허용) |
| **위험 변경·Standards** | Opus: 비해당, 기존 동시성 문제 지적 제외 / Astra: 불변식 보존 확인 명시 | **조건부 비해당 + 불변식 7종 보존 동일성만 확인**(전면 재탐색 금지, 우연히 찾은 기존 Blocking은 대표 1건 보고 후 후속 이슈 이관) |
| **릴리스 앱 확인** | Opus: 경량 1회 / Astra: `#46` 60초 `429`·삭제 포함 6시나리오 | **경량 1회 + 완료 결과물 열기·작은 작품 1개 삭제·Completed History 유지**(`429` 60초 대기는 기존 시험 + `master` 묶음 확인) |
