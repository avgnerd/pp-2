// PROTOTYPE for issue #2. Throwaway: answers which transport works, nothing else.
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    io::Write,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::{sleep, timeout},
};
use url::Url;

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SITE: &str = "https://hentaipaw.com";
const HOST: &str = "hentaipaw.com";
const SKIP: [&str; 5] = ["loli", "shota", "toddler", "infant", "kodomo"];

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}
fn out() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out")
}
fn log(mut v: Value) {
    v["t"] = json!(now());
    println!("{v}");
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(out().join("log.jsonl")).unwrap();
    writeln!(f, "{v}").unwrap();
}

#[derive(Clone)]
struct Args {
    cmd: String,
    proxy: Option<String>,
    minutes: u64,
    articles: Vec<u64>,
}
fn args() -> Args {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    Args {
        cmd: a.first().cloned().unwrap_or("probe".into()),
        proxy: opt("--proxy"),
        minutes: opt("--minutes").and_then(|m| m.parse().ok()).unwrap_or(32),
        articles: opt("--articles").map(|s| s.split(',').filter_map(|x| x.parse().ok()).collect()).unwrap_or_default(),
    }
}

// ---------- WebView2 side: observe responses on the host, never run script ----------
struct Captured {
    uri: String,
    status: i32,
    challenge: bool,
    ua: String,
    body: Option<Vec<u8>>,
}

fn observe(win: &WebviewWindow, tx: mpsc::UnboundedSender<Captured>) -> tauri::Result<()> {
    use webview2_com::{take_pwstr, Microsoft::Web::WebView2::Win32::*, *};
    use windows::Win32::System::Com::IStream;
    use windows_core::{Interface, HSTRING, PWSTR};
    win.with_webview(move |wv| unsafe {
        let core: ICoreWebView2_2 = wv.controller().CoreWebView2().unwrap().cast().unwrap();
        let handler = WebResourceResponseReceivedEventHandler::create(Box::new(move |_, a| {
            let Some(a) = a else { return Ok(()) };
            let (req, res) = (a.Request()?, a.Response()?);
            let mut p = PWSTR::null();
            req.Uri(&mut p)?;
            let uri = take_pwstr(p);
            if Url::parse(&uri).ok().and_then(|u| u.host_str().map(|h| h != HOST)).unwrap_or(true) {
                return Ok(());
            }
            let headers = res.Headers()?;
            let head = |n: &str| {
                let mut p = PWSTR::null();
                headers.GetHeader(&HSTRING::from(n), &mut p).map(|_| take_pwstr(p)).unwrap_or_default()
            };
            if !head("content-type").starts_with("text/html") {
                return Ok(());
            }
            let mut p = PWSTR::null();
            let ua = req.Headers()?.GetHeader(&HSTRING::from("User-Agent"), &mut p).map(|_| take_pwstr(p)).unwrap_or_default();
            let mut status = 0;
            res.StatusCode(&mut status)?;
            let challenge = head("cf-mitigated") == "challenge";
            if challenge || status != 200 {
                let _ = tx.send(Captured { uri, status, challenge, ua, body: None });
                return Ok(());
            }
            let tx = tx.clone();
            res.GetContent(&WebResourceResponseViewGetContentCompletedHandler::create(Box::new(
                move |hr, stream: Option<IStream>| {
                    let mut body = None;
                    if let (Ok(()), Some(s)) = (hr, stream) {
                        let (mut all, mut buf) = (Vec::new(), vec![0u8; 65536]);
                        loop {
                            let mut n = 0u32;
                            if s.Read(buf.as_mut_ptr() as _, buf.len() as u32, Some(&mut n)).is_err() || n == 0 {
                                break;
                            }
                            all.extend_from_slice(&buf[..n as usize]);
                        }
                        body = Some(all);
                    }
                    let _ = tx.send(Captured { uri, status, challenge, ua, body });
                    Ok(())
                },
            )))
        }));
        let mut token = Default::default();
        core.add_WebResourceResponseReceived(&handler, &mut token).unwrap();
    })
}

