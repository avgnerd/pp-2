# PROTOTYPE: transport feasibility spike (issue #2)

Throwaway. Lives only on `prototype/transport-spike`; never merge into the product.

Question: can plain `reqwest` (rustls + ring) fetch documents and Slides after a
human completes verification in WebView2, or do documents need WebView2 capture?

    cargo run --release -- tls                     # cold handshakes, no window
    cargo run --release -- probe                   # one of everything, saves raw fixtures
    cargo run --release -- sustain --minutes 32    # the 20 documents / 50 Slides bar
    cargo run --release -- warm                    # run after a restart, nobody touches the window
    cargo run --release -- stability               # run hours apart, compares Slide URLs

Add `--proxy local` (built-in CONNECT proxy) or `--proxy http://host:port`.
Add `--articles 1,2,3` to choose Articles; otherwise they come from the home Listing.

If the window shows a verification, complete it by hand; the harness continues alone.
`out/` holds logs, raw documents and WebView2 profiles (which contain live cookies). Do not commit it.
Slides are checked in memory and discarded. Articles tagged with minors are skipped.
