/**
 * 사용자가 보거나 듣는 모든 한국어 문구. 키는 `docs/ux/main-window.md` 7절,
 * `docs/ux/url-intake.md` 5절, `docs/ux/settings.md` 6절,
 * `docs/ux/clearance.md` 6절, `docs/ux/redownload.md` 8절, `docs/ux/queue.md` 7절,
 * `docs/ux/listing.md` 9절을 따른다.
 *
 * 치환 값 뒤에는 앞 글자에 따라 달라지는 조사(은/는, 을/를 등)를 붙이지 않는다.
 * 고칠 때도 지킨다.
 */
import type { ConcurrencyLimit, EngineError, ErrorCode, JobCommand, JobStatus } from './backend'

export const text = {
  'app.title': 'HentaiPaw Downloader',

  'header.settings': '설정',

  'clearance.badge.idle': '보안 인증',
  'clearance.badge.required': '보안 인증 필요',
  'clearance.badge.verifying': '인증 창 열림',
  'clearance.badge.verifyingAria': '보안 인증: 인증 창 열림',
  'clearance.badge.checking': '보안 인증 확인 중',
  'clearance.badge.ready': '보안 인증 완료',
  'clearance.badge.failed': '보안 인증 실패',
  /** 셸이 만드는 인증 창의 제목. 화면에서는 쓰지 않는다. */
  'clearance.windowTitle': '보안 인증 · HentaiPaw Downloader',
  'clearance.closeAria': '닫기',
  'clearance.title.idle': '보안 인증',
  'clearance.title.required': '보안 인증 필요',
  'clearance.title.verifying': '인증 창 열림',
  'clearance.title.checking': '보안 인증 확인 중',
  'clearance.title.ready': '보안 인증 완료',
  'clearance.title.failed': '보안 인증 실패',
  'clearance.body.idle':
    '아직 사이트에서 보안 인증을 요청하지 않았습니다. 필요하면 인증 창을 미리 열어 사이트 접속을 확인할 수 있습니다.',
  'clearance.body.required':
    '사이트에서 보안 인증을 요청했습니다. 인증 창에서 인증을 마쳐 주세요. 완료되면 보류된 다운로드 작업이 자동으로 이어집니다.',
  'clearance.body.verifying': '열린 인증 창에서 보안 인증을 마쳐 주세요. 그다음 앱이 결과를 확인합니다.',
  'clearance.body.verifyingHint':
    '인증 요청으로 열린 창은 통과하면 자동으로 닫힙니다. 직접 연 창은 인증을 마친 뒤 닫아 주세요.',
  'clearance.body.checking':
    '사이트에 정상적으로 접속할 수 있는지 확인하는 중입니다. 네트워크 상태에 따라 시간이 조금 걸릴 수 있습니다.',
  'clearance.body.ready':
    '이제 사이트에 접속할 수 있습니다. 보류된 다운로드 작업이 있으면 자동으로 이어집니다.',
  'clearance.body.failedNext':
    '인증 창을 다시 열어 보안 인증을 마쳐 주세요. 완료되면 보류된 다운로드 작업이 자동으로 이어집니다.',
  'clearance.action.open': '인증 창 열기',
  'clearance.action.focus': '인증 창 앞으로 가져오기',
  'clearance.action.reopen': '인증 창 다시 열기',
  'clearance.action.opening': '창 여는 중...',
  'clearance.action.checking': '확인 중...',

  'hold.clearance.title': '보안 인증 필요',
  'hold.clearance.body':
    '사이트에서 보안 인증을 요청해 다운로드를 보류했습니다. 인증을 마치면 자동으로 이어집니다.',
  'hold.clearanceVerifying.title': '보안 인증 진행 중',
  'hold.clearanceVerifying.body':
    '열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 다운로드가 자동으로 이어집니다.',
  'hold.clearanceChecking.title': '보안 인증 확인 중',
  'hold.clearanceChecking.body':
    '보안 인증 결과를 확인하는 중입니다. 통과하면 다운로드가 자동으로 이어집니다.',
  'hold.clearanceFailed.title': '보안 인증 실패',
  'hold.clearanceFailed.body':
    "보안 인증을 확인하지 못했습니다. 인증 창을 다시 열어 주세요. 원인은 오른쪽 위 '보안 인증 실패'에서 확인할 수 있습니다.",
  'hold.clearanceRejected.title': '보안 인증 다시 필요',
  'hold.clearanceRejected.body':
    '보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 다운로드가 자동으로 이어집니다.',
  'hold.network.title': '서버에 연결할 수 없음',
  'hold.network.body':
    '서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.',
  'hold.rateLimit.title': '서버 요청 제한으로 대기 중',
  'hold.rateLimit.body': (remaining: string) =>
    `약 ${remaining} 후 다운로드가 자동으로 이어집니다.`,
  'hold.rateLimit.bodySoon': '곧 다운로드가 자동으로 이어집니다.',
  'duration.seconds': (seconds: number) => `${seconds}초`,
  'duration.minutes': (minutes: number) => `${minutes}분`,
  'duration.minutesSeconds': (minutes: number, seconds: number) => `${minutes}분 ${seconds}초`,
  'duration.hours': (hours: number) => `${hours}시간`,
  'duration.hoursMinutes': (hours: number, minutes: number) => `${hours}시간 ${minutes}분`,

  'settings.title': '설정',
  'settings.closeAria': '닫기',
  'settings.loading': '설정을 불러오는 중...',
  'settings.retryLoad': '다시 불러오기',
  'settings.retryingLoad': '불러오는 중...',
  'settings.group.storage': '저장',
  'settings.storage.scopeHelp':
    '변경한 저장 설정은 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 설정을 유지합니다.',
  'settings.downloadRoot.label': '저장 폴더',
  'settings.downloadRoot.browse': '찾아보기...',
  'settings.outputTemplate.label': '저장 경로 이름 규칙',
  'settings.outputTemplate.help':
    '아래 항목을 누르면 커서 위치에 들어갑니다. /를 쓰면 하위 폴더로 나뉩니다.',
  'settings.outputTemplate.reset': '기본값으로 되돌리기',
  'settings.outputTemplate.tokensAria': '이름에 넣을 항목',
  'settings.outputTemplate.token.artist': '작가',
  'settings.outputTemplate.token.title': '제목',
  'settings.outputTemplate.token.id': '작품 번호',
  'settings.outputTemplate.token.group': '그룹',
  'settings.outputTemplate.token.parody': '원작',
  'settings.outputTemplate.token.character': '캐릭터',
  'settings.outputTemplate.token.language': '언어',
  'settings.outputTemplate.token.category': '분류',
  'settings.outputTemplate.previewLabel': '예시 작품 저장 경로',
  'settings.outputTemplate.previewBothNote':
    '같은 위치에 같은 이름의 .cbz 파일도 함께 저장됩니다.',
  'settings.outputTemplate.previewCalculating': '계산 중...',
  'settings.outputTemplate.previewNeedsRoot': '저장 폴더를 입력하면 예시 경로를 표시합니다.',
  'settings.outputTemplate.previewInvalidRoot':
    '저장 폴더가 올바르지 않아 예시 경로를 표시할 수 없습니다.',
  'settings.outputMode.label': '저장 형식',
  'settings.outputMode.folder.label': '폴더만',
  'settings.outputMode.folder.help': '이미지를 작품 폴더에 그대로 저장합니다.',
  'settings.outputMode.cbz.label': '.cbz 파일만',
  'settings.outputMode.cbz.help':
    '이미지를 만화 리더에서 열 수 있는 .cbz 파일 하나로 묶어 저장합니다.',
  'settings.outputMode.folderAndCbz.label': '폴더와 .cbz 둘 다',
  'settings.outputMode.folderAndCbz.help':
    '작품 폴더와 .cbz 파일을 함께 저장합니다. 저장 공간을 약 두 배 사용합니다.',
  'settings.metadataSidecars.label': '메타데이터 파일 저장',
  'settings.metadataSidecars.help':
    '완료된 작품의 폴더나 .cbz 파일 안에 제목과 작가 같은 작품 정보를 ComicInfo.xml과 info.json으로 함께 저장합니다. 이 파일을 지원하는 만화 리더나 미디어 서버에서 작품 정보를 볼 수 있습니다.',
  'settings.group.concurrency': '동시 다운로드',
  'settings.concurrency.scopeHelp':
    '저장하면 이미 추가된 다운로드 작업에도 바로 적용됩니다. 값을 낮춰도 이미 받고 있는 것은 끊기지 않습니다. 값을 많이 높이면 사이트에서 요청을 제한할 수 있습니다.',
  'settings.concurrency.jobs.label': '동시에 받는 다운로드 작업 수',
  'settings.concurrency.jobs.help': '한 번에 함께 진행할 다운로드 작업 수입니다. (1~5)',
  'settings.concurrency.slides.label': '작업마다 동시에 받는 이미지 수',
  'settings.concurrency.slides.help':
    '진행 중인 작업 하나에서 동시에 받는 이미지 수입니다. (1~10)',
  'settings.concurrency.requests.label': '앱 전체 동시 요청 수',
  'settings.concurrency.requests.help':
    '앱 전체에서 동시에 보내는 요청의 최대 수입니다. 위 두 값을 높여도 이 한도를 넘지 않으며, 이미지뿐 아니라 표지와 목록을 불러오는 요청도 함께 셉니다. (8~12)',
  'settings.group.listing': '목록',
  'settings.listing.batchPages.label': '한 번에 불러올 페이지 수',
  'settings.listing.batchPages.help':
    '목록 선택 창에서 한 번에 불러오는 최대 페이지 수입니다. 저장한 뒤 새로 시작하는 불러오기부터 적용됩니다. (1~50)',
  'settings.group.proxy': '프록시',
  'settings.proxy.scopeHelp':
    '프록시 설정을 바꿔 저장하면 바로 적용되며, 진행 중인 요청은 새 설정으로 다시 보냅니다. 열려 있던 인증 창은 닫히고, 보안 인증이 다시 필요할 수 있습니다.',
  'settings.proxy.mode.label': '연결 방식',
  'settings.proxy.mode.system.label': '시스템 기본값',
  'settings.proxy.mode.system.help':
    'Windows에 수동으로 설정한 프록시와 예외 목록을 따릅니다. 자동 프록시 설정은 지원하지 않습니다.',
  'settings.proxy.mode.direct.label': '직접 연결',
  'settings.proxy.mode.direct.help':
    '시스템 프록시 설정을 무시하고 사이트에 직접 연결합니다.',
  'settings.proxy.mode.http.label': 'HTTP',
  'settings.proxy.mode.socks5.label': 'SOCKS5',
  'settings.proxy.address.label': '프록시 주소',
  'settings.proxy.address.placeholder': '127.0.0.1:7890',
  'settings.proxy.address.help':
    '호스트:포트 형식으로 입력해 주세요. (예: 127.0.0.1:7890, IPv6는 [::1]:7890) 계정이 필요한 프록시는 지원하지 않습니다.',
  'settings.cancel': '취소',
  'settings.save': '저장',
  'settings.saving': '저장 중...',
  'settings.discard.prompt': '저장하지 않은 변경 사항이 있습니다.',
  'settings.discard.keepEditing': '계속 편집',
  'settings.discard.confirm': '저장하지 않고 닫기',
  'settings.picker.failed':
    '폴더 선택 창을 열지 못했습니다. 경로를 직접 입력해 주세요.',

  'settings.group.history': '완료 기록',
  'settings.history.help':
    '이미 받은 작품을 다시 추가할 때 중복을 알려 주는 기록입니다. 초기화해도 저장된 파일과 다운로드 작업 목록은 그대로 남습니다.',
  'settings.history.reset': '완료 기록 초기화',
  'settings.history.resetting': '초기화 중...',
  'settings.history.confirmPrompt':
    '완료 기록을 모두 지웁니다. 저장된 파일과 다운로드 작업 목록은 그대로 남지만, 앞으로는 이미 받은 작품을 다시 추가해도 묻지 않고 새로 받습니다. 되돌릴 수 없습니다.',
  'settings.history.keep': '기록 유지',
  'settings.history.confirm': '완료 기록 지우기',
  'settings.history.done': '완료 기록을 초기화했습니다.',

  'duplicate.titleSingle': '이미 받은 작품',
  'duplicate.titleMultiple': (count: number) => `이미 받은 작품 ${count}건`,
  'duplicate.closeAria': '닫기',
  'duplicate.addedNotice': (added: number) =>
    `같은 제출의 새 작품 ${added}건은 이미 다운로드 작업에 추가했습니다.`,
  'duplicate.replaceInfo':
    '다시 받으면 새 파일을 모두 받아 확인한 뒤에 기존 파일과 바꿉니다. 도중에 실패하거나 취소해도 기존 파일은 그대로 남습니다.',
  'duplicate.replaceScope':
    '지금 설정으로 저장하며, 같은 위치에 있는 기존 파일만 바꿉니다. 직접 넣은 파일이 있는 폴더는 그대로 두고 새 이름으로 저장합니다. 기존 이미지를 직접 고쳤다면 고친 내용은 사라집니다.',
  'duplicate.listAriaLabel': '이미 받은 작품 목록',
  'duplicate.completedAtLabel': '완료 시각:',
  'duplicate.lastLocationLabel': '마지막 저장 위치:',
  'duplicate.noLocation': '저장 위치 없음',
  'duplicate.skip': '건너뛰기',
  'duplicate.forceSingle': '다시 받기',
  'duplicate.forceMultiple': '모두 다시 받기',
  'duplicate.forcing': '추가 중...',

  'listing.title': '목록 선택',
  'listing.titleProgress': (current: number, total: number) => `목록 선택 (${current} / ${total})`,
  'listing.closeAria': '닫기',
  'listing.kind.artist': '작가',
  'listing.kind.tag': '태그',
  'listing.kind.parody': '원작',
  'listing.kind.group': '그룹',
  'listing.kind.character': '캐릭터',
  'listing.kind.category': '분류',
  'listing.kind.search': '검색',
  'listing.kind.rank': '순위',
  'listing.kind.home': '홈',
  'listing.listAriaLabel': '목록의 작품',
  'listing.loading': '목록을 불러오는 중...',
  'listing.selectionSummary': (total: number, selected: number) =>
    `작품 ${total}개 중 ${selected}개 선택`,
  /** 가운데 조각만 색이 다르다. */
  'listing.selectionSummaryWithRedownload': (
    total: number,
    selected: number,
    redownload: number,
  ): [string, string, string] => [
    `작품 ${total}개 중 ${selected}개 선택 (`,
    `다시 받기 ${redownload}개`,
    ')',
  ],
  'listing.selectionFiltered': (visible: number, selected: number, hidden: number) =>
    `보이는 작품 ${visible}개 중 ${selected}개 선택 · ${hidden}개 숨김`,
  /** 가운데 조각만 색이 다르다. */
  'listing.selectionFilteredWithRedownload': (
    visible: number,
    selected: number,
    redownload: number,
    hidden: number,
  ): [string, string, string] => [
    `보이는 작품 ${visible}개 중 ${selected}개 선택 (`,
    `다시 받기 ${redownload}개`,
    `) · ${hidden}개 숨김`,
  ],
  'listing.selectNew': '새 작품 모두 선택',
  'listing.selectNewTooltip':
    '이미 받은 작품과 이미 다운로드 작업에 있는 작품은 제외하고 새 작품만 모두 선택합니다.',
  'listing.selectNewFilteredTooltip':
    '지금 필터 조건에 맞는 새 작품만 선택합니다. 이미 받은 작품과 다운로드 작업에 있는 작품은 제외합니다.',
  'listing.deselectAll': '모두 해제',
  'listing.deselectAllTooltip':
    '선택한 작품을 모두 해제합니다. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.',
  'listing.deselectAllFilteredTooltip':
    '숨은 작품을 포함해 선택한 작품을 모두 해제합니다. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.',
  'listing.badge.langUnknown': '언어 미확인',
  'listing.badge.langUnknownAria': '언어: 미확인',
  'listing.badge.langUnknownTooltip':
    "목록에서 언어를 읽지 못했습니다. '언어 확인'을 누르면 작품 페이지에서 확인합니다.",
  'listing.badge.langResolving': '언어 확인 중...',
  'listing.badge.langResolvingAria': '언어: 확인 중',
  'listing.badge.langResolvingTooltip': '작품 페이지에서 언어를 확인하는 중입니다.',
  'listing.badge.langNone': '언어 없음',
  'listing.badge.langNoneAria': '언어: 정보 없음',
  'listing.badge.langNoneTooltip': '작품 페이지에도 언어 정보가 없습니다.',
  'listing.badge.langFailed': '언어 확인 실패',
  'listing.badge.langFailedAria': '언어: 확인 실패',
  'listing.badge.langFailedTooltip': '언어를 확인하지 못했습니다. 다시 시도할 수 있습니다.',
  'listing.badge.langFailedReasonTooltip': (message: string) =>
    `언어를 확인하지 못했습니다: ${message}`,
  'listing.badge.otherLanguage': '다른 언어',
  'listing.badge.otherLanguageTooltip':
    '선택한 언어와 다르지만 직접 선택해 두어 남겼습니다. 필터를 바꾸면 새 조건을 따릅니다.',
  'listing.badge.completed': '이미 받은 작품',
  'listing.badge.completedTooltip':
    '이미 받은 작품입니다. 선택하면 지금 설정으로 다시 받아 기존 파일과 바꿉니다.',
  'listing.badge.inQueue': '다운로드 작업에 있음',
  'listing.badge.inQueueTooltip': '이미 다운로드 작업에 있어 선택할 수 없습니다.',
  'listing.redownloadNotice': (count: number) =>
    `이미 받은 작품 ${count}개를 지금 설정으로 다시 받습니다. 새 파일을 모두 받아 확인한 뒤 같은 위치의 기존 파일과 바꾸며, 실패하거나 취소해도 기존 파일은 그대로 남습니다.`,
  'listing.addEmpty': '선택한 작품 추가',
  'listing.addCount': (count: number) => `작품 ${count}개 추가`,
  'listing.adding': '추가 중...',
  'listing.addWhileCollectingTooltip': '불러오기를 멈추고 지금 선택한 작품만 추가합니다.',
  'listing.addWhileResolvingTooltip': '언어 확인을 멈추고 지금 선택한 작품만 추가합니다.',
  'listing.addWhileBusyTooltip':
    '불러오기와 언어 확인을 멈추고 지금 선택한 작품만 추가합니다.',
  'listing.close': '닫기',
  'listing.skipCurrent': '이 목록 건너뛰기',
  'listing.closeAll': '남은 목록 모두 닫기',
  'listing.retry': '다시 시도',
  'listing.pages.collecting': (pages: string, next: number) =>
    `${pages}페이지 불러옴 · ${next}페이지 불러오는 중...`,
  'listing.pages.collectingRange': (pages: string, from: number, to: number, next: number) =>
    `${pages}페이지 불러옴 (범위 ${from}~${to}) · ${next}페이지 불러오는 중...`,
  'listing.pages.stopped': (pages: string) => `${pages}페이지 불러옴 · 불러오기 멈춤`,
  'listing.pages.stoppedRange': (pages: string, from: number, to: number) =>
    `${pages}페이지 불러옴 (범위 ${from}~${to}) · 불러오기 멈춤`,
  'listing.pages.batchPaused': (pages: string) => `${pages}페이지 불러옴 · 이어서 불러올 수 있음`,
  'listing.pages.batchPausedRange': (pages: string, from: number, to: number) =>
    `${pages}페이지 불러옴 (범위 ${from}~${to}) · 이어서 불러올 수 있음`,
  'listing.pages.complete': (pages: string) => `${pages}페이지 불러옴 · 목록 끝`,
  'listing.pages.rangeComplete': (pages: string) => `${pages}페이지 불러옴 · 지정 범위 완료`,
  'listing.pages.singlePage': (page: string) => `${page}페이지만 불러옴`,
  'listing.pages.singlePageEmpty': (page: number) => `${page}페이지에 작품 없음`,
  'listing.pages.stop': '불러오기 멈추기',
  'listing.pages.stopTooltip':
    '지금 진행 중인 페이지 불러오기를 멈춥니다. 이미 불러온 작품과 선택은 그대로 남습니다.',
  'listing.pages.loadMore': (count: number) => `페이지 ${count}개 더 불러오기`,
  'listing.pages.loadMoreTooltip': (count: number) =>
    `아직 불러오지 않은 페이지부터 최대 ${count}개를 이어서 불러옵니다.`,
  'listing.pages.retryFrom': (page: number) => `${page}페이지부터 다시 불러오기`,
  'listing.pages.loadAll': '1페이지부터 불러오기',
  'listing.pages.loadAllTooltip': (count: number) =>
    `1페이지부터 최대 ${count}페이지씩 불러옵니다. 이미 불러온 페이지와 작품 선택은 그대로 남습니다.`,
  'listing.pages.rangeToggle': '페이지 범위',
  'listing.pages.rangeLabel': '페이지 범위',
  'listing.pages.rangeStartAria': '시작 페이지',
  'listing.pages.rangeEndAria': '끝 페이지',
  'listing.pages.rangeStartPlaceholder': '시작',
  'listing.pages.rangeEndPlaceholder': '끝',
  'listing.pages.rangeUnit': '페이지',
  'listing.pages.rangeSubmit': '불러오기',
  'listing.pages.rangeCancel': '취소',
  'listing.pages.rangeErrorEmpty': '시작 페이지와 끝 페이지를 모두 입력해 주세요.',
  'listing.pages.rangeErrorInvalid': '페이지 번호는 1 이상의 숫자로 입력해 주세요.',
  'listing.pages.rangeErrorOrder': '시작 페이지는 끝 페이지보다 클 수 없습니다.',
  'listing.pages.errorSummary': (page: number, message: string) =>
    `${page}페이지 불러오기 실패: ${message}`,
  'listing.pages.holdProgress': (pages: string, next: number) =>
    `${pages}페이지 불러옴 (${next}페이지 대기 중)`,
  'listing.lang.label': '언어',
  'listing.lang.groupAria': '언어 필터',
  'listing.lang.all': '전체',
  'listing.lang.chipTooltip': '선택한 언어의 작품만 봅니다. 여러 언어를 함께 고를 수 있습니다.',
  'listing.lang.countSr': '개',
  'listing.lang.stateKnown': (count: number) => `언어 확인됨 ${count}`,
  'listing.lang.stateUnknown': (count: number) => `미확인 ${count}`,
  'listing.lang.stateResolving': (count: number) => `확인 중 ${count}`,
  'listing.lang.stateUnavailable': (count: number) => `확인 불가 ${count}`,
  'listing.lang.includeUnknown': '언어를 모르는 작품도 선택',
  'listing.lang.includeUnknownTooltip':
    '언어 필터를 쓸 때 언어를 확인하지 못한 새 작품도 자동으로 선택합니다. 직접 고른 작품은 이 설정과 관계없이 유지됩니다.',
  'listing.lang.resolve': (count: number) => `언어 확인 (${count})`,
  'listing.lang.resolveTooltip': (count: number) =>
    `언어가 확인되지 않은 작품 ${count}개의 언어를 확인합니다.`,
  'listing.lang.retryFailed': (count: number) => `실패 ${count}개 다시 확인`,
  'listing.lang.retryFailedTooltip': (count: number) =>
    `언어를 확인하지 못한 작품 ${count}개를 다시 확인합니다.`,
  'listing.lang.cancelResolve': '확인 취소',
  'listing.lang.cancelResolveTooltip':
    '진행 중인 언어 확인을 취소합니다. 이미 확인한 언어는 남습니다.',
  'listing.empty.title': '표시할 작품이 없습니다',
  'listing.empty.body':
    '이 목록에 해당하는 작품이 없거나, 범위를 벗어난 페이지일 수 있습니다.',
  'listing.error.layoutHint':
    '일시적인 응답 오류가 아니라면 앱 업데이트가 필요할 수 있습니다.',
  'listing.hold.clearance.body':
    '사이트에서 보안 인증을 요청해 목록을 불러오지 못하고 있습니다. 인증을 마치면 자동으로 이어서 불러옵니다.',
  'listing.hold.clearanceVerifying.body':
    '열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 목록을 자동으로 이어서 불러옵니다.',
  'listing.hold.clearanceChecking.body':
    '보안 인증 결과를 확인하는 중입니다. 통과하면 목록을 자동으로 이어서 불러옵니다.',
  'listing.hold.clearanceFailed.body':
    '보안 인증을 확인하지 못했습니다. 인증 창을 다시 열어 주세요.',
  'listing.hold.clearanceRejected.body':
    '보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 목록을 자동으로 이어서 불러옵니다.',
  'listing.hold.network.body':
    '서버 연결이 계속 실패해 목록을 불러오지 못하고 있습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어서 불러옵니다.',
  'listing.hold.rateLimit.body': (remaining: string) =>
    `약 ${remaining} 후 목록을 자동으로 이어서 불러옵니다.`,
  'listing.hold.rateLimit.bodySoon': '곧 목록을 자동으로 이어서 불러옵니다.',
  'listing.resolveHold.waiting': '언어 확인 대기 중',
  'listing.resolveHold.clearance.body':
    '사이트에서 보안 인증을 요청해 언어를 확인하지 못하고 있습니다. 인증을 마치면 자동으로 이어서 확인합니다.',
  'listing.resolveHold.clearanceVerifying.body':
    '열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 언어를 자동으로 이어서 확인합니다.',
  'listing.resolveHold.clearanceChecking.body':
    '보안 인증 결과를 확인하는 중입니다. 통과하면 언어를 자동으로 이어서 확인합니다.',
  'listing.resolveHold.clearanceRejected.body':
    '보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 언어를 자동으로 이어서 확인합니다.',
  'listing.resolveHold.network.body':
    '서버 연결이 계속 실패해 언어를 확인하지 못하고 있습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어서 확인합니다.',
  'listing.resolveHold.rateLimit.body': (remaining: string) =>
    `약 ${remaining} 후 언어를 자동으로 이어서 확인합니다.`,
  'listing.resolveHold.rateLimit.bodySoon': '곧 언어를 자동으로 이어서 확인합니다.',

  'input.sectionAriaLabel': '작품·목록 URL 입력',
  'input.label': '작품·목록 URL',
  'input.placeholder': 'https://hentaipaw.com/articles/123456',
  'input.helper':
    '작품이나 목록 URL, 또는 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나, 링크를 창에 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)',
  'input.submit': '다운로드',
  'input.submitting': '추가 중...',

  'intake.dismissAria': '결과 닫기',
  'intake.summary.none': '추가할 수 있는 작품이나 목록 URL을 찾지 못했습니다.',
  'intake.summary.added': (added: number) => `작품 ${added}건을 추가했습니다.`,
  'intake.summary.dupOnly': (duplicates: number) =>
    `이미 대기·진행·일시정지 중인 작품 ${duplicates}건은 중복으로 건너뛰었습니다.`,
  'intake.summary.addedAndDup': (added: number, duplicates: number) =>
    `작품 ${added}건을 추가했습니다. 중복 ${duplicates}건은 건너뛰었습니다.`,
  'intake.summary.completedSkippedOnly': (skipped: number) =>
    `이미 받은 작품 ${skipped}건은 건너뛰었습니다.`,
  'intake.summary.mixedDupOnly': (duplicates: number) =>
    `중복 ${duplicates}건은 건너뛰었습니다.`,
  'intake.summary.listingNoneAdded': '목록에서 추가한 작품이 없습니다.',

  'drop.validTitle': '여기에 놓아 다운로드 작업 추가',
  'drop.validBody': '브라우저 링크나 텍스트에서 작품이나 목록 URL을 자동으로 추출합니다.',
  'drop.unsupportedTitle': '파일이나 이미지는 지원하지 않습니다',
  'drop.unsupportedBody': '브라우저에서 링크나 텍스트를 끌어다 놓아 주세요.',
  'drop.notice.empty': '끌어다 놓은 항목에 텍스트나 URL이 없습니다.',

  'boot.loading': '다운로드 작업을 불러오는 중...',
  'boot.error.title': '다운로더에 연결할 수 없습니다',
  'boot.error.body': '시작할 때 백그라운드 서비스가 응답하지 않았습니다.',
  'boot.error.retry': '다시 연결',
  'boot.error.retrying': '연결 중...',

  'empty.title': '다운로드 작업이 없습니다',
  'empty.body':
    "위 입력란에 작품이나 목록 URL, 또는 글을 붙여넣고 '다운로드'를 누르거나, 브라우저 링크를 창에 끌어다 놓으면 이미지가 저장됩니다.",

  'queue.heading': '다운로드 작업',
  'queue.tabsAriaLabel': '다운로드 작업 상태',
  'queue.tab.all': '전체',
  'queue.tab.active': '진행/대기',
  'queue.tab.completed': '완료',
  'queue.tab.failed': '실패',
  'queue.tabCountSr': '건',
  'queue.searchAriaLabel': '작업 검색',
  'queue.searchPlaceholder': '제목, 작가, 작품 번호 검색',
  'queue.searchClear': '검색어 지우기',
  'queue.searchResultCount': (count: number) => `검색 결과 ${count}건`,
  'queue.showAllTab': '전체 탭에서 보기',
  'queue.listAriaLabel': '다운로드 작업 영역',
  'queue.clearCompleted': '완료 항목 비우기',
  'queue.clearCompletedCount': (count: number) => `완료 항목 비우기 (${count})`,
  'queue.clearCompletedAria': (count: number) => `완료 항목 비우기 (${count}건 전체)`,
  'queue.clearingCompleted': '비우는 중...',
  'queue.clearCompletedTooltip':
    '완료된 작업 전체를 목록에서 지웁니다. 탭이나 검색으로 가려진 완료 항목도 함께 지워지며, 저장된 파일과 완료 기록은 남습니다.',
  'queue.emptyTab.active': '진행 중이거나 대기 중인 작업이 없습니다.',
  'queue.emptyTab.completed': '완료된 작업이 없습니다.',
  'queue.emptyTab.failed': '실패한 작업이 없습니다.',
  'queue.emptySearch.title': '검색 결과가 없습니다.',
  'queue.emptySearch.help': '제목, 작가(또는 그룹), 작품 번호로 검색할 수 있습니다.',
  'queue.emptySearch.inTabTitle': (tab: string) => `${tab} 탭에는 검색 결과가 없습니다.`,
  'queue.emptySearch.otherTabHint': (count: number) =>
    `전체 탭에 일치하는 작업 ${count}건이 있습니다.`,

  'status.queued': '대기 중',
  'status.resolving': '확인 중',
  'status.downloading': '다운로드 중',
  'status.held': '보류 중',
  'status.paused': '일시정지',
  'status.completed': '완료',
  'status.failed': '실패',
  'status.cancelled': '취소',

  'row.articleIdFallback': (articleId: number) => `작품 #${articleId}`,
  'row.replaceBadge': '다시 받기',
  'row.replaceBadgeTitle':
    '이미 받은 작품을 다시 받는 작업입니다. 완료되면 같은 위치의 기존 파일을 새 파일로 바꿉니다.',
  'row.queuedMeta': '작품 정보 확인 대기 중',
  'row.resolvingMeta': '작품 정보와 이미지 구성을 확인하는 중...',
  'row.artistUnknown': '작가 미상',
  'row.artistOverflow': (first: string, second: string, remaining: number) =>
    `${first}, ${second} 외 ${remaining}명`,
  'row.groupTooltip': (groups: string) => `그룹: ${groups}`,
  'row.languageMissing': '알 수 없음',
  'row.languageMissingAria': '언어: 알 수 없음',
  'row.languageUnrecognizedAria': (name: string) => `언어: ${name}`,

  'progress.ariaLabel': (title: string) => `다운로드 진행률: ${title}`,
  'progress.queued': '대기 중',
  'progress.resolving': '작품 확인 중...',
  'progress.ariaResolving': '작품 확인 중',
  'progress.starting': '다운로드 시작 중...',
  'progress.unknownCount': (completed: number) => `이미지 ${completed}장 다운로드됨`,
  'progress.knownCount': (completed: number, total: number, percent: number) =>
    `이미지 ${completed} / ${total} · ${percent}%`,
  'progress.ariaKnown': (completed: number, total: number, percent: number) =>
    `이미지 ${total}장 중 ${completed}장 완료, ${percent}%`,
  'progress.ariaUnknown': (completed: number) =>
    `이미지 ${completed}장 다운로드됨, 전체 수량 미정`,
  'progress.held': '보류 중',
  'progress.ariaHeldKnown': (completed: number, total: number, percent: number) =>
    `보류 중, 이미지 ${total}장 중 ${completed}장 완료, ${percent}%`,
  'progress.ariaHeldUnknown': (completed: number) =>
    `보류 중, 이미지 ${completed}장 다운로드됨, 전체 수량 미정`,
  'progress.paused': '일시정지됨',
  'progress.ariaPausedKnown': (completed: number, total: number, percent: number) =>
    `일시정지됨, 이미지 ${total}장 중 ${completed}장 완료, ${percent}%`,
  'progress.ariaPausedUnknown': (completed: number) =>
    `일시정지됨, 이미지 ${completed}장 다운로드됨, 전체 수량 미정`,

  'completed.savedLabel': '저장 위치:',
  'completed.noLocation': '저장 위치 없음',
  'completed.bothSuffix': '(+ .cbz)',
  'completed.bothSuffixSr': '같은 위치에 같은 이름의 .cbz 파일 함께 저장됨',
  'completed.slideCount': (count: number) => `이미지 ${count}장`,

  'failed.slideContext': (slideIndex: number) => `오류 위치: 이미지 #${slideIndex}`,
  'failed.pathLabel': '문제 경로:',
  'failed.backupPathLabel': '백업 위치:',
  'failed.stoppedKnown': (completed: number, total: number) =>
    `이미지 ${total}장 중 ${completed}장 저장 후 중단됨`,
  'failed.stoppedUnknown': (completed: number) => `이미지 ${completed}장 저장 후 중단됨`,

  'cancelled.note': '취소한 작업입니다. 다시 받으려면 작품 URL을 추가해 주세요.',

  'action.ariaLabel': (label: string, title: string) => `${label}: ${title}`,
  'action.pause': '일시정지',
  'action.pausing': '일시정지 중...',
  'action.resume': '재개',
  'action.resuming': '재개 중...',
  'action.cancel': '취소',
  'action.cancelling': '취소 중...',
  'action.retry': '재시도',
  'action.retrying': '재시도 중...',
  'action.startOver': '처음부터 다시 받기',
  'action.startingOver': '다시 시작 중...',
  'action.cancelConfirm.prompt':
    '취소하면 지금까지 받은 이미지를 지웁니다. 되돌릴 수 없습니다.',
  'action.cancelConfirm.promptReplace':
    '취소하면 지금까지 받은 이미지를 지웁니다. 되돌릴 수 없으며, 기존 파일은 그대로 남습니다.',
  'action.cancelConfirm.keep': '작업 유지',
  'action.cancelConfirm.confirm': '이미지 지우고 취소',
  'action.remove': '목록에서 제거',
  'action.removing': '제거 중...',
  'action.removeTooltip': '이 항목만 목록에서 지웁니다. 저장된 파일과 완료 기록은 남습니다.',
  'action.removeConfirm.prompt':
    '목록에서 제거하면 받아 둔 임시 이미지를 지웁니다. 저장된 기존 파일과 완료 기록은 그대로 남습니다.',
  'action.removeConfirm.confirm': '임시 파일 지우고 제거',
  'action.deleteFiles': '파일 삭제',
  'action.deletingFiles': '삭제 중...',
  'action.deleteFilesTooltip': '저장된 폴더나 .cbz 파일을 Windows 휴지통으로 보냅니다.',
  'action.deleteConfirm.folder':
    '저장된 작품 폴더를 Windows 휴지통으로 보냅니다. 폴더 안의 다른 파일도 함께 옮겨집니다. 다운로드 작업 목록과 완료 기록은 그대로 남습니다.',
  'action.deleteConfirm.cbz':
    '저장된 .cbz 파일을 Windows 휴지통으로 보냅니다. 다운로드 작업 목록과 완료 기록은 그대로 남습니다.',
  'action.deleteConfirm.both':
    '저장된 작품 폴더와 .cbz 파일을 모두 Windows 휴지통으로 보냅니다. 폴더 안의 다른 파일도 함께 옮겨집니다. 다운로드 작업 목록과 완료 기록은 그대로 남습니다.',
  'action.deleteConfirm.keep': '파일 유지',
  'action.deleteConfirm.confirm': '휴지통으로 보내기',
  'action.errorDismissAria': '오류 닫기',
  'action.openFolder': '폴더 열기',
  'action.openFolderTooltip': '저장된 작품 폴더를 엽니다.',
  'action.openFile': '파일 열기',
  'action.openFileTooltip': '저장된 .cbz 파일을 엽니다.',
  'action.opening': '여는 중...',
  'action.copyUrl': 'URL 복사',
  'action.copyUrlTooltip': '작품의 원본 URL을 클립보드에 복사합니다.',
  'action.copied': '복사됨',
  'copyUrl.sourceLabel': '원본 URL:',

  'sr.progressKnown': (title: string, completed: number, total: number, percent: number) =>
    `진행 상황: ${title}, 이미지 ${total}장 중 ${completed}장 완료, ${percent}%.`,
  'sr.progressUnknown': (title: string, completed: number) =>
    `진행 상황: ${title}, 이미지 ${completed}장 다운로드됨.`,
  'sr.completedCount': (title: string, count: number) =>
    `다운로드 완료: ${title}, 이미지 ${count}장 저장됨.`,
  'sr.completedNoCount': (title: string) => `다운로드 완료: ${title}.`,
  'sr.failed': (title: string, message: string) => `다운로드 실패: ${title}. ${message}`,
  'sr.jobPaused': (title: string) => `일시정지됨: ${title}.`,
  'sr.jobResumed': (title: string) => `재개됨: ${title}.`,
  'sr.jobCancelled': (title: string) => `취소됨: ${title}.`,
  'sr.jobRetried': (title: string) => `재시도 시작: ${title}.`,
  'sr.jobStartedOver': (title: string) => `처음부터 다시 시작: ${title}.`,
  'sr.jobActionFailed': (title: string, message: string) =>
    `작업 제어 실패: ${title}. ${message}`,
  'sr.jobRemoved': (title: string) => `목록에서 제거됨: ${title}.`,
  'sr.completedCleared': (count: number) => `완료된 작업 ${count}건을 목록에서 비웠습니다.`,
  'sr.clearCompletedFailed': (message: string) => `완료 항목 비우기 실패: ${message}`,
  'sr.historyReset': '완료 기록을 초기화했습니다.',
  'sr.filesDeleted': (title: string) => `파일을 휴지통으로 보냈습니다: ${title}.`,
  'sr.filesDeleteFailed': (title: string, message: string) =>
    `파일 삭제 실패: ${title}. ${message}`,
  'sr.searchResults': (count: number) => `검색 결과 ${count}건.`,
  'sr.searchNoResults': '검색 결과가 없습니다.',
  'sr.searchNoResultsOtherTab': (tab: string, count: number) =>
    `${tab} 탭에는 검색 결과가 없습니다. 전체 탭에 일치하는 작업 ${count}건이 있습니다.`,
  'sr.searchCleared': (count: number) => `검색을 지웠습니다. 작업 ${count}건이 보입니다.`,
  'sr.urlCopied': (title: string) => `URL을 복사했습니다: ${title}.`,
  'sr.urlCopyFailed': (title: string, message: string) => `URL 복사 실패: ${title}. ${message}`,
  'sr.folderOpened': (title: string) => `폴더를 열었습니다: ${title}.`,
  'sr.fileOpened': (title: string) => `파일을 열었습니다: ${title}.`,
  'sr.openOutputFailed': (title: string, message: string) =>
    `저장 위치 열기 실패: ${title}. ${message}`,
  'sr.submitFailed': (message: string) => `URL 추가 실패: ${message}`,
  'sr.settingsSaved': '설정이 저장되었습니다.',
  'sr.clearanceReady': '보안 인증이 완료되었습니다.',
  'sr.clearanceFailed': (message: string) => `보안 인증 확인 실패: ${message}`,
  'sr.clearanceIncomplete': '보안 인증이 완료되지 않았습니다. 인증 창을 다시 열어 주세요.',
  'sr.clearanceOpenFailed': (message: string) => `인증 창 열기 실패: ${message}`,
  'sr.holdClearance':
    '보안 인증이 필요해 다운로드를 보류했습니다. 인증을 마치면 자동으로 이어집니다.',
  'sr.holdClearanceRejected':
    '보안 인증을 마쳤지만 사이트에서 다시 인증을 요청해 다운로드를 보류했습니다. 인증 창을 다시 열어 주세요.',
  'sr.holdNetworkBlocked':
    '서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.',
  'sr.holdClearanceCleared': '보안 인증이 완료되어 다운로드를 이어갑니다.',
  'sr.holdNetworkCleared': '서버에 다시 연결되어 다운로드를 이어갑니다.',
  'sr.holdRateLimit': (remaining: string) =>
    `서버 요청 제한으로 대기 중입니다. 약 ${remaining} 후 다운로드가 자동으로 이어집니다.`,
  'sr.holdRateLimitCleared': '서버 요청 제한이 풀려 다운로드를 이어갑니다.',
  'sr.listingLoaded': (total: number, selected: number) =>
    `목록을 불러왔습니다. 작품 ${total}개 중 ${selected}개가 선택되었습니다.`,
  'sr.listingEmpty': '표시할 작품이 없습니다.',
  'sr.listingSelectionChanged': (total: number, selected: number) =>
    `작품 ${total}개 중 ${selected}개 선택됨.`,
  'sr.listingDeselectedAllMore': (total: number) =>
    `작품 ${total}개 중 0개 선택됨. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.`,
  'sr.listingFilterApplied': (visible: number, selected: number, hidden: number) =>
    `언어 필터를 적용했습니다. 보이는 작품 ${visible}개 중 ${selected}개 선택됨, ${hidden}개 숨김.`,
  'sr.listingFilterCleared': (total: number, selected: number) =>
    `언어 필터를 풀었습니다. 작품 ${total}개 중 ${selected}개 선택됨.`,
  'sr.listingFilteredSelectionChanged': (visible: number, selected: number) =>
    `보이는 작품 ${visible}개 중 ${selected}개 선택됨.`,
  'sr.listingFilteredDeselectedAll': '숨은 작품을 포함해 모든 선택을 해제했습니다.',
  'sr.listingFilteredDeselectedAllMore':
    '숨은 작품을 포함해 모든 선택을 해제했습니다. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.',
  'sr.listingCollectingStarted': (total: number, selected: number) =>
    `목록을 불러오는 중입니다. 작품 ${total}개 중 ${selected}개가 선택되었습니다. 나머지 페이지를 이어서 불러옵니다.`,
  'sr.listingSinglePageLoaded': (page: string, total: number, selected: number) =>
    `${page}페이지를 불러왔습니다. 작품 ${total}개 중 ${selected}개가 선택되었습니다. 1페이지부터 또는 페이지 범위를 정해 더 불러올 수 있습니다.`,
  'sr.listingMoreStarted': '페이지를 더 불러오는 중입니다.',
  'sr.listingStopped': (pages: string, total: number, selected: number) =>
    `페이지 불러오기를 멈췄습니다. ${pages}페이지, 작품 ${total}개 중 ${selected}개가 선택되었습니다.`,
  'sr.listingBatchPaused': (pages: string, total: number, selected: number) =>
    `${pages}페이지를 불러왔습니다. 작품 ${total}개 중 ${selected}개가 선택되었습니다. 다음 페이지를 더 불러올 수 있습니다.`,
  'sr.listingCompleted': (pages: string, total: number, selected: number) =>
    `목록의 끝까지 모두 불러왔습니다. ${pages}페이지, 작품 ${total}개 중 ${selected}개가 선택되었습니다.`,
  'sr.listingRangeCompleted': (pages: string, total: number, selected: number) =>
    `지정한 페이지 범위를 모두 불러왔습니다. ${pages}페이지, 작품 ${total}개 중 ${selected}개가 선택되었습니다.`,
  'sr.listingAddedAndNext': (added: number, current: number, total: number) =>
    `작품 ${added}건을 추가했습니다. 다음 목록을 불러오는 중입니다. (${current} / ${total})`,
  'sr.listingNext': (current: number, total: number) =>
    `다음 목록을 불러오는 중입니다. (${current} / ${total})`,
  'sr.listingHoldClearance':
    '보안 인증이 필요해 목록 불러오기를 보류했습니다. 인증 창을 열어 주세요.',
  'sr.listingHoldClearanceRejected':
    '보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요.',
  'sr.listingHoldNetwork':
    '서버 연결이 계속 실패해 목록 불러오기를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요.',
  'sr.listingHoldRateLimit': (remaining: string) =>
    `서버 요청 제한으로 대기 중입니다. 약 ${remaining} 후 목록을 자동으로 이어서 불러옵니다.`,
  'sr.listingHoldCleared': '목록을 이어서 불러오는 중입니다.',
  'sr.listingResolveStarted': (count: number) => `작품 ${count}개의 언어를 확인하는 중입니다.`,
  'sr.listingResolveCompleted': (resolved: number, unavailable: number) =>
    `언어 확인을 마쳤습니다. ${resolved}개 확인됨${unavailable > 0 ? `, ${unavailable}개 확인 불가` : ''}.`,
  'sr.listingResolveCancelled': (resolved: number, remaining: number) =>
    `언어 확인을 취소했습니다. ${resolved}개 확인됨, ${remaining}개 미확인.`,
  'sr.listingResolveHoldClearance':
    '보안 인증이 필요해 언어 확인을 보류했습니다. 인증 창을 열어 주세요.',
  'sr.listingResolveHoldNetwork':
    '서버 연결이 계속 실패해 언어 확인을 보류했습니다. VPN이나 프록시 연결을 확인해 주세요.',
  'sr.listingResolveHoldRateLimit': (remaining: string) =>
    `서버 요청 제한으로 대기 중입니다. 약 ${remaining} 후 언어를 자동으로 이어서 확인합니다.`,
  'sr.listingResolveHoldCleared': '언어를 이어서 확인하는 중입니다.',

  'error.submit.unknown': '알 수 없는 오류로 URL을 추가하지 못했습니다.',
  'error.job.unknown': '알 수 없는 오류로 다운로드에 실패했습니다.',
  'error.jobAction.storage':
    '작업 상태를 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  'error.jobAction.unknown': '알 수 없는 오류로 요청을 처리하지 못했습니다.',
  'error.duplicate.storage':
    '다시 받기 작업을 추가하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  'error.duplicate.unknown': '알 수 없는 오류로 다시 받기 작업을 추가하지 못했습니다.',
  'error.remove.io':
    '임시 파일을 지우거나 백업을 원래 위치로 되돌리지 못해 목록에서 제거하지 못했습니다. 다른 프로그램이 파일을 사용 중이면 닫고 다시 시도해 주세요.',
  'error.remove.storage':
    '목록에서 작업을 제거하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  'error.remove.unknown': '알 수 없는 오류로 목록에서 제거하지 못했습니다.',
  'error.clearCompleted.io':
    '임시 파일이나 백업을 지우지 못한 완료 항목은 목록에 남겼습니다. 다른 프로그램이 파일을 사용 중이면 닫고 다시 시도해 주세요.',
  'error.clearCompleted.storage':
    '완료 항목을 비우지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  'error.clearCompleted.unknown': '알 수 없는 오류로 완료 항목을 비우지 못했습니다.',
  'error.historyReset.storage':
    '완료 기록을 초기화하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  'error.historyReset.unknown': '알 수 없는 오류로 완료 기록을 초기화하지 못했습니다.',
  'error.deleteFiles.trashUnavailable':
    '파일을 Windows 휴지통으로 보낼 수 없어 삭제하지 않았습니다. 휴지통을 지원하지 않는 위치이거나 파일이 휴지통 한도보다 클 수 있습니다. 필요하면 직접 삭제해 주세요.',
  'error.deleteFiles.sharedPath':
    '다른 작품의 완료 기록도 같은 경로를 가리키고 있어 파일을 삭제하지 않았습니다.',
  'error.deleteFiles.symlink': '다른 위치로 연결된 폴더나 파일은 삭제하지 않습니다.',
  'error.deleteFiles.inUseByReplace':
    '같은 작품을 다시 받는 중이어서 지금은 파일을 삭제할 수 없습니다. 작업이 끝난 뒤 다시 시도해 주세요.',
  'error.deleteFiles.io':
    '파일을 휴지통으로 보내지 못했습니다. 다른 프로그램이 파일을 사용 중이거나 폴더 권한이 부족할 수 있습니다.',
  'error.deleteFiles.storage':
    '파일 삭제 상태를 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  'error.deleteFiles.unknown': '알 수 없는 오류로 파일을 삭제하지 못했습니다.',
  'error.copyUrl.failed':
    'URL을 복사하지 못했습니다. 다른 프로그램이 클립보드를 사용 중일 수 있습니다.',
  'error.openFolder.missing':
    '저장된 폴더를 열 수 없습니다. 옮겨졌거나 삭제되었거나, 드라이브가 연결되어 있지 않을 수 있습니다.',
  'error.openFile.missing':
    '저장된 .cbz 파일을 열 수 없습니다. 옮겨졌거나 삭제되었거나, 드라이브가 연결되어 있지 않을 수 있습니다.',
  'error.openFolder.io':
    'Windows에서 폴더를 열지 못했습니다. 폴더 권한이나 드라이브 상태를 확인해 주세요.',
  'error.openFile.io':
    'Windows에서 .cbz 파일을 열지 못했습니다. 연결된 앱이나 파일 권한을 확인해 주세요.',
  'error.openOutput.unknown': '알 수 없는 오류로 저장 위치를 열지 못했습니다.',
  'error.settings.storage':
    '설정을 읽거나 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  'error.settings.concurrencyOutOfRange':
    '동시 다운로드 설정 값이 허용 범위를 벗어났습니다. 각 항목의 허용 범위 안에서 값을 다시 선택해 주세요.',
  'error.settings.listingBatchPagesOutOfRange':
    '한 번에 불러올 페이지 수는 1~50 사이여야 합니다. 허용 범위 안에서 값을 다시 선택해 주세요.',
  'error.settings.loadUnknown': '알 수 없는 오류로 설정을 불러오지 못했습니다.',
  'error.settings.saveUnknown': '알 수 없는 오류로 설정을 저장하지 못했습니다.',
  'error.settings.previewUnknown': '알 수 없는 오류로 예시 경로를 만들지 못했습니다.',
  'error.clearance.checkUnknown': '알 수 없는 오류로 보안 인증을 확인하지 못했습니다.',
  'error.clearance.openUnknown': '인증 창을 열지 못했습니다.',
  'error.listing.siteLayoutChanged':
    '목록에서 작품 정보를 읽을 수 없습니다. 사이트 구조가 바뀌었을 수 있습니다.',
  'error.listing.notFound': '목록을 찾을 수 없습니다. 삭제되었거나 잘못된 주소일 수 있습니다.',
  'error.listing.rateLimited':
    '서버 요청 제한으로 목록을 불러오지 못했습니다. 잠시 후 다시 시도해 주세요.',
  'error.listing.rateLimitedRetry': (duration: string) =>
    `서버 요청 제한으로 목록을 불러오지 못했습니다. 약 ${duration} 후 다시 시도해 주세요.`,
  'error.listing.internal': '앱 내부 오류로 목록을 불러오지 못했습니다.',
  'error.listing.loadUnknown': '알 수 없는 오류로 목록을 불러오지 못했습니다.',
  'error.listing.addStorage':
    '선택한 작품을 추가하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  'error.listing.addUnknown': '알 수 없는 오류로 선택한 작품을 추가하지 못했습니다.',
  'error.ipc.unavailable': '다운로더 서비스가 응답하지 않습니다.',
} as const

