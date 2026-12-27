# reqwest for All Site Traffic

The feasibility gate set by ADR-0002 ran on the target Windows machine on 2026-12-25, and plain `reqwest` (`rustls`) retrieved every document and every **Slide** it asked for. We therefore take the first row of ADR-0002's decision table: `SiteTransport` has one production adapter, built on `reqwest`, and WebView2 is used only for interactive **Clearance Session** verification.

This was measured without a human-completed verification, because the site never asked for one. WebView2 did receive a `cf_clearance` cookie on its own, and `reqwest` sent it successfully, but whether a session a human unlocked carries over to `reqwest` is **not proven**. If that fails in practice, reopen this decision and consider WebView2 for documents, which mostly worked (see below).

## Considered Options

- **WebView2 for documents, `reqwest` for Slides**: host-side response capture works without script or remote IPC, but was less reliable: it captured three of the four **Article** and viewer documents tried, and the fourth timed out after 60 seconds. Not chosen, because it adds a browser window to every **Download Job** to solve a problem we did not observe.
- **`wreq`/BoringSSL impersonation**: still rejected as in ADR-0002. Nothing measured suggests the site treats `reqwest`'s TLS fingerprint differently.

## Consequences

- Connection resets, not challenges, are the everyday obstacle. Only about one in five or six cold TLS handshakes to `hentaipaw.com` succeeds, and one request needed 28 retries over 28 seconds. No request ran out of a 30-second budget here, but that one came within two seconds, so sequential attempts risk reporting `Network blocked` on a network that works. Try a longer budget, or racing a few handshakes, and measure it before settling the number. Warm connections are worth keeping.
- **Slides** come from a different host, `cdn.imagedeliveries.com`, which showed no resets. It needs its own connection budget, and never receives `hentaipaw.com` cookies.
- None of the **Slide** URLs seen had a query. For one seven-**Slide** **Article**, the viewer returned the same seven URLs when fetched again seven and a half hours later, and the 40-hex path segment of each equalled the SHA-1 of its image bytes. **Slide Sequence** matching can therefore compare URL paths. That a changed image always gets a new path is an inference from this one **Article**, and the hash is an undocumented property of the site, so use a mismatch as a signal and never as the only integrity check.
- **Listing** cards carry a country-flag class for the **Article**'s language, present on all 130 cards in the four **Listing** pages captured (70 of them are in the committed fixtures). A **Listing Candidate**'s language can be read from its card's flag, falling back to **Article** metadata when the flag is missing or unrecognized.
- The home page has two headings, each with its own card grid (`Daily Ranking`, then the paginated list), so a parser must not merge them blindly.
- `rustls` 0.23.49 marks its `ring` provider as deprecated for lacking post-quantum key exchange. It works today; moving to `aws-lc-rs` would bring back the NASM build requirement on Windows.

## 실제 사이트 시험 (2026-12-27, #5)

이슈 #5의 빌드한 앱으로 실제 **Article** 세 개를 내려받았다. **챌린지는 한 번도 나오지 않았다.** 따라서 사람이 마친 **Clearance Session**을 `reqwest`가 30분 동안 다시 쓸 수 있는지는 여전히 확인하지 못했다. 처음 챌린지를 만나면 문서 20개와 **Slide** 50개로 확인하고 여기에 적는다.

- **Slide** 34개(6, 11, 17)가 모두 저장됐다. 앱의 해석기를 거치지 않고 viewer 문서에서 따로 뽑은 주소와 비교해, 개수와 순서, 파일 내용의 SHA-1이 모두 맞았다. 주소의 40자리 16진수가 이미지의 SHA-1이라는 위의 관찰은 이 세 작품에서도 맞았다.
- 연결 끊김은 보이지 않았다. 2026-12-25에는 첫 TLS 연결 대부분이 끊겼으므로, 상황이 날마다 다르다고 보고 60초 재시도는 그대로 둔다.
- 시험할 작품을 고르려고 앱 밖에서 `curl`로 문서를 한 번에 3개씩 연달아 요청하자, 홈을 포함해 16번째 요청 무렵부터 `429`가 나왔다. 정확한 한도는 재지 않았다. 1분 안에 홈 요청은 다시 `200`이 됐다. 여러 작품을 이어 받을 때의 간격은 #15에서 정한다.
- `www.hentaipaw.com`은 DNS에 없다. 이 주소를 인식하지 않는 지금 동작을 그대로 둔다.
