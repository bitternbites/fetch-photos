# fetch-photos

A Rust + Kotlin Android app that pulls photos from a Sony ZV-E10 over Wi-Fi and prints them on a Canon SELPHY QX20, replacing Imaging Edge Mobile with resumable downloads, burst grouping, and Lightcraft edit tracking.

## Install

Requires Android 10+ (tested target: Google Pixel). Download `fetch-photos-vX.Y.Z.apk` from [Releases](https://github.com/bitternbites/fetch-photos/releases) and open it on the phone.

Releases signed with the fixed key (see [Signing](#signing)) install over each other. If Android reports "App not installed", the installed copy was signed with another key: uninstall it once, then install again.

## Usage

The app speaks English or Traditional Chinese. It follows the phone's language, and Android's per-app language setting (**Settings → Apps → Fetch Photos → Language**) can switch it on its own. Button names below are the English ones.

### 1. Connect the camera

On the camera: **MENU → Network → Smartphone Connect**, which shows a QR code with the camera's Wi-Fi Direct SSID and password.

In the app, tap **Scan camera QR code** and point it at the camera screen. The app parses the `W01:S:…;P:…;C:…;M:…;` payload, joins `DIRECT-<id>:<model>`, and opens the PTP/IP session. Typing the SSID and password (**Connect with password**), or **Use current Wi-Fi**, also work.

### 2. Browse and download

The file list loads page by page: only object handles are fetched up front; file details and thumbnails load for the part of the grid on screen.

As in Google Photos, a tap opens a photo large and a long press selects:

- **Tap** a photo to see it full screen. The thumbnail shows at once while the full JPEG comes from the camera into a cache that keeps only that one file, nothing is added to the gallery. Swipe for the next photo, pinch or double-tap to zoom. RAW files show their thumbnail only. **Download** and **Hide** work from there too.
- **Long-press** a photo and drag across the grid to select many: every cell between the first and the one under your finger is selected (a group cell selects its whole group), dragging back unselects, and the grid scrolls near the top and bottom edges. While anything is selected, a tap adds or removes a photo.

Then tap **Download**. Files land in the gallery under `DCIM/ZVE10`. The grid shows thumbnails only, without file names.

| Badge | Meaning |
| --- | --- |
| Queued | Queued or downloading |
| Saved | Already saved to the gallery |
| Edited | A Lightcraft export of this photo is in the gallery |
| Hidden | Hidden, to be deleted on the camera |
| Can't delete | The camera refused to delete this file |

Downloads run in a foreground service. A dropped link reconnects and resumes from the last chunk (up to 8 attempts); a file the camera refuses fails at once with the camera's response code in the status and log.

### 3. Delete from the camera

The ZV-E10 does not let a phone delete, so the app marks what to delete instead. Select photos and tap **Hide**: they leave the grid and their groups' **+N** counts. **Hidden (N)** lists them as runs of file numbers in camera order, such as `DSC01234 to DSC01240 (7)`, to tick in the camera's **Delete → Multiple Images** screen, and can show them in the grid again. The list is kept by file name and size in `hidden.txt`. After the next connection has read the details of every file on the camera, hidden files that are gone leave the list. Nothing is dropped when the listing stops early, or when none of the saved or hidden files is on the card, which likely means another card is in.

On a camera that allows deleting, **Delete from camera** removes them from the camera's card with PTP `DeleteObject`, after a confirmation that names the number of files, warns how many are not downloaded yet, and offers to delete the RAW and JPEG of each shot together. The app sends deletes only if the camera lists `DeleteObject` in this session (the log line that starts `Camera reads by` ends with `deletes true` or `deletes false`); a camera that answers "not supported" or "access denied" is not asked again, and a refused file is marked **Can't delete**.

On a real ZV-E10 (first generation) in smartphone mode, the camera does not offer `DeleteObject`, so the button stays off and the app says so (tested 2026-12-25). Delete those photos on the camera itself.

### 4. Group bursts

The grid stays one continuous grid: a group takes a single cell, its newest photo with a **+N** badge. Tap the cell to open the group, where **Select group** selects all of it; Back returns to the grid. Time decides the groups first, thumbnails second:

1. Shots within the burst gap are one group.
2. Inside a burst, a large thumbnail difference starts a new group (the scene changed).
3. After a pause of up to 30 s, a shot with a similar thumbnail joins the previous group.
4. The ARW and JPG of one shot always stay together.

Similarity is a 64-bit dHash of the camera's thumbnail, compared by Hamming distance. Settings live under **Groups**:

| Setting | Default | Description |
| --- | --- | --- |
| Grouping | on | Turn grouping off to show a flat grid |
| Burst gap | 2.0 s | 0.5–10 s; shots this close are one burst |
| Scene change | Normal | Loose (≤ 16 bits), Normal (≤ 11 bits), Strict (≤ 7 bits) |

### 5. Lightcraft edits

With photo access granted, the app reads gallery images saved by [Lightcraft](https://f-droid.org/packages/io.github.artcraftandroid.lightcraft/) and matches them to camera files by EXIF capture time and camera model, falling back to the file name stem. Exports made with metadata turned off, or edits never exported, cannot be matched.

### 6. Print on a SELPHY QX20

**Print** prints photos straight to a Canon SELPHY QX20 over its own Wi-Fi, without SELPHY Photo Layout.

1. Turn the printer on. It opens its own network, `QX20-xxxx`; the password is on the label inside the ink cassette door.
2. Tap **Print**, enter that SSID and password once, then **Pick photos to preview**. The system photo picker shows downloaded photos and Lightcraft exports alike.
3. The preview shows each photo exactly as it will print, at the paper's proportions. **Whole photo** (the default) keeps the photo's own 3:2 and fills the rest with white; **Fill and crop** covers the paper edge to edge, and dragging the preview moves the crop. **Apply to all** applies the choice to every photo.
4. **Print** ends the camera session, joins the printer's Wi-Fi, and prints the photos one by one. Take each sheet out when it is done: the next print waits for it.

| Paper | Printer code | Prepared JPEG |
| --- | --- | --- |
| Card (54 × 85 mm sticker) | 18 | 644 × 826, portrait; landscape photos are turned; a 3:2 photo prints 551 × 826 |
| Square (72 × 85 mm sticker) | 17 | 848 × 826; a 3:2 photo prints 848 × 565 |

Photos are turned upright from EXIF and printed borderless and glossy; the printer trims a sliver past each edge. Square paper has printed on a real QX20; card paper has only been tested against the fake printer so far. An ARW prints from its largest embedded JPEG preview. A printer that does not answer is retried twice; a printer error stops the batch, since the printer then needs a power cycle. Printing is refused while a download is running.

### 7. Logs

**Log** shows the app's recent log, each line starting with its level (`ERROR`, `WARN`, `INFO` or `DEBUG`); **Copy log** copies it to the clipboard. The first line names the app version. The log is in English in both languages.

## Desktop CLI

`fetch-photos-cli` talks to the camera from a laptop joined to its Wi-Fi:

```bash
cd rust/fetch-photos
cargo run --bin fetch-photos-cli -- discover
cargo run --bin fetch-photos-cli -- list 192.168.122.1
cargo run --bin fetch-photos-cli -- get 192.168.122.1 <handle> out.arw
cargo run --bin fetch-photos-cli -- thumb 192.168.122.1 <handle> thumb.jpg
```

`get` appends to an existing output file, so rerunning it resumes.

## Build

Pushing to `main` runs GitHub Actions: Rust tests against a mock camera, `cargo ndk` for `arm64-v8a` and `armeabi-v7a`, then `./gradlew assembleRelease`.

```bash
cd rust/fetch-photos
cargo test
```

### Versioning

Versions follow [SemVer](https://semver.org/). The only source is `version` in `rust/fetch-photos/Cargo.toml`:

| Output | Value |
| --- | --- |
| Android `versionName` | `X.Y.Z` or `X.Y.Z-rc.N` |
| Android `versionCode` | `X × 1,000,000 + Y × 10,000 + Z × 100 + N`, where `N` is the release candidate number (1 to 98) and 99 for the release itself |
| Release tag | `vX.Y.Z` or `vX.Y.Z-rc.N` |
| APK | `fetch-photos-vX.Y.Z.apk` or `fetch-photos-vX.Y.Z-rc.N.apk` |

For example, 0.2.0-rc.1 is 20,001, 0.2.0-rc.2 is 20,002 and 0.2.0 is 20,099, so a release installs over any of its release candidates. Minor and patch go up to 99. A release candidate is published as a GitHub pre-release.

The published 0.1.0 APK has versionCode 11,000 from an earlier scheme, and 0.2.0 (20,099) is the first version above it. Builds of 0.1.0 made since then have 10,099 and do not install over it.

Every push builds and tests the APK and keeps it as a workflow artifact. A release is published only by running the workflow by hand with **publish** set, and only if that version's tag does not exist yet; its notes come from the matching section of `CHANGELOG.md`.

### Signing

Android only installs an update signed with the same key. The repository is public, so the key lives in Actions secrets, one of:

| Secret | Description |
| --- | --- |
| `FETCH_PHOTOS_SIGNING_SEED` | Exactly 32 random bytes as base64 (44 characters). `rust/signing-key` reads it into a fixed-size `SigningSeed([u8; 32])` and derives the same EC P-256 key and a byte-identical certificate on every run, so no keystore is stored anywhere. Any other length fails the build |
| `FETCH_PHOTOS_KEYSTORE_B64` + `FETCH_PHOTOS_KEYSTORE_PASSWORD` | Your own keystore (base64) and password, alias `fetch-photos` |

Generate the seed locally and paste it straight into **Settings → Secrets and variables → Actions → New repository secret**:

```bash
openssl rand -base64 32
```

Keep a copy somewhere private: a lost or changed seed means one more uninstall. To check a seed and see the certificate fingerprint:

```bash
FETCH_PHOTOS_SIGNING_SEED='…' cargo run --manifest-path rust/signing-key/Cargo.toml -- key.pem cert.pem
```

Without either, CI signs with a throwaway key and the APK will not install over another build.

## Architecture

- **Rust core, Kotlin shell**: All transfer logic is in `rust/fetch-photos`; the Android app (Jetpack Compose, Material 3 with dynamic color) only draws the view and makes system calls (Wi-Fi, gallery, notifications) over JNI.
- **Model-View-Update**: `core::update(&mut Model, Msg) -> Vec<Cmd>` is pure and owns the download queue, retries, resume, paging, grouping, the hidden list, the large view and edit matching.
- **Languages**: the core sends messages as a key and its arguments (`text.rs`), never as sentences. The app looks each key up as a `core_` string in `res/values` (English) or `res/values-b+zh+Hant` (Traditional Chinese). A test checks that every key the core sends has words in both. `runtime.rs` executes `Cmd`s on a camera thread and timers, one camera operation in flight at a time.
- **Protocol layer**:
  - Discovery: Wi-Fi Direct, SSDP, then `dd.xml`.
  - PTP/IP on TCP 15740: command and event channels, probe keepalive.
  - Session: `GetDeviceInfo` → `SDIO_OpenSession` → `SDIO_Connect` 1, 2 → `SDIO_GetExtDeviceInfo` → `SDIO_Connect` 3 → `SDIO_SetContentsTransferMode` → `GetStorageIDs`.
  - Reads: `SDIO_GetPartialLargeObject` in 3 MB chunks, falling back to `GetPartialObject`, then `GetObject`.
  - Packets and datasets are declared with [deku](https://crates.io/crates/deku).
- **Printing**: `selphy.rs` speaks CPNP to the QX20 (UDP 8609 for discovery, status and opening a job, then TCP while the printer requests the image in slices); `print_image.rs` prepares the JPEG. Prints run on their own thread, so a minute-long print never blocks the camera thread.

## Acknowledgements

Protocol facts (operation codes, field offsets, message order) come from these projects. The Rust code is new; the print job flow follows selphy-qx20's public-domain client, and no code was taken from the GPL project.

- [zv-e10-creators-app-patcher](https://github.com/peiyuanix/zv-e10-creators-app-patcher) (MIT): ZV-E10 firmware 2.03 traces of Sony's PTP/IP smartphone transfer.
- [selphy-qx20](https://github.com/Crocmagnon/selphy-qx20) (Unlicense): CPNP notes and the QX20-specific job layout.
- [selphy_go](https://github.com/tbleher/selphy_go) by Wilmer van der Gaast (GPL): the original CPNP protocol research, used here only through the notes above.
- [SELPHY FTP Print Server](https://github.com/hgjazhgj/SELPHY_FTP_Print_Server): print sizes and behaviour notes for the QX20.

## Disclaimer

fetch-photos is an independent project. It is not affiliated with, endorsed by, or supported by Sony Group Corporation or Canon Inc. Sony, ZV-E10, Imaging Edge, Canon, SELPHY and other product names are trademarks of their respective owners and are used only to describe compatibility.

The camera and printer protocols are undocumented and were learned from public research. A firmware update can break them at any time. Use the app at your own risk: no warranty is given for lost or damaged photos, wasted paper or ink, or harm to your devices.

## Roadmap

- Tune grouping thresholds on real bird bursts.
- Pick the sharpest frame of each group.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
