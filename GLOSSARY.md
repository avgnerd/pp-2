# HentaiPaw Downloader

Desktop downloader that resolves works and collections from `hentaipaw.com` and saves lossless local copies while tracking download history.

## Language

**Article**:
An individual published work on `hentaipaw.com`, identified by a numeric `articleId` and consisting of descriptive metadata (title, artists, groups, parodies, characters, tags, language, category) and an ordered sequence of **Slides**.
_Avoid_: Gallery, manga, post, chapter, work

**Slide**:
A single ordered source image belonging to an **Article**.
_Avoid_: Page, picture, frame, image item

**Listing**:
A paginated collection view on `hentaipaw.com` (such as an artist, tag, parody, group, character, category, search query, or ranking view) that resolves into candidate **Articles** for selection rather than executing as a single **Download Job**.
_Avoid_: Feed, index, catalog, category page, batch job

**Download Job**:
A tracked unit of execution responsible for resolving and saving one **Article**, all of its **Slides**, and any enabled **Metadata Sidecars** according to the configured **Output Mode**.
_Avoid_: Task, queue item, transfer

**Completed History**:
The persistent record of **Articles** that have already finished downloading, preserved independently of the visible **Download Job** list or current file locations on disk so duplicates can still be recognized.
_Avoid_: Queue history, download log, cache

**Clearance Session**:
The shared browser identity and anti-bot clearance credentials (`User-Agent` and Cloudflare clearance cookies) used to authorize requests to `hentaipaw.com`.
_Avoid_: Login session, auth token, bypass profile

**Output Mode**:
The configured local deliverable shape produced when a **Download Job** completes: folder only, `.cbz` archive only, or both folder and `.cbz` archive.
_Avoid_: Export format, save type, target format

**Metadata Sidecar**:
Structured descriptive files (`ComicInfo.xml` and `info.json`) saved inside a completed **Article** folder or `.cbz` archive to preserve its metadata for offline readers.
_Avoid_: Manifest, tag file, side file
