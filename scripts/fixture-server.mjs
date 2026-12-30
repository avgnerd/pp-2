#!/usr/bin/env node
// HentaiPaw Downloader smoke·수동 확인용 로컬 합성 fixture 서버.
//
// hentaipaw.com에는 접속하지 않는다. 기존 smoke 작품 2개와 앱 확인용 작품
// 500개(합계 502개)의 문서, 단일 청크 viewer Flight 문서, Slide 원본 바이트,
// 48x68 PNG 표지를 127.0.0.1에서 제공한다. Listing 확인용으로 40개 작품
// 목록(`/artists/44557?page=1`), 결과 없는 검색
// (`/articles/search?keyword=no-results`), 구조가 바뀐 검색
// (`/articles/search?keyword=broken`) 문서도 제공한다.
//
// Usage:
//   node scripts/fixture-server.mjs [--port 0] [--state-file <path>] [--requests-file <path>]
//
// 서버가 요청을 받기 시작하면 `--state-file`에 아래 JSON을 쓴다:
//   { "baseUrl", "port", "articleUrls": { "9000001": "...", ... }, "slides": [...],
//     "listings": { "artist": "...", "searchEmpty": "...", "searchBroken": "..." } }
import { createServer } from 'node:http'
import { readFileSync, writeFileSync } from 'node:fs'
import process from 'node:process'
import { crc32, deflateSync } from 'node:zlib'

const HOST = '127.0.0.1'
const EXISTING_ARTICLE_IDS = [9000001, 9000002]
const ADDED_ARTICLE_IDS = Array.from({ length: 500 }, (_, index) => 9000003 + index)
const ARTICLE_IDS = [...EXISTING_ARTICLE_IDS, ...ADDED_ARTICLE_IDS]
const LISTING_ARTICLE_IDS = ARTICLE_IDS.slice(0, 40)
const LISTING_ARTIST_ID = 44557
const LISTING_PATHS = {
  artist: `/artists/${LISTING_ARTIST_ID}?page=1`,
  searchEmpty: '/articles/search?keyword=no-results',
  searchBroken: '/articles/search?keyword=broken',
}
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

// 표지는 작품마다 다른 48x68 PNG 로 만든다. 주 색이 겹치지 않아 바이트와
// 화면 색이 모두 달라지고, 표준 zlib 압축만으로 짧게 만든다.
function coverPng(articleIndex) {
  const main = [
    24 + (articleIndex % 26) * 8,
    24 + Math.floor(articleIndex / 26) * 10,
    24 + ((articleIndex * 67) % 200),
  ]
  const lighter = main.map((channel) => channel + Math.round((255 - channel) * 0.65))
  const darker = main.map((channel) => Math.round(channel * 0.5))
  const border = [246, 240, 230]
  const stride = 1 + COVER_WIDTH * 3
  const raw = Buffer.alloc(stride * COVER_HEIGHT)
  for (let y = 0; y < COVER_HEIGHT; y++) {
    const offset = y * stride
    for (let x = 0; x < COVER_WIDTH; x++) {
      let color = main
      if (x === 0 || x === COVER_WIDTH - 1 || y === 0 || y === COVER_HEIGHT - 1) color = border
      else if (y < 16) color = lighter
      else if (y >= 56) color = darker
      raw.set(color, offset + 1 + x * 3)
    }
  }
  const header = Buffer.alloc(13)
  header.writeUInt32BE(COVER_WIDTH, 0)
  header.writeUInt32BE(COVER_HEIGHT, 4)
  header[8] = 8
  header[9] = 2
  const chunk = (type, data) => {
    const out = Buffer.alloc(12 + data.length)
    out.writeUInt32BE(data.length, 0)
    out.write(type, 4, 4, 'ascii')
    data.copy(out, 8)
    out.writeUInt32BE(crc32(out.subarray(4, 8 + data.length)), 8 + data.length)
    return out
  }
  return Buffer.concat([
    Buffer.from('89504e470d0a1a0a', 'hex'),
    chunk('IHDR', header),
    chunk('IDAT', deflateSync(raw)),
    chunk('IEND', Buffer.alloc(0)),
  ])
}

const covers = new Map(
  ARTICLE_IDS.map((articleId, articleIndex) => [articleId, coverPng(articleIndex)]),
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

  return `<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>${title} - HentaiPaw</title></head><body><main><div id="article-details"><div class="container"><div class="flex"><div class="cover"><a href="/viewer?articleId=${articleId}&amp;page=1"><img src="/covers/${articleId}.png" alt="${title}"></a></div><div class="details"><h1>${title}</h1><div id="article-tag-information"><div>${fields}</div></div></div></div></div></div></main></body></html>`
}

// Listing 카드의 국기 클래스는 기존 fixture 의 언어 표기와 맞춘다.
function cardFlagClass(language) {
  return language === '日本語' ? 'fi-jp' : 'fi-cn'
}