export const statusText: Record<JobStatus, string> = {
  queued: text['status.queued'],
  resolving: text['status.resolving'],
  downloading: text['status.downloading'],
  paused: text['status.paused'],
  completed: text['status.completed'],
  failed: text['status.failed'],
  cancelled: text['status.cancelled'],
}

/** 명령마다 버튼에 쓰는 문구, 응답을 기다리는 동안의 문구, 그리고 도움말. */
export const commandText: Record<
  JobCommand,
  { label: string; pending: string; tooltip?: string }
> = {
  pause_job: { label: text['action.pause'], pending: text['action.pausing'] },
  resume_job: { label: text['action.resume'], pending: text['action.resuming'] },
  cancel_job: { label: text['action.cancel'], pending: text['action.cancelling'] },
  retry_job: { label: text['action.retry'], pending: text['action.retrying'] },
  start_over_job: { label: text['action.startOver'], pending: text['action.startingOver'] },
  remove_job: {
    label: text['action.remove'],
    pending: text['action.removing'],
    tooltip: text['action.removeTooltip'],
  },
  delete_job_files: {
    label: text['action.deleteFiles'],
    pending: text['action.deletingFiles'],
    tooltip: text['action.deleteFilesTooltip'],
  },
}

/** `lang.*`: the BCP 47 codes the engine maps site labels to. */
const languageNames: Record<string, string> = {
  ja: '일본어',
  en: '영어',
  zh: '중국어',
  ko: '한국어',
  es: '스페인어',
  ru: '러시아어',
  pt: '포르투갈어',
  fr: '프랑스어',
  th: '태국어',
  vi: '베트남어',
  it: '이탈리아어',
  de: '독일어',
}

