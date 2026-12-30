# Site fixtures

Real `hentaipaw.com` documents captured on 2026-12-25 for issue #2, then sanitized.

| File | Source |
| --- | --- |
| `article.html` | `/articles/{id}` |
| `viewer.html` | `/viewer?articleId={id}&page=1` |
| `listing-home.html` | `/` |
| `listing-search.html` | `/articles/search?keyword=full+color` |
| `listing-artist.html` | `/artists/{id}` |
| `listing-rank.html` | `/articles/rank?t=daily&page=1` |
| `listing-search-empty.html` | `/articles/search?keyword=sample+keyword` |
| `listing-home-beyond.html` | `/?page=999999` |

Kept as captured: markup, the number of Flight pushes and the lengths at which they are cut, row framing, URL shapes, language flags, and pagination links.

Replaced, in both the HTML and the Flight stream: titles, names, slugs, **Article** ids, the ids of artists, groups, parodies, characters and tags, **Slide** hashes, dates, counts, the Next.js build id, Cloudflare ray ids, analytics and advertising ids, third-party hosts, and third-party scripts. The **Slide** hashes are therefore invented and do not match any image. Language and category ids are the site's own, because parsers may rely on them. No cookies were ever stored in these files.

`listing-artist.html`, `listing-rank.html`, `listing-search-empty.html`, `listing-home-beyond.html` 네 파일은 2026-12-30에 받았다. `<main>`만 남기고 스크립트를 지운 뒤, 제목·작품 번호·작가 이름과 번호(`Sample Artist`, `100001`)를 바꿨다. 출처 경로는 각 파일 내용에서 추정했다. `listing-search-empty.html`의 검색어는 `sample keyword`이다. `listing-home-beyond.html`은 범위를 넘긴 홈 쪽을 요청한 응답으로, 이전 쪽 링크가 `/?page=999998`이고 다음 쪽 링크가 `/?page=1000000`이라 요청 쪽을 `/?page=999999`로 적었다.

`T` rows in the Flight stream carry a byte length. If you edit a fixture, keep those lengths correct. Git must not convert line endings here for the same reason.

The sanitizer is on the `prototype/transport-spike` branch.