struct Web {
    win: WebviewWindow,
    rx: mpsc::UnboundedReceiver<Captured>,
    ua: String,
}
impl Web {
    /// Navigate and wait for this document. A human may need to complete a challenge meanwhile.
    async fn doc(&mut self, url: &str, wait: u64) -> Res<(Vec<u8>, bool)> {
        while self.rx.try_recv().is_ok() {}
        let (want, t) = (Url::parse(url)?, Instant::now());
        let mut challenged = false;
        self.win.navigate(want.clone())?;
        while t.elapsed().as_secs() < wait {
            let Ok(Some(c)) = timeout(Duration::from_secs(5), self.rx.recv()).await else { continue };
            let u = Url::parse(&c.uri)?;
            if c.challenge && !challenged {
                challenged = true;
                println!(">>> Verification shown. Please complete it in the window.");
            }
            if u.path() != want.path() {
                continue;
            }
            self.ua = c.ua;
            log(json!({"via":"webview2","kind":kind(&want),"status":c.status,"challenge":c.challenge,
                "bytes":c.body.as_ref().map(|b| b.len()),"null_stream":c.status==200 && c.body.is_none(),"ms":t.elapsed().as_millis() as u64}));
            if let Some(b) = c.body {
                return Ok((b, challenged));
            }
        }
        Err(format!("webview2 timed out after {wait}s").into())
    }
    async fn cookies(&self, url: &str) -> Res<String> {
        let (win, u) = (self.win.clone(), Url::parse(url)?);
        // Off the UI thread: cookies_for_url deadlocks when called from it.
        let c = tokio::task::spawn_blocking(move || win.cookies_for_url(u)).await??;
        log(json!({"cookie_names": c.iter().map(|c| c.name().to_string()).collect::<Vec<_>>(), "for": Url::parse(url)?.host_str()}));
        Ok(c.iter().map(|c| format!("{}={}", c.name(), c.value())).collect::<Vec<_>>().join("; "))
    }
}

// ---------- reqwest side ----------
fn kind(u: &Url) -> &'static str {
    match u.path() {
        "/viewer" => "viewer",
        p if p.starts_with("/articles/") && p[10..].parse::<u64>().is_ok() => "article",
        _ if u.host_str() == Some(HOST) => "listing",
        _ => "slide",
    }
}
struct Http {
    client: reqwest::Client,
    ua: String,
    cookie: String,
}
impl Http {
    fn new(proxy: &Option<String>, ua: String, cookie: String) -> Res<Self> {
        let b = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60));
        let b = match proxy {
            Some(p) => b.proxy(reqwest::Proxy::all(p)?),
            None => b.no_proxy(),
        };
        Ok(Self { client: b.build()?, ua, cookie })
    }
    async fn get(&self, url: &str, slide: bool) -> Res<Vec<u8>> {
        let u = Url::parse(url)?;
        let (t, mut resets) = (Instant::now(), 0);
        let r = loop {
            let mut q = self.client.get(u.clone()).header("User-Agent", &self.ua).header("Accept-Language", "ko,en;q=0.8");
            q = if slide { q.header("Accept", "image/*,*/*;q=0.8").header("Referer", format!("{SITE}/")) } else { q.header("Accept", "text/html") };
            if u.host_str() == Some(HOST) && !self.cookie.is_empty() {
                q = q.header("Cookie", &self.cookie);
            }
            match q.send().await {
                Ok(r) => break r,
                Err(e) if e.is_connect() && t.elapsed().as_secs() < 30 => {
                    resets += 1;
                    sleep(Duration::from_millis(400)).await;
                }
                Err(e) => {
                    log(json!({"via":"reqwest","kind":if slide {"slide"} else {kind(&u)},"host":u.host_str(),"error":e.to_string(),"connect_error":e.is_connect(),"resets":resets}));
                    return Err(e.into());
                }
            }
        };
        let h = |n: &str| r.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let (status, challenge, ct, ver, loc) =
            (r.status().as_u16(), h("cf-mitigated") == "challenge", h("content-type"), format!("{:?}", r.version()), h("location"));
        let body = r.bytes().await?.to_vec();
        let magic = match &body[..] {
            [0xff, 0xd8, 0xff, ..] => "jpeg",
            [0x89, b'P', b'N', b'G', ..] => "png",
            [b'G', b'I', b'F', b'8', ..] => "gif",
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
            b if b.get(4..12).is_some_and(|x| x == b"ftypavif") => "avif",
            _ => "none",
        };
        let ok = status == 200 && !challenge && (!slide || magic != "none");
        log(json!({"via":"reqwest","kind":if slide {"slide"} else {kind(&u)},"host":u.host_str(),"status":status,"challenge":challenge,"ok":ok,
            "type":ct,"magic":magic,"bytes":body.len(),"http":ver,"resets":resets,"redirect":!loc.is_empty(),"ms":t.elapsed().as_millis() as u64}));
        if ok { Ok(body) } else { Err(format!("status {status} challenge {challenge}").into()) }
    }
}