/** Korean name of a BCP 47 code, or `siteName` when the code has none. */
export function languageText(code: string, siteName: string): string {
  const known = languageNames[code.toLowerCase()]
  if (known) return known
  try {
    const names = new Intl.DisplayNames(['ko'], { type: 'language', fallback: 'none' })
    return names.of(code) ?? siteName
  } catch {
    return siteName
  }
}

/** 0보다 큰 초를 읽기 쉽게 적은 것. 1시간부터는 초를 올려 분까지만 적는다. */
export function durationText(totalSeconds: number): string {
  if (totalSeconds < 60) return text['duration.seconds'](totalSeconds)
  if (totalSeconds < 3_600) {
    const minutes = Math.floor(totalSeconds / 60)
    const seconds = totalSeconds % 60
    return seconds > 0
      ? text['duration.minutesSeconds'](minutes, seconds)
      : text['duration.minutes'](minutes)
  }
  const totalMinutes = Math.ceil(totalSeconds / 60)
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  return minutes > 0
    ? text['duration.hoursMinutes'](hours, minutes)
    : text['duration.hours'](hours)
}

type ErrorTexts = Partial<Record<ErrorCode, string | ((error: EngineError) => string)>>

/** Leaving out a known code is a type error. */
const errorTexts: Required<ErrorTexts> = {
  not_found: '작품이나 이미지를 찾을 수 없습니다. 삭제되었거나 잘못된 주소일 수 있습니다.',
  access_denied: '사이트에서 접근을 거부했습니다.',
  rate_limited: ({ retryAfterSeconds }) =>
    retryAfterSeconds
      ? `서버 요청 제한으로 다운로드하지 못했습니다. 약 ${durationText(retryAfterSeconds)} 후 다시 시도해 주세요.`
      : '서버 요청 제한으로 다운로드하지 못했습니다. 잠시 후 다시 시도해 주세요.',
  http_error: ({ status }) =>
    status
      ? `서버가 오류로 응답했습니다. (HTTP ${status})`
      : '서버가 오류로 응답했습니다.',
  network_error: '네트워크 연결 문제나 시간 초과로 서버와 통신하지 못했습니다.',
  challenge_required:
    "사이트와 다른 서버(예: 이미지 서버)에서 보안 인증을 요청해 인증 창으로 처리할 수 없습니다. 잠시 후 '재시도'를 눌러 주세요.",
  clearance_rejected: '보안 인증이 취소되어 다운로드를 진행할 수 없습니다.',
  clearance_unavailable:
    "보안 인증이 필요합니다. 오른쪽 위 '보안 인증' 버튼에서 인증을 마친 뒤 '재시도'를 눌러 주세요.",
  connection_reset_exhausted:
    "서버 연결이 계속 끊어져 접속하지 못했습니다. 잠시 후 '재시도'를 눌러 주세요.",
  unexpected_content:
    '서버에서 예상과 다른 형식의 응답을 받았습니다. 손상되었거나 차단된 응답일 수 있습니다.',
  site_layout_changed:
    '작품 정보나 이미지 구성을 읽을 수 없습니다. 사이트 구조가 바뀌었을 수 있습니다.',
  article_changed:
    "사이트에서 이 작품의 이미지가 바뀌어 이어받을 수 없습니다. '처음부터 다시 받기'를 누르면 받아 둔 이미지를 지우고 새로 받습니다.",
  io_error:
    '파일을 저장하지 못했습니다. 저장 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  configuration_error:
    '앱의 사이트 주소 설정이 올바르지 않아 사이트에 접속할 수 없습니다.',
  storage_error:
    '앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  download_root_not_absolute: '저장 폴더는 전체 경로여야 합니다. (예: C:\\Downloads)',
  download_root_not_a_folder: '지정한 경로는 폴더가 아니라 파일입니다.',
  download_root_unavailable:
    '지정한 저장 폴더에 접근할 수 없습니다. 드라이브 연결 상태나 폴더 경로를 확인해 주세요.',
  download_root_not_writable: '지정한 저장 폴더에 파일을 쓸 수 없습니다. 폴더 권한이나 디스크 공간을 확인해 주세요.',
  output_template_unknown_token:
    '사용할 수 없는 항목이 있거나 중괄호 { }의 짝이 맞지 않습니다. 위 항목만 사용해 주세요.',
  output_template_invalid_path:
    '폴더나 파일 이름으로 쓸 수 없는 규칙입니다. /의 앞뒤에는 이름을 넣고, . 또는 ..만 있는 이름과 다음 문자는 빼 주세요: < > : " \\ | ? *',
  output_path_too_long:
    '저장 폴더와 이름 규칙을 합친 경로가 너무 깁니다. 더 짧은 저장 폴더를 고르거나 이름 규칙을 줄여 주세요.',
  max_concurrent_jobs_out_of_range: text['error.settings.concurrencyOutOfRange'],
  max_concurrent_slides_per_job_out_of_range: text['error.settings.concurrencyOutOfRange'],
  max_concurrent_requests_out_of_range: text['error.settings.concurrencyOutOfRange'],
  listing_batch_pages_out_of_range: text['error.settings.listingBatchPagesOutOfRange'],
  proxy_address_invalid:
    '프록시 주소 형식이 올바르지 않습니다. 호스트:포트 형식으로 입력해 주세요. (예: 127.0.0.1:7890, IPv6는 [::1]:7890)',
  proxy_port_invalid:
    '프록시 포트 번호가 없거나 올바르지 않습니다. 1~65535 사이의 포트 번호를 함께 입력해 주세요. (예: 127.0.0.1:7890)',
  proxy_credentials_unsupported:
    '아이디나 비밀번호가 포함된 프록시 주소는 지원하지 않습니다. 계정 정보를 빼고 호스트:포트만 입력해 주세요.',
  replacement_failed:
    "기존 파일을 새 파일로 바꾸지 못했습니다. 기존 파일은 원래 위치에 그대로 있습니다. 다른 프로그램이 파일을 사용 중이면 닫은 뒤 '재시도'를 눌러 주세요.",
  replacement_backup_remaining:
    "다른 프로그램이 파일을 사용 중이어서 기존 파일을 원래 이름으로 되돌리지 못했습니다. 기존 파일은 아래 백업 위치에 온전히 남아 있습니다. 사용 중인 프로그램을 닫은 뒤 '재시도'를 누르거나 앱을 다시 시작해 주세요.",
  trash_unavailable: text['error.deleteFiles.trashUnavailable'],
  shared_output_path: text['error.deleteFiles.sharedPath'],
  output_path_is_link: text['error.deleteFiles.symlink'],
  output_in_use_by_replacement: text['error.deleteFiles.inUseByReplace'],
  output_missing: text['error.openFolder.missing'],
  internal_error: '앱 내부 오류로 다운로드 작업을 완료하지 못했습니다.',
}