function listingCardHtml(articleId) {
  const fixture = fixtures.get(articleId)
  const title = escapeHtml(fixture.title)
  return `<a class="group mx-auto w-full max-w-[300px] overflow-hidden rounded-lg transition-opacity duration-300 ease-in-out hover:opacity-70" href="/articles/${articleId}"><div class="relative mx-auto aspect-[2/3]"><img class="h-full w-full object-cover" alt="${title}, ${escapeHtml(fixture.language)}" src="/covers/${articleId}.png" loading="lazy"/></div><div class="flex gap-2 bg-neutral-600 px-2 py-1"><div class="w-fit"><span class="fi ${cardFlagClass(fixture.language)}"></span></div><div><div class="line-clamp-2 h-10 text-sm transition-colors duration-300 group-hover:text-accent" title="${title}">${title}</div><div><p class="line-clamp-1 text-xs text-muted-foreground"></p></div></div></div></a>`
}

function listingHtml() {
  const cards = LISTING_ARTICLE_IDS.map(listingCardHtml).join('')
  return `<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>Smoke Artist - HentaiPaw</title></head><body class="dark"><main class="my-5"><div class="space-y-8"><div class="container px-2 md:px-5 space-y-8 py-5 bg-[#1f1f1f] rounded-2xl"><h1 class="text-center text-[24px] font-bold">Smoke Artist</h1><div class="flex justify-center"><a href="/artists/${LISTING_ARTIST_ID}"><button class="inline-flex items-center justify-center whitespace-nowrap rounded-sm text-sm font-medium transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 hover:bg-accent hover:text-accent-foreground h-9 p-2 controls active">Recent</button></a><a href="/artists/${LISTING_ARTIST_ID}?type=popular"><button class="inline-flex items-center justify-center whitespace-nowrap rounded-sm text-sm font-medium transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 hover:bg-accent hover:text-accent-foreground h-9 p-2 controls">Popular</button></a></div><div class="grid grid-cols-2 gap-2 md:gap-5 md:grid-cols-3 lg:grid-cols-4 xl:grid-cols-5 items-center">${cards}</div></div><nav role="navigation" aria-label="pagination" class="mx-auto flex w-full justify-center container"><ul class="flex flex-row items-center gap-1 w-fit"><li class=""><a aria-current="page" class="flex h-10 w-fit min-w-10 shrink-0 items-center justify-center rounded-full text-lg font-bold hover:bg-accent text-primary" href="${LISTING_PATHS.artist}">1</a></li></ul></nav></div></main></body></html>`
}

// 실제 listing-search-empty.html 처럼 "No results found" 제목만 있고 grid 와
// pagination 이 없는 결과 없음 페이지다.
function searchEmptyHtml(keyword) {
  const label = escapeHtml(keyword)
  return `<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>No results found - HentaiPaw</title></head><body class="dark"><main class="my-5"><div class="container space-y-4"><h1 class="text-center text-xl font-bold md:text-[24px]">No results found &#x27;${label}&#x27;</h1><div class="flex w-full justify-center"><a class="mx-auto" href="/"><button class="inline-flex items-center justify-center whitespace-nowrap rounded-sm text-sm font-medium transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 bg-primary text-primary-foreground shadow hover:bg-primary/90 h-9 p-2">Go to home</button></a></div></div></main></body></html>`
}

// 구조가 바뀐 검색 결과 페이지다. "No results found" 제목도 아니고 pagination
// 있는 빈 grid 도 아니며, 작품 목록을 담던 `grid` 컨테이너가 통째로 빠진 채
// 카드도 `/articles/{id}` 링크가 아닌 다른 마크업으로 렌더링된다. 목록 파서가
// 작품 번호와 제목을 읽을 수 없으므로 `site_layout_changed` 로 판정해야 한다.
function searchBrokenHtml() {
  const cards = EXISTING_ARTICLE_IDS.map((articleId) => {
    const title = escapeHtml(fixtures.get(articleId).title)
    return `<div class="result-card"><img class="h-full w-full object-cover" src="/covers/${articleId}.png" alt=""/><p class="mt-2 text-sm">${title}</p></div>`
  }).join('')
  return `<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>Search results - HentaiPaw</title></head><body class="dark"><main class="my-5"><div class="container space-y-8"><h1 class="text-center text-xl font-bold md:text-[24px]">Search results for &#x27;broken&#x27;</h1><div class="results-list">${cards}</div></div></main></body></html>`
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

  if (url === LISTING_PATHS.artist || url === `/artists/${LISTING_ARTIST_ID}`) {
    send(res, 200, 'text/html; charset=utf-8', listingHtml())
    return
  }

  if (url === LISTING_PATHS.searchEmpty) {
    send(res, 200, 'text/html; charset=utf-8', searchEmptyHtml('no-results'))
    return
  }

  if (url === LISTING_PATHS.searchBroken) {
    send(res, 200, 'text/html; charset=utf-8', searchBrokenHtml())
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

  const coverMatch = /^\/covers\/(\d+)\.png$/.exec(url)
  if (coverMatch) {
    const cover = covers.get(Number(coverMatch[1]))
    if (cover !== undefined) {
      send(res, 200, 'image/png', cover)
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
    listings: {
      artist: `${baseUrl}${LISTING_PATHS.artist}`,
      searchEmpty: `${baseUrl}${LISTING_PATHS.searchEmpty}`,
      searchBroken: `${baseUrl}${LISTING_PATHS.searchBroken}`,
    },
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
