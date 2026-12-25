// PROTOTYPE: turns out/raw documents into shareable fixtures. Usage: node tools/sanitize.mjs <outdir>
// Keeps markup, Flight framing and URL shapes; replaces names, titles, ids, hashes, rays and third-party scripts.
import fs from 'node:fs';
import crypto from 'node:crypto';
const dir = process.argv[2]; fs.mkdirSync(dir, { recursive: true });
const files = { 'article-3981579.html': 'article.html', 'viewer-3981579.html': 'viewer.html', 'listing-home.html': 'listing-home.html', 'listing-search.html': 'listing-search.html' };
const ids = new Map(), hashes = new Map(), names = new Map();
const src = Object.fromEntries(Object.keys(files).map(f => [f, fs.readFileSync('out/raw/' + f, 'utf8')]));
const un = s => s.replace(/&#x27;/g, "'").replace(/&quot;/g, '"').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');
const esc = s => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#x27;');
const samples = ['샘플 작품', 'サンプル作品', 'Sample Article: "A & B"', '示例作品'];
let n = 0;
const name = (s, make) => { s = un(s).trim(); if (s && s !== 'N/A' && !names.has(s)) names.set(s, make(++n)); };
for (const h of Object.values(src)) {
  for (const m of h.matchAll(/(?:\/articles\/|articleId=|articleId\\?":\\?"|imagedeliveries\.com\/)(\d+)/g)) if (!ids.has(m[1])) ids.set(m[1], String(9000001 + ids.size));
  for (const m of h.matchAll(/\b[0-9a-f]{40}\b/g)) if (!hashes.has(m[0])) hashes.set(m[0], crypto.createHash('sha1').update('fixture' + hashes.size).digest('hex'));
  for (const m of h.matchAll(/<div class="line-clamp-2[^>]*title="([^"]*)"/g)) name(m[1], i => `${samples[i % 4]} ${i}`);
  for (const m of h.matchAll(/<h1 class="[^"]*text-2xl[^"]*">([^<]*)<\/h1><div id="article-tag/g)) name(m[1], i => `${samples[i % 4]} ${i}`);
  for (const m of h.matchAll(/href="\/(artists|groups|parodies|characters|tags)\/\d+"><div[^>]*>([^<]*)</g)) name(m[2], i => `sample ${m[1].replace(/ies$/, 'y').replace(/s$/, '')} ${i}`);
}
// Cards and localized taxonomy that exist only inside the Flight stream.
const pushes = /self\.__next_f\.push\((\[1,"(?:[^"\\]|\\.)*"\])\)/g;
const builds = new Set(Object.values(src).flatMap(h => [...h.matchAll(/buildId\\?":\\?"([\w-]+)/g)].map(m => m[1])));
const taxa = new Map(), spots = new Map();
const walk = v => {
  if (Array.isArray(v)) return v.forEach(walk);
  if (!v || typeof v !== 'object') return;
  for (const k of ['title', 'title_ja', 'title_zh', 'slug']) if (typeof v[k] === 'string' && !UI.has(v[k])) name(v[k], i => k === 'slug' ? `sample-slug-${i}` : `${samples[i % 4]} ${i}`);
  Object.values(v).forEach(walk);
};
// Page furniture that uses a `title` prop. Card `alt` text is `<title>, <language>`, so naming the title covers it.
const UI = new Set(['Artists', 'Groups', 'Parodies', 'Characters', 'Tags', 'Language', 'Category']);
for (const h of Object.values(src)) {
  const b = Buffer.from([...h.matchAll(pushes)].map(m => JSON.parse(m[1])[1]).join(''));
  for (let i = 0; i < b.length;) {
    const c = b.indexOf(0x3a, i);
    if (b[c + 1] === 0x54) { const k = b.indexOf(0x2c, c); i = k + 1 + parseInt(b.subarray(c + 2, k).toString(), 16); continue; }
    let e = b.indexOf(0x0a, c); if (e < 0) e = b.length;
    walk(JSON.parse(b.subarray(c + 1, e).toString().replace(/^[A-Z]+(?=[\[{"])/, ''))); i = e + 1;
  }
  for (const m of h.matchAll(/\/(artists|groups|parodies|characters|tags)\/(\d+)/g)) if (!taxa.has(m[2])) taxa.set(m[2], String(100001 + taxa.size));
  for (const m of h.matchAll(/data-spots?(?:\\?":\\?"|=")([\d,]+)/g)) for (const d of m[1].split(',')) if (d && !spots.has(d)) spots.set(d, String(100001 + spots.size));
}
const order = [...names].sort((a, b) => b[0].length - a[0].length);
const q = s => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const common = s => {
  for (const b of builds) s = s.split(b).join('fixture'.padEnd(b.length, '0'));
  s = s.replace(/(\/(?:artists|groups|parodies|characters|tags)\/)(\d+)/g, (_, a, d) => a + taxa.get(d));
  s = s.replace(/("id":)(\d+)(?=[,}])/g, (m, a, d) => taxa.has(d) ? a + taxa.get(d) : m).replace(/("new_id":)\d+/g, (_, a) => a + '100000').replace(/("count":)\d{4,}/g, (_, a) => a + '12345');
  s = s.replace(/"(\d+)",(?=\{"href":"\/(?:artists|groups|parodies|characters|tags)\/)/g, (m, d) => `"${taxa.get(d) ?? d}",`);
  s = s.replace(/(data-spots?(?:":"|="))([\d,]+)/g, (_, a, l) => a + l.split(',').map(d => spots.get(d) ?? d).join(','));
  s = s.replace(/("(?:createdAt|updatedAt|publishedAt)":")[^"]*/g, (_, a) => a + '2026-01-01T00:00:00.000Z');
  s = s.replace(/G-[A-Z0-9]{10}\b/g, 'G-0000000000').replace(/https:\/\/(?:www\.googletagmanager\.com|use\.fontawesome\.com|fonts\.googleapis\.com|fonts\.gstatic\.com)/g, 'https://assets.example');
  s = s.replace(/(?<![\dA-Za-z])\d{5,7}(?![\dA-Za-z])/g, d => ids.get(d) ?? d);
  s = s.replace(/\b[0-9a-f]{40}\b/g, h => hashes.get(h) ?? h);
  return s.replace(/ray=[0-9a-f]+/g, 'ray=0000000000000000').replace(/\/\/(?:api|vb)\.[a-z0-9]+\.com\/[\w./]+/g, '//ads.example/tag.js');
};
// Long names are replaced anywhere; short ones only as a complete value, so ordinary words survive.
const swap = (s, enc, lead) => { for (const [a, b] of order) { const x = enc(a), y = enc(b); s = x.length > 14 ? s.split(x).join(y) : s.replace(new RegExp(`(${lead})${q(x)}(?=[<",\\\\])`, 'g'), (_, l) => l + y); } return s; };
const flight = s => {
  let b = Buffer.from(s), out = [], i = 0;
  while (i < b.length) {
    const c = b.indexOf(0x3a, i), head = b.subarray(i, c + 1).toString();
    if (b[c + 1] === 0x54) {
      const k = b.indexOf(0x2c, c), len = parseInt(b.subarray(c + 2, k).toString(), 16);
      out.push(b.subarray(i, k + 1).toString() + '<script>/* third-party script removed */</script>'.padEnd(len, ' ').slice(0, len));
      i = k + 1 + len;
    } else {
      let e = b.indexOf(0x0a, c); if (e < 0) e = b.length - 1;
      out.push(head + swap(common(b.subarray(c + 1, e + 1).toString()), x => JSON.stringify(x).slice(1, -1), '"')); i = e + 1;
    }
  }
  return out.join('');
};
for (const [f, to] of Object.entries(files)) {
  const re = /self\.__next_f\.push\((\[1,"(?:[^"\\]|\\.)*"\])\)/g, parts = [...src[f].matchAll(re)].map(m => JSON.parse(m[1])[1]);
  const clean = flight(parts.join('')); let at = 0, k = 0;
  // Same number of pushes and the same cut points, so splits inside strings and rows are preserved.
  const cut = parts.map((p, i) => { const s = i === parts.length - 1 ? clean.slice(at) : clean.slice(at, at + p.length); at += p.length; return s; });
  let h = src[f].replace(re, () => `\u0000${k++}\u0000`);
  h = h.replace(/(<script(?![^>]*src=)[^>]*>)([\s\S]*?)(<\/script>)/g, (m, a, b, c) => b.includes('\u0000') || b.includes('__next_f') ? m : a + '/* removed */' + c);
  h = swap(common(h), esc, '[>"]').replace(/(<meta name="description" content=")[^"]*/g, '$1Sample description').replace(/\u0000(\d+)\u0000/g, (_, i) => `self.__next_f.push([1,${JSON.stringify(cut[i]).replace(/</g, '\\u003c')}])`);
  fs.writeFileSync(`${dir}/${to}`, h);
}
fs.writeFileSync('out/sanitize-map.json', JSON.stringify([...names.keys()]));
console.log('ids', ids.size, 'hashes', hashes.size, 'names', names.size);