/** Korean message for an engine error, or `fallback` for a code unknown here. */
export function errorText(error: EngineError | null, fallback: string): string {
  return lookUp(errorTexts, error, fallback)
}

function lookUp(texts: ErrorTexts, error: EngineError | null, fallback: string): string {
  const entry = error && Object.hasOwn(texts, error.code) && texts[error.code as ErrorCode]
  if (!entry) return fallback
  return typeof entry === 'string' ? entry : entry(error)
}

const KILO = 1024

/** 0보다 큰 속도. 반올림한 값이 다음 단위에 닿으면 그 단위로 쓴다. */
export function speedText(bytesPerSecond: number): string {
  if (Math.round(bytesPerSecond) < KILO) return `${Math.max(1, Math.round(bytesPerSecond))} B/s`
  const kilobytes = bytesPerSecond / KILO
  if (Math.round(kilobytes) < KILO) return `${Math.round(kilobytes)} KB/s`
  const megabytes = kilobytes / KILO
  if (megabytes < 99.95) return `${megabytes.toFixed(1)} MB/s`
  if (Math.round(megabytes) < KILO) return `${Math.round(megabytes)} MB/s`
  return `${(megabytes / KILO).toFixed(1)} GB/s`
}

/** 저장 폴더로 고른 경로가 잘못되었다는 오류 코드. */
export const downloadRootErrors: ReadonlySet<string> = new Set<ErrorCode>([
  'download_root_not_absolute',
  'download_root_not_a_folder',
  'download_root_unavailable',
  'download_root_not_writable',
])

