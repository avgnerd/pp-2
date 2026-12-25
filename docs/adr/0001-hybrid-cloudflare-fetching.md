# Hybrid Chrome-TLS Rust Fetcher with WebView2 Clearance Fallback

`hentaipaw.com` sits behind Cloudflare bot protection (returning `HTTP 403` to standard HTTP clients), and default Windows Schannel TLS handshakes suffer TCP connection resets on Korean ISPs. We perform primary HTML, Next.js RSC, and **Slide** image downloads in Rust using a Chrome-TLS-impersonating HTTP client, and fall back to a Tauri WebView2 window only to acquire or refresh the **Clearance Session** (`cf_clearance` cookies and matching `User-Agent`) when Cloudflare challenges occur.

## Considered Options

- **Plain Rust HTTP client (`reqwest` with OS Schannel or `rustls`) without WebView2**: Rejected because Schannel triggers TLS handshake resets, and non-browser TLS fingerprints or expired Turnstile clearance cannot pass Cloudflare `403` challenges unattended.
- **WebView2 rendering for every HTML/RSC request**: Rejected as the primary path because rendering multi-page **Listings** in a full browser instance adds substantial latency and memory overhead compared to direct HTTP fetches reusing a valid **Clearance Session**.

## Consequences

- Network proxy configuration (`System`, `Direct`, or custom `HTTP`/`SOCKS5`) and `User-Agent` strings must be synchronized between the Rust HTTP client and the WebView2 clearance window, since Cloudflare binds `cf_clearance` validity to client IP, `User-Agent`, and network profile.
- When any worker encounters a Cloudflare `403` challenge, the active **Download Job** queue pauses globally until the WebView2 bridge refreshes the **Clearance Session**, preventing cascading failures across concurrent jobs.
