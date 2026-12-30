#!/usr/bin/env node
// HentaiPaw Downloader smoke·수동 확인용 로컬 합성 fixture 서버.
//
// hentaipaw.com에는 접속하지 않는다. 기존 smoke 작품 2개와 앱 확인용 작품
// 500개(합계 502개)의 문서, 단일 청크 viewer Flight 문서, Slide 원본 바이트,
// 48x68 GIF 표지를 127.0.0.1에서 제공한다.
//
// Usage:
//   node scripts/fixture-server.mjs [--port 0] [--state-file <path>] [--requests-file <path>]
//
// After listening it writes JSON to --state-file:
//   { "baseUrl", "port", "articleUrls": { "9000001": "...", ... }, "slides": [...] }
import { createServer } from 'node:http'
import { readFileSync, writeFileSync } from 'node:fs'
import process from 'node:process'

const HOST = '127.0.0.1'
const EXISTING_ARTICLE_IDS = [9000001, 9000002]
const ADDED_ARTICLE_IDS = Array.from({ length: 500 }, (_, index) => 9000003 + index)
const ARTICLE_IDS = [...EXISTING_ARTICLE_IDS, ...ADDED_ARTICLE_IDS]
const COVER_WIDTH = 48
const COVER_HEIGHT = 68

function parseOption(name, fallback) {
  const index = process.argv.indexOf(name)
  if (index === -1) return fallback
  const value = process.argv[index + 1]
  if (value === undefined) {
    console.error(`Missing value for ${name}`)
    process.exit(2)
  }
  return value
}

const port = Number(parseOption('--port', '0'))
const stateFile = parseOption('--state-file', '')
const requestsFile = parseOption('--requests-file', '')

if (!Number.isInteger(port) || port < 0 || port > 65535) {
  console.error(`Invalid --port: ${port}`)
  process.exit(2)
}

const fixtures = new Map([
  [
    9000001,
    {
      title: 'Smoke Fixture Article',
      language: '中文',
      groups: [[501, 'Smoke Group']],
      characters: [[601, 'Smoke Character']],
      slides: [1, 2, 3].map((index) => ({
        path: `/cdn/9000001/${index}.webp`,
        bytes: slideBytes(9000001, index),
      })),
    },
  ],
  [
    9000002,
    {
      title: 'Smoke Fixture Article Two',
      language: '日本語',
      groups: [],
      characters: [[602, 'Second Smoke Character']],
      slides: [1, 2, 3].map((index) => ({
        path: `/cdn/9000002/${index}.webp`,
        bytes: slideBytes(9000002, index),
      })),
    },
  ],
])

const reusedSlideBytes = EXISTING_ARTICLE_IDS.flatMap((articleId) =>
  [1, 2, 3].map((index) => slideBytes(articleId, index)),
)

for (const [articleIndex, articleId] of ADDED_ARTICLE_IDS.entries()) {
  fixtures.set(articleId, {
    title: `Smoke Fixture Article ${articleId}`,
    language: articleIndex % 2 === 0 ? '中文' : '日本語',
    groups: [[501, 'Smoke Group']],
    characters: [[601, 'Smoke Character']],
    slides: [1, 2, 3].map((index) => ({
      path: `/cdn/${articleId}/${index}.webp`,
      bytes: reusedSlideBytes[(articleIndex * 3 + index - 1) % reusedSlideBytes.length],
    })),
  })
}

function slideBytes(articleId, index) {
  return readFileSync(
    new URL(`./fixtures/slides/${articleId}-${index}.webp`, import.meta.url),
  )
}

// 표지는 작품마다 다른 48x68 GIF 로 만든다. 팔레트의 주 색이 모두 달라
// 바이트와 화면 색이 겹치지 않고, 엔진이 바이트 서명으로 MIME 을 판별할 수 있다.
function coverPalette(articleIndex) {
  const r = 24 + (articleIndex % 26) * 8
  const g = 24 + Math.floor(articleIndex / 26) * 10
  const b = 24 + ((articleIndex * 67) % 200)
  const main = [r, g, b]
  return [
    main,
    main.map((channel) => channel + Math.round((255 - channel) * 0.65)),
    main.map((channel) => Math.round(channel * 0.5)),
    [246, 240, 230],
  ]
}