/** 이름 규칙이 잘못되었거나 저장 폴더와 합쳐 너무 길다는 오류 코드. */
export const outputTemplateErrors: ReadonlySet<string> = new Set<ErrorCode>([
  'output_template_unknown_token',
  'output_template_invalid_path',
  'output_path_too_long',
])

/** 동시 다운로드 값이 범위를 벗어났다는 오류 코드와 그 값. */
export const concurrencyErrors: ReadonlyMap<string, ConcurrencyLimit> = new Map<
  ErrorCode,
  ConcurrencyLimit
>([
  ['max_concurrent_jobs_out_of_range', 'maxConcurrentJobs'],
  ['max_concurrent_slides_per_job_out_of_range', 'maxConcurrentSlidesPerJob'],
  ['max_concurrent_requests_out_of_range', 'maxConcurrentRequests'],
])

/** 프록시 주소가 잘못되었다는 오류 코드. */
export const proxyAddressErrors: ReadonlySet<string> = new Set<ErrorCode>([
  'proxy_address_invalid',
  'proxy_port_invalid',
  'proxy_credentials_unsupported',
])

/**
 * Like `errorText`, for a failed settings command. Codes worded for a Download
 * Job get the fallback.
 */
export function settingsErrorText(error: EngineError, fallback: string): string {
  if (error.code === 'storage_error') return text['error.settings.storage']
  const aboutField =
    downloadRootErrors.has(error.code) ||
    outputTemplateErrors.has(error.code) ||
    concurrencyErrors.has(error.code) ||
    proxyAddressErrors.has(error.code) ||
    error.code === 'listing_batch_pages_out_of_range'
  return aboutField ? errorText(error, fallback) : fallback
}

