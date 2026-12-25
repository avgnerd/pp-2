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