function coverPixels() {
  const pixels = new Uint8Array(COVER_WIDTH * COVER_HEIGHT)
  for (let y = 0; y < COVER_HEIGHT; y++) {
    for (let x = 0; x < COVER_WIDTH; x++) {
      let color = 0
      if (x === 0 || x === COVER_WIDTH - 1 || y === 0 || y === COVER_HEIGHT - 1) color = 3
      else if (y < 16) color = 1
      else if (y >= 56) color = 2
      pixels[y * COVER_WIDTH + x] = color
    }
  }
  return pixels
}

function encodeGifLzw(pixels, minCodeSize) {
  const clearCode = 1 << minCodeSize
  const endCode = clearCode + 1
  const bytes = []
  let bitBuffer = 0
  let bitCount = 0
  let codeSize = minCodeSize + 1
  let nextCode = endCode + 1
  let dictionary = new Map()

  function writeCode(code) {
    bitBuffer |= code << bitCount
    bitCount += codeSize
    while (bitCount >= 8) {
      bytes.push(bitBuffer & 0xff)
      bitBuffer >>>= 8
      bitCount -= 8
    }
  }

  writeCode(clearCode)
  let prefix = pixels[0]
  for (let i = 1; i < pixels.length; i++) {
    const suffix = pixels[i]
    const key = (prefix << 8) | suffix
    const entry = dictionary.get(key)
    if (entry !== undefined) {
      prefix = entry
      continue
    }
    writeCode(prefix)
    if (nextCode === 4096) {
      writeCode(clearCode)
      dictionary = new Map()
      nextCode = endCode + 1
      codeSize = minCodeSize + 1
    } else {
      dictionary.set(key, nextCode)
      nextCode++
      if (nextCode > (1 << codeSize) && codeSize < 12) codeSize++
    }
    prefix = suffix
  }
  writeCode(prefix)
  writeCode(endCode)
  if (bitCount > 0) bytes.push(bitBuffer & 0xff)
  return Uint8Array.from(bytes)
}

function coverGif(articleIndex) {
  const palette = coverPalette(articleIndex)
  const lzw = encodeGifLzw(coverPixels(), 2)
  const header = Buffer.from('GIF89a', 'ascii')
  const screen = Buffer.alloc(7)
  screen.writeUInt16LE(COVER_WIDTH, 0)
  screen.writeUInt16LE(COVER_HEIGHT, 2)
  screen[4] = 0x80 | 0x70 | 0x01
  const globalColorTable = Buffer.from(palette.flat())
  const descriptor = Buffer.alloc(10)
  descriptor[0] = 0x2c
  descriptor.writeUInt16LE(COVER_WIDTH, 5)
  descriptor.writeUInt16LE(COVER_HEIGHT, 7)
  const blocks = []
  for (let offset = 0; offset < lzw.length; offset += 255) {
    const chunk = lzw.subarray(offset, offset + 255)
    blocks.push(Buffer.from([chunk.length]), Buffer.from(chunk))
  }
  blocks.push(Buffer.from([0]))
  return Buffer.concat([
    header,
    screen,
    globalColorTable,
    descriptor,
    Buffer.from([2]),
    ...blocks,
    Buffer.from([0x3b]),
  ])
}

const covers = new Map(
  ARTICLE_IDS.map((articleId, articleIndex) => [articleId, coverGif(articleIndex)]),
)

const slidesByPath = new Map()
for (const fixture of fixtures.values()) {
  for (const slide of fixture.slides) slidesByPath.set(slide.path, slide.bytes)
}

function escapeHtml(value) {
  return String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
}

function metadataField(label, route, values) {
  const body =
    values.length === 0
      ? '<p class="py-1 text-sm text-neutral-300">N/A</p>'
      : values
          .map(
            ([id, name]) =>
              `<a href="/${route}/${id}"><div>${escapeHtml(name)}</div></a>`,
          )
          .join('')
  return `<div class="flex flex-wrap gap-1"><h3>${label}:</h3>${body}</div>`
}

function articleHtml(articleId) {
  const fixture = fixtures.get(articleId)
  const title = escapeHtml(fixture.title)
  const fields = [
    metadataField('Artists', 'artists', [[44557, 'Smoke Artist']]),
    metadataField('Groups', 'groups', fixture.groups),
    metadataField('Parodies', 'parodies', [[2807, 'Smoke Parody']]),
    metadataField('Characters', 'characters', fixture.characters),
    metadataField('Tags', 'tags', [
      [165, 'smoke tag one'],
      [181, 'smoke tag two'],
    ]),
    metadataField('Language', 'languages', [[3, fixture.language]]),
    metadataField('Category', 'categories', [[1, 'Hentai CG']]),
  ].join('')

  return `<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>${title} - HentaiPaw</title></head><body><main><div id="article-details"><div class="container"><div class="flex"><div class="cover"><a href="/viewer?articleId=${articleId}&amp;page=1"><img src="/covers/${articleId}.webp" alt="${title}"></a></div><div class="details"><h1>${title}</h1><div id="article-tag-information"><div>${fields}</div></div></div></div></div></div></main></body></html>`
}