// ---------- just enough parsing ----------
fn article_ids(html: &str) -> Vec<u64> {
    let d = scraper::Html::parse_document(html);
    let s = scraper::Selector::parse("a[href^='/articles/']").unwrap();
    let mut seen = BTreeSet::new();
    d.select(&s).filter_map(|a| a.value().attr("href")?[10..].parse().ok()).filter(|i| seen.insert(*i)).collect()
}
fn tag_names(html: &str) -> Vec<String> {
    let d = scraper::Html::parse_document(html);
    let s = scraper::Selector::parse("#article-tag-information a[href^='/tags/']").unwrap();
    d.select(&s).map(|a| a.text().collect::<String>().trim().to_lowercase()).collect()
}
fn slides(html: &str) -> Vec<String> {
    let mut flight = String::new();
    for part in html.split("self.__next_f.push(").skip(1) {
        let v = serde_json::Deserializer::from_str(part).into_iter::<Value>().next();
        if let Some(Ok(v)) = v {
            if v[0] == 1 {
                flight.push_str(v[1].as_str().unwrap_or(""));
            }
        }
    }
    let Some(i) = flight.find("\"slides\":[") else { return vec![] };
    match serde_json::Deserializer::from_str(&flight[i + 9..]).into_iter::<Value>().next() {
        Some(Ok(v)) => v.as_array().unwrap().iter().filter_map(|s| s["src"].as_str().map(String::from)).collect(),
        _ => vec![],
    }
}
fn save(name: &str, b: &[u8]) {
    let d = out().join("raw");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join(name), b).unwrap();
}
fn abs(u: &str) -> String {
    Url::parse(SITE).unwrap().join(u).map(|u| u.to_string()).unwrap_or_default()
}

// ---------- experiments ----------
async fn tls() -> Res<()> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut cfg = rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    cfg.resumption = rustls::client::Resumption::disabled();
    let con = tokio_rustls::TlsConnector::from(Arc::new(cfg));
    let addr = tokio::net::lookup_host((HOST, 443)).await?.find(|a| a.is_ipv4()).ok_or("no ipv4")?;
    // Same edge address for both names, so only the SNI differs.
    for sni in [HOST, "www.cloudflare.com"] {
        let (mut ok, mut errs) = (0, std::collections::BTreeMap::<String, u32>::new());
        for _ in 0..40 {
            let r = timeout(Duration::from_secs(8), async {
                let s = TcpStream::connect(addr).await?;
                con.connect(sni.to_string().try_into().unwrap(), s).await
            }).await;
            match r {
                Ok(Ok(_)) => ok += 1,
                Ok(Err(e)) => *errs.entry(format!("{:?}", e.kind())).or_default() += 1,
                Err(_) => *errs.entry("timeout".into()).or_default() += 1,
            }
            sleep(Duration::from_millis(300)).await;
        }
        log(json!({"exp":"tls","sni":sni,"ok":ok,"of":40,"errors":errs}));
    }
    Ok(())
}

