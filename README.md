# fetch-photos

A Rust + Kotlin Android app that pulls photos from a Sony ZV-E10 over Wi-Fi, replacing Imaging Edge Mobile with resumable downloads, burst grouping, and Lightcraft edit tracking.

## Install

Requires Android 10+ (tested target: Google Pixel). Download `fetch-photos-vX.Y.Z.apk` from [Releases](https://github.com/bitternbites/fetch-photos/releases) and open it on the phone.

Releases signed with the fixed key (see [Signing](#signing)) install over each other. If Android reports "App not installed", the installed copy was signed with another key: uninstall it once, then install again.

## Usage

### 1. Connect the camera

On the camera: **MENU → Network → Smartphone Connect**, which shows a QR code with the camera's Wi-Fi Direct SSID and password.

In the app, tap **掃描相機 QR Code** (scan camera QR code) and point it at the camera screen. The app parses the `W01:S:…;P:…;C:…;M:…;` payload, joins `DIRECT-<id>:<model>`, and opens the PTP/IP session. Manual SSID and password entry (**用密碼連線**), or **用目前的 Wi-Fi** (use current Wi-Fi), also work.

### 2. Browse and download

The file list loads page by page: only object handles are fetched up front; file details and thumbnails load for the part of the grid on screen.

Tap thumbnails to select, then **下載** (download). Files land in the gallery under `DCIM/ZVE10`.

| Badge | Meaning |
| --- | --- |
| 排隊中 | Queued or downloading |
| 已存 | Already saved to the gallery |
| 已修圖 | A Lightcraft export of this photo is in the gallery |

Downloads run in a foreground service. A dropped link reconnects and resumes from the last chunk (up to 8 attempts); a file the camera refuses fails at once with the camera's response code in the status and log.

### 3. Group bursts

The grid stays one continuous grid: a group takes a single cell, its newest photo with a **+N** badge. Tap the cell to open the group, where **選這組** (select group) selects all of it; Back returns to the grid. Time decides the groups first, thumbnails second:

1. Shots within the burst gap are one group.
2. Inside a burst, a large thumbnail difference starts a new group (the scene changed).
3. After a pause of up to 30 s, a shot with a similar thumbnail joins the previous group.
4. The ARW and JPG of one shot always stay together.

Similarity is a 64-bit dHash of the camera's thumbnail, compared by Hamming distance. Settings live under **分組** (grouping):

| Setting | Default | Description |
| --- | --- | --- |
| Grouping | on | Turn grouping off to show a flat grid |
| Burst gap | 2.0 s | 0.5–10 s; shots this close are one burst |
| Scene change | Normal | Loose (≤ 16 bits), Normal (≤ 11 bits), Strict (≤ 7 bits) |

### 4. Lightcraft edits

With photo access granted, the app reads gallery images saved by [Lightcraft](https://f-droid.org/packages/io.github.artcraftandroid.lightcraft/) and matches them to camera files by EXIF capture time and camera model, falling back to the file name stem. Exports made with metadata turned off, or edits never exported, cannot be matched.

### 5. Logs

**記錄** (log) shows the app's recent log, each line starting with its level (`ERROR`, `WARN`, `INFO` or `DEBUG`); **複製記錄** (copy log) copies it to the clipboard. The first line names the app version.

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
| Android `versionName` | `X.Y.Z` |
| Android `versionCode` | `10,000 + X × 1,000,000 + Y × 1,000 + Z` (the 10,000 keeps 0.1.0 above earlier test builds) |
| Release tag | `vX.Y.Z` |
| APK | `fetch-photos-vX.Y.Z.apk` |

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
- **Model-View-Update**: `core::update(&mut Model, Msg) -> Vec<Cmd>` is pure and owns the download queue, retries, resume, paging, grouping, and edit matching. `runtime.rs` executes `Cmd`s on a camera thread and timers, one camera operation in flight at a time.
- **Protocol layer**:
  - Discovery: Wi-Fi Direct, SSDP, then `dd.xml`.
  - PTP/IP on TCP 15740: command and event channels, probe keepalive.
  - Session: `GetDeviceInfo` → `SDIO_OpenSession` → `SDIO_Connect` 1, 2 → `SDIO_GetExtDeviceInfo` → `SDIO_Connect` 3 → `SDIO_SetContentsTransferMode` → `GetStorageIDs`.
  - Reads: `SDIO_GetPartialLargeObject` in 3 MB chunks, falling back to `GetPartialObject`, then `GetObject`.
  - Packets and datasets are declared with [deku](https://crates.io/crates/deku).

## Acknowledgements

Protocol facts (operation codes, field offsets, message order) come from this project. The Rust code is new.

- [zv-e10-creators-app-patcher](https://github.com/peiyuanix/zv-e10-creators-app-patcher) (MIT): ZV-E10 firmware 2.03 traces of Sony's PTP/IP smartphone transfer.

## Disclaimer

fetch-photos is an independent project. It is not affiliated with, endorsed by, or supported by Sony Group Corporation. Sony, ZV-E10, Imaging Edge and other product names are trademarks of their respective owners and are used only to describe compatibility.

The camera protocol is undocumented and was learned from public research. A firmware update can break it at any time. Use the app at your own risk: no warranty is given for lost or damaged photos or harm to your devices.

## Roadmap

- Tune grouping thresholds on real bird bursts.
- Pick the sharpest frame of each group.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
