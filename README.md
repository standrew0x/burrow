# Burrow

A local-first visual reference manager for Windows. Capture, organize, and
search design references without leaving the desktop.

## Capture and browse references

In a board, drop files or paste a link to save directly to that board. **Add link**
lets you choose another board or **Library only**. When some links fail, edit
and retry them in the same dialog. Existing references can belong to multiple
boards without creating a second library copy.

Use **Filters** to combine source and media type. The sort button shows the
active field and direction. **Search all references** expands a board search
while keeping its query. Press the arrow keys to move between gallery items,
**Space** or **Enter** to view, and **Ctrl + Space** to select the current item.
Choose **Add to board** in the selection bar to search for a destination.
Open **Reference details** for the full name, file information, colours and note.

## Getting started

New libraries open with a short, skippable welcome. The guide helps you save
a reference, add it to a named board, and open it in the viewer. Use your own
files or links, or choose **Try examples** for three small bundled images.
Examples become ordinary references that you can keep or delete.

X and Openboard connections are optional. Short, dismissible tips introduce
selection, search, viewing and video tools when you use them. Progress and
dismissals are saved locally with the library. Skip at any point, or replay
from **Help → Getting started**. Existing libraries keep their normal startup.
**Help → Keyboard shortcuts** lists every shortcut.

## Behance projects (desktop 0.13.0)

Paste a Behance project link, such as `https://www.behance.net/gallery/123/Title`,
to save everything in it. Burrow opens the project in its own window, reads the
list of media, closes the window and saves each item as its own reference. The
window is an ordinary browser window: if Behance asks for a sign-in, as it does
for mature projects, sign in there and Burrow continues.

Pictures are saved at full size. Vimeo and YouTube embeds are saved as links,
the same as pasting those links yourself. Blank spacer images are left out.
Videos uploaded directly to Behance and other embeds, such as 3D viewers, cannot
be saved yet and are listed as failures. Pasting a project again adds only what
is missing.

## Arrange your boards

Drag a board up or down in the sidebar to change its place. Right-click a board,
or point at it and click **...**, to rename it, move it one place, or delete it.
With the keyboard, press **Alt + Up** or **Alt + Down** on a board. Deleting a
board keeps its references in the library.

## Copy links to share

Copy the original links of your references, one per line, ready to paste into a
message:

- a whole board: the board's **...** menu, then **Copy all links**. With a search
  or filter on, it copies the links of what is shown.
- some references: select them, then **Copy links**.
- one reference: open it, then **Copy link** beside its source.

Downloading a reference keeps its link. Files added from this computer have no
link, and Burrow says how many were left out. References from one Behance project
share a single link. To share files that have no link, send them to Openboard and
share the board from there.

## Browse Burrow inside Openboard — desktop 0.16.0

With Openboard 1.15.0 or newer, press **Burrow** in Openboard's side panel to search this library and drag references onto a board. Right-click a card that came from Burrow and choose **Show in Burrow** to open it here. If the apps are already connected, there is no new code: open Burrow once while Openboard is open. Browsing also works while Burrow is closed.

Openboard opens this library read-only. It reads reference names, notes, sources, boards, thumbnails and the media you add to a board. It never opens the X session or changes anything here. Disconnecting in either app ends its access.

Starting Burrow again now brings the open window forward instead of opening a second one on the same library.

## Desktop 0.10.1

X connection and bookmark sync support both the older Webpack client and X's newer ESM/Relay web app. Query IDs are discovered from public client modules at runtime; saved post dates, media qualities, bookmark order and folder paging are preserved. Existing saved X sessions continue to work when valid.

## Vimeo and Openboard — desktop 0.10.0

Paste a public or accessible unlisted Vimeo video link into **Add link**. Burrow stores a preview first. Open it to stream without downloading, choose an available quality, take a video-frame snapshot, or save a virtual clip. Download saves an MP4 with its audio in the background. Private, password-protected and domain-restricted videos may require opening their source; Vimeo account/library sync is not part of this feature.

To send references to Openboard on this Windows PC, use Openboard 1.6.0 or newer. In Openboard, open **Tools & settings** and choose **Connect Burrow → Generate connection code**, then paste the code into **Openboard** in Burrow's sidebar. Select up to 100 references and choose **Send to Openboard**, or choose **Openboard** in the expanded viewer. Pick the destination board and send. The apps remain usable while the transfer runs.

Local files are linked in place unless **Keep independent copies of local files** is selected. Independent copies survive removal of the Burrow original. Online references remain source links, and virtual clip ranges travel with them. Openboard's Vimeo player follows the range when Vimeo allows the embed; X and Instagram embeds may show the full post, with the intended range in the caption. No original files are moved or deleted. Retries do not add the same reference to the same board again.

