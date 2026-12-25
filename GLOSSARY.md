# HentaiPaw Downloader

Desktop downloader that resolves works and collections from `hentaipaw.com` and saves lossless local copies while tracking download history.

## Language

**Article**:
An individual published work on `hentaipaw.com`, identified by a numeric `articleId` and consisting of descriptive metadata (title, artists, groups, parodies, characters, tags, language, category) and a **Slide Sequence**.
_Avoid_: Gallery, manga, post, chapter, work

**Slide**:
A single ordered source image belonging to an **Article**.
_Avoid_: Page, picture, frame, image item

**Slide Sequence**:
The ordered sequence of **Slides** resolved for an **Article** at a specific revision, used to verify completeness and detect remote content changes before resuming a **Download Job**.
_Avoid_: Slide manifest, page list, image index

**Listing**:
A paginated collection view on `hentaipaw.com` (such as an artist, tag, parody, group, character, category, search query, or ranking view) that resolves into **Listing Candidates** for selection rather than executing as a single **Download Job**.
_Avoid_: Feed, index, catalog, category page, batch job

**Listing Candidate**:
A summary reference to an **Article** discovered within a **Listing**, whose language may remain unknown until full **Article** metadata is resolved.
_Avoid_: Search hit, card item, preview item

**Download Job**:
A tracked unit of execution responsible for resolving and saving one **Article**, its entire **Slide Sequence**, and any enabled **Metadata Sidecars** according to the configured **Output Mode**.
_Avoid_: Task, queue item, transfer

**Completed History**:
The persistent record of **Articles** whose deliverables for the selected **Output Mode** have been verified and published, preserved independently of the visible **Download Job** list or whether the files remain at their last known disk location.
_Avoid_: Queue history, download log, cache

**Clearance Session**:
Time-limited anti-bot verification state bound to a specific local browser and network context for accessing `hentaipaw.com`.
_Avoid_: Login session, auth token, bypass profile

**Output Mode**:
The configured local deliverable shape produced when a **Download Job** completes: folder only, `.cbz` archive only, or both folder and `.cbz` archive.
_Avoid_: Export format, save type, target format

**Metadata Sidecar**:
Structured descriptive files (`ComicInfo.xml` and `info.json`) saved inside a completed **Article** folder or `.cbz` archive to preserve its metadata for offline readers.
_Avoid_: Manifest, tag file, side file
