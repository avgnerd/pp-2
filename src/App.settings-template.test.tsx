import { screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import {
  button,
  modeRadio,
  rootInput,
  settingsButton,
  settingsDialog,
  settle,
  sidecarsCheckbox,
  startInSettings,
  templateInput,
} from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const saved = 'C:\\Downloads\\HentaiPaw'
const defaultTemplate = '[{artist}] {title} ({id})'

describe('저장 경로 이름 규칙 저장', () => {
  it('저장된 규칙과 다르고 비어 있지 않을 때만 저장하며, 앞뒤 공백을 빼고 그대로 보낸다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    expect(templateInput()).toHaveValue(defaultTemplate)

    await user.type(templateInput(), ' ')
    expect(button('저장')).toBeDisabled()
    await user.clear(templateInput())
    expect(button('저장')).toBeDisabled()

    await user.paste(' {language}/{artist}/{title}  ')
    expect(button('저장')).toBeEnabled()
    await user.keyboard('{Enter}')
    expect(settingsDialog()).toBeNull()
    expect(backend.settings).toEqual({
      downloadRoot: saved,
      outputTemplate: '{language}/{artist}/{title}',
      outputMode: 'folder',
      metadataSidecars: true,
      maxConcurrentJobs: 2,
      maxConcurrentSlidesPerJob: 4,
      maxConcurrentRequests: 8,
      listingBatchPages: 10,
      proxy: { mode: 'system', address: '' },
    })

    await user.click(settingsButton())
    expect(templateInput()).toHaveValue('{language}/{artist}/{title}')
  })
})

const calculating = () => screen.queryByText('계산 중...')

describe('예시 작품 저장 경로', () => {
  it('열자마자 계산해 보여 준다', async () => {
    const backend = new MemoryBackend()
    const releaseFirst = backend.hold('previewOutputPath')
    await startInSettings(backend)
    expect(screen.getByText('예시 작품 저장 경로')).toBeVisible()
    expect(calculating()).toBeVisible()

    await settle(releaseFirst)
    const first = `${saved}\\[아오이, 사쿠라 외 1명] 별빛 아래의 약속 (984195)`
    expect(screen.getByText(first)).toBeVisible()
    expect(calculating()).toBeNull()
    expect(templateInput()).toHaveAccessibleDescription(
      `아래 항목을 누르면 커서 위치에 들어갑니다. /를 쓰면 하위 폴더로 나뉩니다. 예시 작품 저장 경로 ${first}`,
    )
  })

  it.each([
    ['경로', '{title}', `${saved}\\별빛 아래의 약속`],
    ['오류', '{title}/', /^폴더나 파일 이름으로 쓸 수 없는 규칙입니다\./],
  ])('앞의 %s를 둔 채, 지금 요청이 오래 걸릴 때만 계산 중이라고 알린다', async (_, template, before) => {
    const backend = new MemoryBackend()
    backend.settings = { ...backend.settings, outputTemplate: template }
    const user = await startInSettings(backend)
    expect(await screen.findByText(before)).toBeVisible()

    const releaseOld = backend.hold('previewOutputPath')
    await user.clear(templateInput())
    await user.paste('{group}')
    expect(calculating()).toBeNull()
    expect(await screen.findByText('계산 중...')).toBeVisible()
    expect(screen.getByText(before)).toBeVisible()

    // 다시 입력하면 앞 요청은 끝난 것이고, 새 요청은 아직 보내지 않았다.
    const releaseNew = backend.hold('previewOutputPath')
    await user.type(templateInput(), '2')
    expect(calculating()).toBeNull()
    expect(screen.getByText(before)).toBeVisible()
    expect(await screen.findByText('계산 중...')).toBeVisible()

    // 늦게 온 앞 요청의 답은 버린다.
    await settle(releaseOld)
    expect(calculating()).toBeVisible()
    expect(screen.getByText(before)).toBeVisible()

    await settle(releaseNew)
    expect(screen.getByText(`${saved}\\별빛 동인지2`)).toBeVisible()
    expect(screen.queryByText(before)).toBeNull()
    expect(calculating()).toBeNull()
  })

  it('저장 폴더 때문에 만들 수 없으면 이름 규칙을 탓하지 않고 이유를 알린다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.clear(rootInput())
    expect(screen.getByText('저장 폴더를 입력하면 예시 경로를 표시합니다.')).toBeVisible()

    await user.paste('Comics')
    expect(
      await screen.findByText('저장 폴더가 올바르지 않아 예시 경로를 표시할 수 없습니다.'),
    ).toBeVisible()
    expect(templateInput()).toBeValid()

    // 저장이 거부되면 저장 폴더 아래에만 오류가 나온다.
    await user.keyboard('{Enter}')
    expect(screen.getAllByText(/download_root_not_absolute/)).toHaveLength(1)
    expect(rootInput()).toBeInvalid()
    expect(templateInput()).toBeValid()

    // 이름 규칙을 고쳐도 저장 폴더의 오류는 남는다.
    await user.type(templateInput(), '2')
    expect(rootInput()).toBeInvalid()
  })

  it('고른 폴더로 바로 다시 만들고, 메타데이터 파일 저장을 바꿀 때는 다시 묻지 않는다', async () => {
    const backend = new MemoryBackend()
    backend.folderToPick = 'E:\\만화'
    const user = await startInSettings(backend)
    await user.type(templateInput(), '2')
    await user.click(button('찾아보기...'))
    await settle(() => {})
    expect(screen.getByText('E:\\만화\\[아오이, 사쿠라 외 1명] 별빛 아래의 약속 (984195)2')).toBeVisible()

    backend.hold('previewOutputPath')
    await user.click(sidecarsCheckbox())
    await new Promise((resolve) => setTimeout(resolve, 400))
    expect(calculating()).toBeNull()
  })
})