async fn article(h: &Http, id: u64, n: usize, raw: bool) -> Res<(usize, usize)> {
    let a = h.get(&format!("{SITE}/articles/{id}"), false).await?;
    // Tag URLs are numeric, so match tag names. No readable tags means skip as well.
    let tags = tag_names(&String::from_utf8_lossy(&a));
    if tags.is_empty() || tags.iter().any(|t| SKIP.iter().any(|s| t.contains(s))) {
        println!("skipping {id}");
        return Ok((1, 0));
    }
    let v = h.get(&format!("{SITE}/viewer?articleId={id}&page=1"), false).await?;
    if raw {
        save(&format!("article-{id}.html"), &a);
        save(&format!("viewer-{id}.html"), &v);
    }
    let s = slides(&String::from_utf8_lossy(&v));
    let hosts: BTreeSet<_> = s.iter().filter_map(|u| Url::parse(&abs(u)).ok()?.host_str().map(String::from)).collect();
    log(json!({"exp":"parse","article":id,"slides":s.len(),"hosts":hosts,"with_query":s.iter().filter(|u| u.contains('?')).count()}));
    let mut good = 0;
    for u in s.iter().take(n) {
        good += h.get(&abs(u), true).await.is_ok() as usize;
        sleep(Duration::from_millis(500)).await;
    }
    Ok((2, good))
}

async fn work(a: Args, mut w: Web) -> Res<()> {
    let tag = if a.proxy.is_some() { "proxy" } else { "direct" };
    log(json!({"exp":a.cmd,"start":true,"mode":tag}));
    // Is verification even needed? One request with no cookies, before the window has loaded.
    if a.cmd == "probe" {
        let bare = Http::new(&a.proxy, "transport-spike".into(), String::new())?;
        log(json!({"exp":"no_cookie_baseline","ok":bare.get(&format!("{SITE}/"), false).await.is_ok()}));
    }
    // warm: nobody interacts, so give up quickly if a challenge appears.
    let (home, challenged) = w.doc(&format!("{SITE}/"), if a.cmd == "warm" { 60 } else { 900 }).await?;
    log(json!({"exp":a.cmd,"mode":tag,"session_ready":true,"human_challenge":challenged}));
    let cookie = w.cookies(SITE).await?;
    let h = Http::new(&a.proxy, w.ua.clone(), cookie)?;
    let ids = if a.articles.is_empty() { article_ids(&String::from_utf8_lossy(&home)) } else { a.articles.clone() };
    log(json!({"exp":a.cmd,"candidates":ids.len(),"ua_chrome":w.ua.contains("Chrome/")}));

    match a.cmd.as_str() {
        "probe" => {
            save("listing-home-webview.html", &home);
            for (n, p) in [("home", "/"), ("home-p2", "/?page=2"), ("rank", "/articles/rank"), ("search", "/articles/search?keyword=full+color")] {
                if let Ok(b) = h.get(&format!("{SITE}{p}"), false).await {
                    log(json!({"exp":"listing","name":n,"articles":article_ids(&String::from_utf8_lossy(&b)).len()}));
                    save(&format!("listing-{n}.html"), &b);
                }
                sleep(Duration::from_secs(1)).await;
            }
            let mut done = 0;
            for id in ids {
                let r = article(&h, id, 3, true).await;
                log(json!({"exp":"probe_article","article":id,"result":format!("{r:?}")}));
                if matches!(r, Ok((2, _))) || r.is_err() {
                    // Candidate B on the same Article, for comparison.
                    for u in [format!("{SITE}/articles/{id}"), format!("{SITE}/viewer?articleId={id}&page=1")] {
                        match w.doc(&u, 60).await {
                            Ok((b, _)) if u.contains("viewer") => {
                                log(json!({"exp":"candidate_b_viewer","article":id,"slides":slides(&String::from_utf8_lossy(&b)).len()}))
                            }
                            Ok(_) => {}
                            Err(e) => log(json!({"exp":"candidate_b","article":id,"error":e.to_string()})),
                        }
                    }
                    done += 1;
                }
                if done == 2 { break; }
                sleep(Duration::from_secs(2)).await;
            }
        }
        "stability" => {
            let id = *a.articles.first().ok_or("stability needs --articles ID")?;
            let v = h.get(&format!("{SITE}/viewer?articleId={id}&page=1"), false).await?;
            let s = slides(&String::from_utf8_lossy(&v));
            save(&format!("stability-{id}-{}.json", now()), serde_json::to_string_pretty(&s)?.as_bytes());
            log(json!({"exp":"stability","article":id,"slides":s.len()}));
        }
        _ => {
            let (t, total) = (Instant::now(), if a.cmd == "warm" { 0 } else { a.minutes * 60 });
            let (mut docs, mut sl, mut fails, mut i) = (0, 0, 0, 0);
            // Sustain spreads 12 rounds over the period; warm does 2 quick rounds.
            let rounds = if total == 0 { 2 } else { 12 };
            let mut full = 0;
            while (full < rounds || t.elapsed().as_secs() < total) && i < ids.len() && fails < 4 {
                match article(&h, ids[i], 6, false).await {
                    Ok((d, s)) => {
                        docs += d;
                        sl += s;
                        full += (d == 2) as u64;
                        if d < 2 { i += 1; sleep(Duration::from_secs(2)).await; continue; }
                    }
                    Err(e) => { fails += 1; log(json!({"exp":a.cmd,"round_error":e.to_string()})); }
                }
                i += 1;
                log(json!({"exp":a.cmd,"mode":tag,"minutes":t.elapsed().as_secs()/60,"docs":docs,"slides":sl,"failed_rounds":fails}));
                sleep(Duration::from_secs(if total == 0 { 1 } else { (total / rounds).max(20) })).await;
            }
            log(json!({"exp":a.cmd,"mode":tag,"summary":true,"minutes":t.elapsed().as_secs_f32()/60.0,"docs":docs,"slides":sl,"failed_rounds":fails}));
        }
    }
    Ok(())
}