Pairing uses a revocable local connection, saved with Windows user encryption. Through it Burrow can list Openboard's boards, add references, and say where this library is; it cannot read, change or delete cards. No Openboard owner key or browser login is copied. Disconnect from either app when desired.

Adaptive playback uses [hls.js](https://github.com/video-dev/hls.js), distributed under Apache 2.0. Its license is included at `licenses/hls.js-LICENSE.txt` in the Windows resources.

---

## Prerequisites

| Tool | Install |
| --- | --- |
| git | — |
| Node 22+ | — |
| Rust / cargo | `winget install Rustlang.Rustup` |
| MSVC Build Tools + Windows SDK | `winget install Microsoft.VisualStudio.2022.BuildTools` with the VCTools workload |
| WebView2 runtime | ships with Windows 11 |
| GitHub CLI (`gh`), optional | `winget install GitHub.cli` |

Rust's `x86_64-pc-windows-msvc` target cannot link without the MSVC toolchain
and Windows SDK. The `x86_64-pc-windows-gnu` toolchain is **not** a workaround
here — Tauri's WebView2 and `windows-rs` dependencies expect MSVC.

## Scaffolding the app

Already done, but for reference — `create-tauri-app` takes `--force` to write
into a non-empty directory, which is how it was layered on top of this repo:

```bash
npm create tauri-app@latest burrow -- --force -m npm -t react-ts --identifier co.burrow.app --tauri-version 2 -y
```

Run from the *parent* directory, with `burrow` as the project name. There is no
`--manifest-path` flag. Because `--force` will overwrite a root `.gitignore` and
`README.md` from its own template, commit before running it and diff after.

## Development

```bash
npm install
powershell -File scripts/fetch-ffmpeg.ps1
powershell -File scripts/fetch-yt-dlp.ps1
npm run tauri dev
```

Confirm the ignore rules hold before any commit:

```bash
git status --short
```

`target/`, `node_modules/`, and `models/` must not appear.

### Browsing the library

Use the sidebar to switch between the library and your boards. The toolbar
has gallery and list views, source filters, and sorting. Search within the
current view by name, note, source, or hex colour; press **Ctrl + K** to
focus search. **Ctrl-click** toggles a reference and **Shift-click** selects
a range in the visible order. Use the selection bar to add items to a board.

Choose **Add files**, drop files or folders into the app, or use **Add link**
to paste one or more URLs. The sidebar's **X bookmarks** area manages the X
connection and sync settings. Choose **Linked previews** for thumbnails
and streaming, or **Downloaded originals** for offline files.

In the expanded viewer, use the arrow buttons or keys to browse references.
Use **W** and **E** to step a video by a frame. **Clip** opens the trim editor;
**Start** and **End** set the exact boundaries, and **Back to viewer** closes
the editor. Linked videos save virtual clips; downloaded videos render MP4s.

### Instagram videos

Paste a public Instagram Reel or video-post URL into **Add link**. Burrow
saves its caption and thumbnail as a linked video: play it immediately in the
expanded viewer, add it to boards, or choose **Download** for an offline copy.
The video is not downloaded during import. Share-link tracking parameters are
removed, and expired Instagram media URLs are refreshed when needed.

This is public-link support, not account or saved-post sync. Private posts,
Stories and videos Instagram requires a login to access are not supported.
For carousel posts Burrow uses the first playable video. The Windows installer
includes a version-pinned, hash-verified yt-dlp metadata helper and its license
notices; it runs hidden in a background worker without reading browser cookies,
user configuration or plugins. Developers fetch it with the command above.

### Video screenshots

Snapshots taken with **Shift + S** are automatically available in
`%LOCALAPPDATA%\co.burrow.app\Screenshots`, named
`Video name - HH-MM-SS.mmm.png`. The timestamp is the video playhead position,
not the time of day. The same applies to downloaded and streamed videos.
Open the folder from **Files → Screenshots** in the sidebar.
Existing Burrow snapshots are organized on startup; other imported PNGs and
VLC captures are left alone. Names that collide get a numeric suffix instead
of overwriting files. The internal originals and all board references stay
intact; on NTFS, readable files are hard links rather than duplicate storage.

## Repository decisions

**`Cargo.lock` is committed.** This is a shipping application, not a library.
Committing the lockfile is what makes a CI build byte-reproducible, and it is
the cache key for `Swatinem/rust-cache`.

**Model weights are never committed.** SigLIP encoders are 100–350MB each and
git retains every revision permanently. They are published once as GitHub
Release assets, pinned by SHA-256 in `scripts/models.lock.json`, and fetched by
`scripts/fetch-models.ps1` at build time. Git LFS is not an alternative — the
free tier is 1 GiB storage and 1 GiB/month bandwidth, which a few CI runs
exhaust.

**Dev libraries live outside the repo.** This app's whole job is accumulating
images. Point dev builds at `%LOCALAPPDATA%\co.burrow.app` — the same path
shipping builds use.

That path is named for the **bundle identifier, not the product name**, and it
must stay that way. NSIS per-user installs go to `$LOCALAPPDATA\<ProductName>`,
so a library at `%LOCALAPPDATA%\Burrow` *is* the install directory — and NSIS
clears `$INSTDIR` when installing over an existing version, taking `burrow.db`
with it. `library_root_cannot_collide_with_the_installer` in `store.rs` guards
this. `fixtures/`, `dev-library/`, and `blobs/` are ignored as a
backstop, but the habit matters more than the safety net.

**CI runs on tags, not pushes.** Free-tier private repos get 2,000 CI
minutes/month and Windows runners bill at **2x**, so the real budget is ~1,000
Windows minutes. A cold Rust/Tauri build burns 10–20. Day-to-day checks run
locally through `.githooks/pre-push`; `ci.yml` only fires on pull requests.

Enable the hook once per clone:

```bash
git config core.hooksPath .githooks
```

## Releasing

```bash
git tag v0.1.0 && git push origin v0.1.0
```

`release.yml` builds on `windows-latest`, fetches models, bundles NSIS + MSI,
and opens a **draft** GitHub Release. Smoke-test the installer, then publish.

Both bundle targets are confirmed to build locally:
`Burrow_0.1.0_x64-setup.exe` (3.5 MB) and `Burrow_0.1.0_x64_en-US.msi` (5 MB).

### Before the first real release

1. **Auto-updates are off,** deliberately. There is no updater plugin and
   `createUpdaterArtifacts` is unset, so no `.sig` files are produced and
   `includeUpdaterJson` stays commented out in the workflow — asking for an
   updater manifest without those makes `tauri-action` hunt for signatures that
   never existed. Turning updates on means doing all four steps listed in
   `release.yml`; any one alone is a no-op or a failed release.

2. **Code signing.** Unsigned installers hit a SmartScreen wall that kills
   conversion. Since 2023 OV certs require an HSM, so realistically that means
   Azure Trusted Signing (~$10/mo) or a token-based cert (~$250–400/yr). The
   wiring is stubbed with instructions in `.github/workflows/release.yml`.

   Sign via Tauri's `bundle.windows.signCommand`, not as a post-build step —
   the `.exe` has to be signed *before* it is embedded in the installer, and
   the updater signature computed over the final installer bytes. Post-hoc
   signing invalidates the updater manifest.

## Layout

```
src-tauri/src/store.rs          content-addressed blob store
src-tauri/src/db.rs             schema + user_version migrations
src-tauri/src/image_ops.rs      decode, thumbnail, palette sampling
src-tauri/src/color.rs          OkLab conversion + k-means palette
src-tauri/src/ingest.rs         four-phase import, list, colour search
src-tauri/src/commands.rs       Tauri command surface
src-tauri/examples/ingest.rs    dev tool: import without the UI
.github/workflows/release.yml   tag-triggered build, sign, publish
.github/workflows/ci.yml        fmt + clippy + test on PRs
.githooks/pre-push              local gate, saves CI minutes
scripts/models.lock.json        pinned ONNX weights (url + sha256)
scripts/fetch-models.ps1        hash-verified downloader
```

## Ingest pipeline

Import runs in four phases so the expensive work parallelises while SQLite
writes stay serial:

1. hash every candidate in parallel — read + blake3
2. one query drops digests already held, and digests repeated within the batch
3. decode / thumbnail / palette the survivors in parallel, writing blobs
4. one transaction inserts the rows

Phase 3 re-reads each file rather than carrying phase 1's bytes forward. A drop
of 500 photos is several GB; holding all of it to save a re-read the page cache
will serve is the wrong trade. Phase 3 is chunked at 16 files because a decoded
48MP image is ~190MB as RGBA8 and an unbounded fan-out can exhaust RAM.

Blobs are written *before* the DB row. A crash between the two leaves an
orphaned blob — wasted disk, reclaimable by a GC pass — rather than a row
pointing at a file that was never written, which would render as a permanently
broken tile.

Measured on 161 real photos (up to 70MP, 1.4GB total): 44s cold, 0.9s to
re-scan as duplicates, 6MB of thumbnails.

### Why OkLab

Clustering happens in OkLab, not sRGB. sRGB distance does not track perceived
difference — two greens a fixed distance apart look far closer than two blues
the same distance apart — so k-means in sRGB produces clusters that disagree
with what a designer would call "the same colour". k-means seeding is a
deterministic xorshift so a re-index cannot silently change stored swatches and
invalidate saved colour searches.

### Trying it

```bash
cargo run --release --example ingest -- C:\Temp\burrow-lib C:\some\image\folder
```