const removeErrors: ErrorTexts = {
  io_error: text['error.remove.io'],
  replacement_backup_remaining: text['error.remove.io'],
  storage_error: text['error.remove.storage'],
}

const clearCompletedErrors: ErrorTexts = {
  io_error: text['error.clearCompleted.io'],
  replacement_backup_remaining: text['error.clearCompleted.io'],
  storage_error: text['error.clearCompleted.storage'],
}

/** 완료된 작업을 모두 비우지 못한 이유. 일부는 이미 비웠을 수 있다. */
export function clearCompletedErrorText(error: EngineError): string {
  return lookUp(clearCompletedErrors, error, text['error.clearCompleted.unknown'])
}

const deleteFilesErrors: ErrorTexts = {
  trash_unavailable: text['error.deleteFiles.trashUnavailable'],
  shared_output_path: text['error.deleteFiles.sharedPath'],
  output_path_is_link: text['error.deleteFiles.symlink'],
  output_in_use_by_replacement: text['error.deleteFiles.inUseByReplace'],
  io_error: text['error.deleteFiles.io'],
  storage_error: text['error.deleteFiles.storage'],
}

/** 작업 하나에 보낸 명령이 거부된 이유. */
export function jobActionErrorText(command: JobCommand, error: EngineError): string {
  if (command === 'remove_job') return lookUp(removeErrors, error, text['error.remove.unknown'])
  if (command === 'delete_job_files') {
    return lookUp(deleteFilesErrors, error, text['error.deleteFiles.unknown'])
  }
  return storageErrorText('jobAction', error)
}