/// Loopback CONNECT proxy, so the proxied path can be exercised and proven without a third party.
async fn local_proxy() -> Res<String> {
    let l = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", l.local_addr()?);
    tokio::spawn(async move {
        while let Ok((mut c, _)) = l.accept().await {
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let (mut head, mut b) = (Vec::new(), [0u8; 1]);
                while !head.ends_with(b"\r\n\r\n") && head.len() < 16384 {
                    if c.read(&mut b).await.unwrap_or(0) == 0 { return; }
                    head.push(b[0]);
                }
                let head = String::from_utf8_lossy(&head).to_string();
                let mut it = head.split_whitespace();
                let (Some("CONNECT"), Some(dst)) = (it.next(), it.next()) else { return };
                let browser = head.contains("Chrome/");
                let up = TcpStream::connect(dst).await;
                if dst.contains("hentaipaw") {
                    log(json!({"proxy_connect":dst,"from_browser":browser,"tcp_ok":up.is_ok()}));
                }
                if let Ok(mut up) = up {
                    if c.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.is_ok() {
                        let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
                    }
                }
            });
        }
    });
    Ok(url)
}

fn main() {
    rustls::crypto::ring::default_provider().install_default().unwrap();
    std::fs::create_dir_all(out()).unwrap();
    let mut a = args();
    if a.cmd == "tls" {
        return tauri::async_runtime::block_on(tls()).unwrap();
    }
    if a.proxy.as_deref() == Some("local") {
        a.proxy = Some(tauri::async_runtime::block_on(local_proxy()).unwrap());
    }
    tauri::Builder::default()
        .setup(move |app| {
            let profile = out().join("profiles").join(if a.proxy.is_some() { "proxy" } else { "direct" });
            let net = match &a.proxy {
                Some(p) => format!("--proxy-server={p}"),
                None => "--no-proxy-server".into(),
            };
            let win = WebviewWindowBuilder::new(app, "verify", WebviewUrl::External("about:blank".parse().unwrap()))
                .title(format!("Spike verification ({net})"))
                .inner_size(1000.0, 800.0)
                .data_directory(profile)
                // One place builds the arguments; proxy_url is ignored by wry when these are set.
                .additional_browser_args(&format!("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection {net}"))
                .on_navigation(|u| u.scheme() == "about" || u.host_str() == Some(HOST) || u.host_str() == Some("challenges.cloudflare.com"))
                .build()?;
            let (tx, rx) = mpsc::unbounded_channel();
            observe(&win, tx)?;
            let app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let code = match work(a, Web { win, rx, ua: String::new() }).await {
                    Ok(()) => 0,
                    Err(e) => { log(json!({"fatal":e.to_string()})); 1 }
                };
                app.exit(code);
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .unwrap();
}