describe('저장 형식에 따른 예시 경로', () => {
  const folder = `${saved}\\[아오이, 사쿠라 외 1명] 별빛 아래의 약속 (984195)`
  const bothNote = () => screen.queryByText('같은 위치에 같은 이름의 .cbz 파일도 함께 저장됩니다.')

  it('형식을 바꾸면 기다리지 않고 다시 만들고, 늦게 온 앞의 답은 버린다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    expect(bothNote()).toBeNull()

    await user.click(modeRadio('폴더와 .cbz 둘 다'))
    await settle(() => {})
    expect(screen.getByText(folder)).toBeVisible()
    expect(bothNote()).toBeVisible()

    const releaseOld = backend.hold('previewOutputPath')
    await user.click(modeRadio('폴더만'))
    const releaseNew = backend.hold('previewOutputPath')
    await user.click(modeRadio('.cbz 파일만'))
    expect(await screen.findByText('계산 중...')).toBeVisible()
    await settle(releaseOld)
    // 안내는 보이는 경로와 함께 바뀐다.
    expect(bothNote()).toBeVisible()

    await settle(releaseNew)
    expect(screen.getByText(`${folder}.cbz`)).toBeVisible()
    expect(bothNote()).toBeNull()
    expect(calculating()).toBeNull()
  })

  it('이름 규칙 때문에 거부된 저장은 형식을 바꾸면 다시 확인하고, 저장 폴더의 오류는 둔다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.click(modeRadio('.cbz 파일만'))
    const tooLong = { code: 'output_path_too_long', message: 'raw detail' }
    backend.failNext('updateSettings', tooLong)
    backend.failNext('previewOutputPath', tooLong)
    await user.click(button('저장'))
    expect(screen.getByRole('alert')).toHaveTextContent(/경로가 너무 깁니다/)

    await user.click(modeRadio('폴더만'))
    await settle(() => {})
    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.getByText(folder)).toBeVisible()
    expect(templateInput()).toBeValid()

    await user.click(modeRadio('.cbz 파일만'))
    backend.failNext('updateSettings', { code: 'download_root_unavailable', message: 'raw' })
    await user.click(button('저장'))
    await user.click(modeRadio('폴더만'))
    expect(rootInput()).toBeInvalid()
  })
})