const openOutputErrors: Record<'folder' | 'file', ErrorTexts> = {
  folder: { output_missing: text['error.openFolder.missing'], io_error: text['error.openFolder.io'] },
  file: { output_missing: text['error.openFile.missing'], io_error: text['error.openFile.io'] },
}

/** 결과물을 열지 못한 이유. */
export function openOutputErrorText(kind: 'folder' | 'file', error: EngineError): string {
  return lookUp(openOutputErrors[kind], error, text['error.openOutput.unknown'])
}

/** 앱 데이터에 쓰지 못한 것 말고는 이유를 따로 설명하지 않는 명령이 거부된 이유. */
export function storageErrorText(
  about: 'jobAction' | 'duplicate' | 'historyReset',
  error: EngineError,
): string {
  return text[`error.${about}.${error.code === 'storage_error' ? 'storage' : 'unknown'}`]
}

const listingLoadErrors: ErrorTexts = {
  site_layout_changed: text['error.listing.siteLayoutChanged'],
  not_found: text['error.listing.notFound'],
  access_denied: errorTexts.access_denied,
  rate_limited: ({ retryAfterSeconds }) =>
    retryAfterSeconds
      ? text['error.listing.rateLimitedRetry'](durationText(retryAfterSeconds))
      : text['error.listing.rateLimited'],
  http_error: errorTexts.http_error,
  network_error: errorTexts.network_error,
  unexpected_content: errorTexts.unexpected_content,
  configuration_error: errorTexts.configuration_error,
  internal_error: text['error.listing.internal'],
}