function viewerHtml(articleId, baseUrl) {
  const fixture = fixtures.get(articleId)
  const slides = fixture.slides
    .map((slide) => ({ src: `${baseUrl}${slide.path}` }))
    .map((slide) => `{"src":${JSON.stringify(slide.src)}}`)
    .join(',')
  const text = `{"articleId":"${articleId}","slides":[${slides}],"startingPage":0}`
  // 실제 viewer 처럼 Article JSON 은 LF 로 끝나는 모델 행에 둔다. T 행은 글자다.
  const payload = `15:${text}\n`
  const scriptPayload = JSON.stringify(payload)
  return `<!DOCTYPE html><html><head><meta charset="utf-8"><title>Viewer - HentaiPaw</title></head><body><div id="viewer"></div><script>(self.__next_f=self.__next_f||[]).push([0]);self.__next_f.push([2,null])</script><script>self.__next_f.push([1,${scriptPayload}])</script></body></html>`
}

let baseUrl = ''
const requests = []

function recordRequest(url) {
  requests.push(url)
  if (requestsFile) {
    writeFileSync(requestsFile, JSON.stringify({ requests }, null, 2))
  }
}

function send(res, status, contentType, body) {
  res.writeHead(status, {
    'content-type': contentType,
    'content-length': Buffer.byteLength(body),
    'cache-control': 'no-store',
  })
  res.end(body)
}

const server = createServer((req, res) => {
  const url = req.url ?? '/'
  recordRequest(url)

  if (url === '/__requests') {
    send(res, 200, 'application/json; charset=utf-8', JSON.stringify({ requests }))
    return
  }

  const articleMatch = /^\/articles\/(\d+)\/?$/.exec(url)
  if (articleMatch) {
    const articleId = Number(articleMatch[1])
    if (fixtures.has(articleId)) {
      send(res, 200, 'text/html; charset=utf-8', articleHtml(articleId))
    } else {
      send(res, 404, 'text/plain; charset=utf-8', 'not found')
    }
    return
  }

  const viewerMatch = /^\/viewer\?articleId=(\d+)&page=1$/.exec(url)
  if (viewerMatch) {
    const articleId = Number(viewerMatch[1])
    if (fixtures.has(articleId)) {
      send(res, 200, 'text/html; charset=utf-8', viewerHtml(articleId, baseUrl))
    } else {
      send(res, 404, 'text/plain; charset=utf-8', 'not found')
    }
    return
  }

  const coverMatch = /^\/covers\/(\d+)\.webp$/.exec(url)
  if (coverMatch) {
    const cover = covers.get(Number(coverMatch[1]))
    if (cover !== undefined) {
      send(res, 200, 'image/gif', cover)
    } else {
      send(res, 404, 'text/plain; charset=utf-8', 'not found')
    }
    return
  }

  const slide = slidesByPath.get(url)
  if (slide !== undefined) {
    send(res, 200, 'image/webp', slide)
    return
  }

  send(res, 404, 'text/plain; charset=utf-8', 'not found')
})

server.on('error', (error) => {
  console.error(`Fixture server error: ${error.message}`)
  process.exit(1)
})

server.listen(port, HOST, () => {
  const address = server.address()
  if (address === null || typeof address === 'string') {
    console.error('Fixture server did not expose a TCP port')
    process.exit(1)
  }
  baseUrl = `http://${HOST}:${address.port}`
  const state = {
    baseUrl,
    port: address.port,
    pid: process.pid,
    articleUrls: Object.fromEntries(
      ARTICLE_IDS.map((id) => [String(id), `${baseUrl}/articles/${id}`]),
    ),
    slides: ARTICLE_IDS.flatMap((id) =>
      fixtures.get(id).slides.map((slide) => `${baseUrl}${slide.path}`),
    ),
  }
  if (stateFile) {
    writeFileSync(stateFile, JSON.stringify(state, null, 2))
  }
  console.log(`HentaiPaw fixture server listening on ${baseUrl}`)
})

function shutdown() {
  server.close(() => process.exit(0))
  setTimeout(() => process.exit(0), 1000).unref()
}

process.on('SIGINT', shutdown)
process.on('SIGTERM', shutdown)
