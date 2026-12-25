# Site fixtures

Real `hentaipaw.com` documents captured on 2026-12-25 for issue #2, then sanitized.

| File | Source |
| --- | --- |
| `article.html` | `/articles/{id}` |
| `viewer.html` | `/viewer?articleId={id}&page=1` |
| `listing-home.html` | `/` |
| `listing-search.html` | `/articles/search?keyword=full+color` |

Kept as captured: markup, the number of Flight pushes and the lengths at which they are cut, row framing, URL shapes, language flags, and pagination links.

Replaced, in both the HTML and the Flight stream: titles, names, slugs, **Article** ids, the ids of artists, groups, parodies, characters and tags, **Slide** hashes, dates, counts, the Next.js build id, Cloudflare ray ids, analytics and advertising ids, third-party hosts, and third-party scripts. The **Slide** hashes are therefore invented and do not match any image. Language and category ids are the site's own, because parsers may rely on them. No cookies were ever stored in these files.

`T` rows in the Flight stream carry a byte length. If you edit a fixture, keep those lengths correct. Git must not convert line endings here for the same reason.

The sanitizer is on the `prototype/transport-spike` branch.