/** **Listing**을 읽지 못한 이유. */
export function listingLoadErrorText(error: EngineError): string {
  return lookUp(listingLoadErrors, error, text['error.listing.loadUnknown'])
}

const languageErrors: ErrorTexts = {
  not_found: errorTexts.not_found,
  access_denied: errorTexts.access_denied,
  http_error: errorTexts.http_error,
  network_error: errorTexts.network_error,
  unexpected_content: errorTexts.unexpected_content,
  site_layout_changed: errorTexts.site_layout_changed,
  configuration_error: errorTexts.configuration_error,
}

/** 작품의 언어를 확인하지 못한 이유. 다운로드나 목록의 문구밖에 없는 코드이면 비어 있다. */
export function languageErrorText(error: EngineError): string {
  return lookUp(languageErrors, error, '')
}

/** 고른 작품을 추가하지 못한 이유. */
export function listingAddErrorText(error: EngineError): string {
  return text[`error.listing.${error.code === 'storage_error' ? 'addStorage' : 'addUnknown'}`]
}

const clearanceCheckErrors: ErrorTexts = {
  challenge_required:
    '앱으로 접속하자 사이트에서 보안 인증을 다시 요청했습니다.',
  access_denied:
    '사이트에서 접근을 거부했습니다. 보안 인증 문제가 아닌 접근 차단일 수 있습니다.',
  connection_reset_exhausted:
    '보안 인증을 확인하는 동안 서버 연결이 계속 끊어졌습니다. 네트워크 상태를 확인한 뒤 다시 시도해 주세요.',
  network_error: '네트워크 연결 문제나 시간 초과로 보안 인증을 확인하지 못했습니다.',
  rate_limited: ({ retryAfterSeconds }) =>
    retryAfterSeconds
      ? `서버 요청 제한으로 보안 인증을 확인하지 못했습니다. 약 ${durationText(retryAfterSeconds)} 후 다시 시도해 주세요.`
      : '서버 요청 제한으로 보안 인증을 확인하지 못했습니다. 잠시 후 다시 시도해 주세요.',
  http_error: ({ status }) =>
    status
      ? `보안 인증을 확인하는 중 서버가 오류로 응답했습니다. (HTTP ${status})`
      : '보안 인증을 확인하는 중 서버가 오류로 응답했습니다.',
  not_found: '보안 인증 확인 주소를 사이트에서 찾을 수 없습니다.',
  unexpected_content: '보안 인증을 확인하는 중 서버에서 예상과 다른 형식의 응답을 받았습니다.',
  configuration_error:
    '앱의 사이트 주소 설정이 올바르지 않아 보안 인증을 확인할 수 없습니다.',
  internal_error: '앱 내부 오류로 보안 인증을 확인하지 못했습니다.',
}

/** 인증 결과를 확인하지 못한 이유. */
export function clearanceCheckErrorText(error: EngineError | undefined): string {
  return lookUp(clearanceCheckErrors, error ?? null, text['error.clearance.checkUnknown'])
}

const clearanceOpenErrors: ErrorTexts = {
  configuration_error: '앱의 사이트 주소 설정이 올바르지 않아 인증 창을 열 수 없습니다.',
  io_error:
    '인증 창 데이터 폴더에 접근하지 못해 창을 열 수 없습니다. 폴더 권한이나 디스크 공간을 확인해 주세요.',
  storage_error:
    '앱 데이터에 접근하지 못해 인증 창을 열 수 없습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  clearance_unavailable: '이 환경에서는 보안 인증 창을 열 수 없습니다.',
  internal_error: '앱 내부 오류로 인증 창을 열지 못했습니다.',
}

/** 인증 창을 열지 못한 이유. */
export function clearanceOpenErrorText(error: EngineError): string {
  return lookUp(clearanceOpenErrors, error, text['error.clearance.openUnknown'])
}