describe('이름 규칙 오류', () => {
  const help = '아래 항목을 누르면 커서 위치에 들어갑니다. /를 쓰면 하위 폴더로 나뉩니다.'

  it.each([
    [
      '{artits}',
      'output_template_unknown_token',
      '사용할 수 없는 항목이 있거나 중괄호 { }의 짝이 맞지 않습니다. 위 항목만 사용해 주세요.',
    ],
    [
      '{artist}/',
      'output_template_invalid_path',
      '폴더나 파일 이름으로 쓸 수 없는 규칙입니다. /의 앞뒤에는 이름을 넣고, . 또는 ..만 있는 이름과 다음 문자는 빼 주세요: < > : " \\ | ? *',
    ],
    [
      '{title}',
      'output_path_too_long',
      '저장 폴더와 이름 규칙을 합친 경로가 너무 깁니다. 더 짧은 저장 폴더를 고르거나 이름 규칙을 줄여 주세요.',
    ],
  ])('%s: 입력 중에는 조용히 보여 주고, 저장이 거부되면 같은 자리에서 알린다', async (template, code, message) => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    const refusal = { code, message: 'raw detail' }
    backend.failNext('previewOutputPath', refusal)
    await user.clear(templateInput())
    await user.paste(template)

    expect(await screen.findByText(message)).toBeVisible()
    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.queryByText('예시 작품 저장 경로')).toBeNull()
    expect(templateInput()).toBeInvalid()
    expect(templateInput()).toHaveAccessibleDescription(`${message} ${help}`)
    expect(button('저장')).toBeEnabled()

    backend.failNext('updateSettings', refusal)
    backend.failNext('previewOutputPath', refusal)
    await user.click(button('저장'))
    expect(screen.getByRole('alert')).toBe(screen.getByText(message))
    expect(screen.getAllByText(`${code} · raw detail`)).toHaveLength(1)
    expect(templateInput()).toHaveFocus()
    expect(templateInput()).toHaveValue(template)
    expect(rootInput()).toBeValid()

    await user.clear(templateInput())
    await user.paste('{id}')
    expect(screen.queryByRole('alert')).toBeNull()
    expect(await screen.findByText(`${saved}\\984195`)).toBeVisible()
    expect(templateInput()).toBeValid()
  })

  it.each([
    [
      { code: 'brand_new_code', message: 'raw' },
      '알 수 없는 오류로 예시 경로를 만들지 못했습니다.',
      'brand_new_code · raw',
    ],
    ['IPC error: no answer', '다운로더 서비스가 응답하지 않습니다.', 'IPC error: no answer'],
  ])('미리보기 실패 %#: 입력한 규칙을 탓하지 않는다', async (reason, message, detail) => {
    const backend = new MemoryBackend()
    backend.failNext('previewOutputPath', reason)
    await startInSettings(backend)
    expect(await screen.findByText(message)).toBeVisible()
    expect(screen.getByText(detail)).toHaveAttribute('lang', 'en')
    expect(screen.queryByRole('alert')).toBeNull()
    expect(templateInput()).toBeValid()
  })

  it('저장을 누르면 기다리던 미리보기를 버리고, 다른 이유로 거부되면 다시 만든다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.clear(templateInput())
    await user.paste('{id}')
    backend.failNext('updateSettings', { code: 'storage_error', message: 'database is locked' })
    await user.keyboard('{Enter}')
    expect(screen.getByRole('alert')).toHaveTextContent('설정을 읽거나 저장하지 못했습니다.')
    expect(await screen.findByText(`${saved}\\984195`)).toBeVisible()

    // 이름 규칙을 고치면 일반 저장 오류도 지운다.
    await user.type(templateInput(), '2')
    expect(screen.queryByRole('alert')).toBeNull()
  })
})

