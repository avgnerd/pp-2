#!/usr/bin/env node
// Local synthetic fixture server for HentaiPaw Downloader smoke and manual runs.
//
// It never contacts hentaipaw.com. It serves two invented Articles, their
// single-chunk viewer Flight documents and raw Slide bytes on 127.0.0.1, so the
// built executable can be exercised through HENTAIPAW_SITE_BASE_URL.
//
// Usage:
//   node scripts/fixture-server.mjs [--port 0] [--state-file <path>] [--requests-file <path>]
//
// After listening it writes JSON to --state-file:
//   { "baseUrl", "port", "articleUrls": { "9000001": "...", "9000002": "..." }, "slides": [...] }
import { createServer } from 'node:http'
import { readFileSync, writeFileSync } from 'node:fs'
import process from 'node:process'

const HOST = '127.0.0.1'
const ARTICLE_IDS = [9000001, 9000002]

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

function slideBytes(articleId, index) {
  return readFileSync(
    new URL(`./fixtures/slides/${articleId}-${index}.webp`, import.meta.url),
  )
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

  for (const [articleId, fixture] of fixtures) {
    for (const slide of fixture.slides) {
      if (url === slide.path) {
        send(res, 200, 'image/webp', slide.bytes)
        return
      }
    }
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
