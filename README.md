# fetch-photos

Fetch Photos：自製的 Sony ZV-E10 Wi-Fi 傳檔 App（Android），用來取代 Imaging Edge Mobile。

- `rust/fetch-photos`：Model-View-Update 核心（`core.rs` 的 `update(model, msg)`，下載佇列、重試、續傳都在這裡）、執行副作用的 `runtime.rs`，以及 PTP/IP 協定層（SSDP 找相機、PTP/IP 雙連線握手、Sony `SDIO_*` 指令、3 MB 分塊下載與續傳），附 `fetch-photos-cli` 桌面測試工具與模擬相機測試。
- `android/`：Kotlin + Jetpack Compose（Material 3，Android 12 以上跟著桌布配色）。用 `WifiNetworkSpecifier` 綁定相機的 Wi-Fi Direct，前景服務下載，斷線自動重連並從中斷處續傳，存到相簿 `DCIM/ZVE10`。

## 使用

1. 相機：MENU → 網路 → 智慧型手機連線 → 連線（或「傳送到智慧型手機」），畫面會顯示 SSID 與密碼。
2. App：按「掃描相機 QR Code」掃相機畫面（也可以手動填 SSID 與密碼），第一次會跳出系統確認框。
3. 點縮圖選取，按「下載」。

## 編譯

推到 `main` 後由 GitHub Actions 編出 APK，放在 Releases。需要的 secrets：`FETCH_PHOTOS_KEYSTORE_B64`、`FETCH_PHOTOS_KEYSTORE_PASSWORD`（沒有的話用臨時 debug 金鑰，之後更新時要先移除舊版）。

## 桌面測試

```
cd rust/fetch-photos
cargo run --bin fetch-photos-cli -- list 192.168.122.1
cargo run --bin fetch-photos-cli -- get 192.168.122.1 <handle> out.jpg
```

協定參考：[zv-e10-creators-app-patcher](https://github.com/peiyuanix/zv-e10-creators-app-patcher)（ZV-E10 韌體 2.03 的實測指令紀錄）。

## 版本

版本號走 SemVer，唯一來源是 `rust/fetch-photos/Cargo.toml` 的 `version`。Android 的 versionName 用同一個字串，versionCode 由它推算（major × 1,000,000 + minor × 1,000 + patch）。推上 main 時，如果 `v<版本>` 這個 Release 還不存在，CI 會發布 `fetch-photos-v<版本>.apk`；版本沒變就只編譯不發布。每版的變更寫在 `CHANGELOG.md`。

## 簽章

Android 只讓同一把金鑰簽的新版覆蓋舊版，所以 CI 需要固定的簽章金鑰。repo 是公開的，金鑰不放進 repo，改用 Actions secret，二選一：

- `FETCH_PHOTOS_SIGNING_SEED`：剛好 32 個隨機位元組的 base64（44 個字元），可用 `openssl rand -base64 32` 產生。CI 每次用 `rust/signing-key` 從它算出同一把 EC P-256 金鑰和同一張憑證，不需要另外保存 keystore。長度不對會讓編譯失敗。種子要保密，弄丟或改掉就得重新安裝一次。
- `FETCH_PHOTOS_KEYSTORE_B64`＋`FETCH_PHOTOS_KEYSTORE_PASSWORD`：自己用 keytool 產生的 keystore（base64）和密碼，別名 `fetch-photos`。

兩個都沒有時，CI 用一次性的金鑰，這種 APK 無法覆蓋安裝。