describe('이름에 넣을 항목', () => {
  const toolbar = () => screen.getByRole('toolbar', { name: '이름에 넣을 항목' })

  it('누르면 마지막 커서나 선택 위치에 넣고, 바로 뒤에서 이어 쓰게 한다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    expect(within(toolbar()).getAllByRole('button').map((item) => item.textContent)).toEqual([
      '{artist} 작가',
      '{title} 제목',
      '{id} 작품 번호',
      '{group} 그룹',
      '{parody} 원작',
      '{character} 캐릭터',
      '{language} 언어',
      '{category} 분류',
    ])

    // 입력란을 건드린 적이 없으면 끝에 넣는다.
    await user.click(button('{language} 언어'))
    expect(templateInput()).toHaveValue(`${defaultTemplate}{language}`)
    expect(templateInput()).toHaveFocus()
    // 입력이 멈추기를 기다리지 않는다.
    await settle(() => {})
    expect(screen.getByText(/별빛 아래의 약속 \(984195\)한국어$/)).toBeVisible()

    await user.clear(templateInput())
    await user.paste('a/b')
    templateInput().setSelectionRange(2, 2)
    await user.click(button('{group} 그룹'))
    await user.keyboard('-')
    expect(templateInput()).toHaveValue('a/{group}-b')

    templateInput().setSelectionRange(0, 1)
    await user.click(button('{id} 작품 번호'))
    expect(templateInput()).toHaveValue('{id}/{group}-b')
    expect(templateInput().selectionStart).toBe('{id}'.length)
    expect(templateInput().selectionEnd).toBe('{id}'.length)

    await user.click(button('저장'))
    expect(backend.settings.outputTemplate).toBe('{id}/{group}-b')
  })

  it('Tab으로 지나가며 전체가 선택된 것은 지우지 않고, 직접 선택한 것은 바꾼다', async () => {
    const user = await startInSettings(new MemoryBackend())
    for (let stop = 0; stop < 3; stop++) await user.tab()
    expect(templateInput().selectionEnd! - templateInput().selectionStart!).toBe(
      defaultTemplate.length,
    )
    await user.keyboard('{Enter}')
    expect(templateInput()).toHaveValue(`${defaultTemplate}{artist}`)

    await user.keyboard('{Control>}a{/Control}')
    await user.click(button('{id} 작품 번호'))
    expect(templateInput()).toHaveValue('{id}')
  })

  it('Tab으로는 한 번만 멈추고, 화살표와 Home, End로 옮겨 다닌다', async () => {
    const user = await startInSettings(new MemoryBackend())
    await user.click(templateInput())
    await user.tab()
    expect(button('{artist} 작가')).toHaveFocus()
    for (const [key, name] of [
      ['ArrowLeft', '{category} 분류'],
      ['ArrowRight', '{artist} 작가'],
      ['ArrowDown', '{title} 제목'],
      ['ArrowUp', '{artist} 작가'],
      ['End', '{category} 분류'],
      ['Home', '{artist} 작가'],
      ['ArrowRight', '{title} 제목'],
    ]) {
      await user.keyboard(`{${key}}`)
      expect(button(name!)).toHaveFocus()
    }
    await user.tab()
    expect(modeRadio('폴더만')).toHaveFocus()
    await user.tab({ shift: true })
    expect(button('{title} 제목')).toHaveFocus()
    await user.keyboard('{Enter}')
    expect(templateInput()).toHaveValue(`${defaultTemplate}{title}`)
    expect(settingsDialog()).toBeVisible()
  })

  it('기본값으로 되돌리기는 입력란만 바꾼다', async () => {
    const backend = new MemoryBackend()
    backend.settings = { ...backend.settings, outputTemplate: '{id}' }
    const user = await startInSettings(backend)
    await user.click(button('기본값으로 되돌리기'))
    await settle(() => {})
    expect(templateInput()).toHaveValue(defaultTemplate)
    expect(templateInput()).toHaveFocus()
    expect(templateInput().selectionStart).toBe(defaultTemplate.length)
    expect(screen.getByText(/별빛 아래의 약속 \(984195\)$/)).toBeVisible()
    expect(button('기본값으로 되돌리기')).toBeDisabled()
    expect(button('저장')).toBeEnabled()
    expect(backend.settings.outputTemplate).toBe('{id}')
  })

  it('저장하지 않은 변경을 묻는 중에 누르면 편집으로 돌아간다', async () => {
    const user = await startInSettings(new MemoryBackend())
    await user.type(templateInput(), '2')
    await user.keyboard('{Escape}')
    expect(button('저장하지 않고 닫기')).toBeVisible()
    await user.click(button('{id} 작품 번호'))
    expect(button('저장')).toBeEnabled()
    expect(templateInput()).toHaveFocus()
  })

  it('저장하는 동안에는 입력란만 읽을 수 있다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.type(templateInput(), '2')
    backend.hold('updateSettings')
    await user.keyboard('{Enter}')
    expect(templateInput()).toHaveAttribute('readonly')
    expect(button('기본값으로 되돌리기')).toBeDisabled()
    for (const item of within(toolbar()).getAllByRole('button')) expect(item).toBeDisabled()
  })
})
