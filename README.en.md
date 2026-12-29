<div align="center">
  <img src="assets/banner.svg" alt="GNUSync — Real-Time Google Drive Sync for Linux" width="100%" />

  <br/><br/>

  [![Español](https://img.shields.io/badge/🇪🇸_Español-Leer_en_Español-1e293b?style=for-the-badge)](README.md)
  [![English](https://img.shields.io/badge/🇬🇧_English-Active-0d9488?style=for-the-badge)](README.en.md)
  [![Download Linux](https://img.shields.io/badge/📦_Download_.AppImage-16a34a?style=for-the-badge)](https://github.com/avaloslucas/gnusync/releases/latest)

  <br/>
  <a href="https://github.com/avaloslucas/gnusync/releases/latest"><img src="https://img.shields.io/github/v/release/avaloslucas/gnusync?style=flat-square&color=0d9488&label=release" alt="Release" /></a>
  <img src="https://img.shields.io/badge/UI-Spanish_&_English-334155?style=flat-square" alt="ES/EN" />
  <img src="https://img.shields.io/badge/Privacy-100%25_Local-0f766e?style=flat-square" alt="100% Local" />
</div>

---

# GNUSync (v0.2.6)

**Real-time, iCloud-style Google Drive sync for Linux.** Distributed as a single self-contained `.AppImage`, fully bilingual (**English & Spanish**), with zero middleman servers and zero telemetry.

## ✨ What's New in v0.2.6

- **Renewed, instantly cancellable Google Drive OAuth flow (`rclone/auth.rs`, `lib.rs`, `OnboardingView.tsx`, `OAuthCredentialsModal.tsx`):** cancel an in-progress browser login anytime from onboarding or the OAuth credentials modal, view live browser waiting controls with **"Open again"** and **"Copy link"**, and automatically refocus the main window once authorization finishes.
- **Faster startup and streamlined settings UI (`lib.rs`, `SettingsView.tsx`, `Sidebar.tsx`):** deferred background `gcloud` detection so startup never blocks on Python, updated ~60-second guide for personal Google Cloud credentials, and cleaner distinction between standard session and custom API mode.
- **Cleaner, privacy-hardened release builds (`scripts/build-appimage.sh`, `rclone/mod.rs`, `system/instance.rs`):** added `--remap-path-prefix` compiler flags and gated `CARGO_MANIFEST_DIR` fallbacks behind debug/test builds so release `.AppImage` binaries never embed local build paths.

## Why GNUSync?

- **Continuous two-way sync:** edit a local file and it syncs automatically to Google Drive (and vice versa).
- **Deletion safety shield:** protects your files against accidental mass deletions and provides clear conflict resolution.
- **Native Linux desktop integration:** system tray icon, native notifications, and instant switching between **English and Spanish**.
- **Complete privacy:** your OAuth credentials and tokens stay strictly on your machine (GNOME Keyring); GNUSync talks directly from your PC to your Google Drive account.

## Quick Start (Linux)

1. Download `GNUSync_0.2.6_amd64.AppImage` from **[Latest Release (v0.2.6)](https://github.com/avaloslucas/gnusync/releases/latest)**.
2. Make it executable and launch it:
   ```bash
   chmod +x GNUSync_0.2.6_amd64.AppImage
   ./GNUSync_0.2.6_amd64.AppImage
   ```
3. Integrate it into your application menu directly from the app (or via **[appimage-setup](https://github.com/avaloslucas/appimage-setup/blob/main/README.en.md)**) with automatic **SHA-256** verified updates.

<details>
<summary><b>🛠️ Build from source (developers)</b></summary>

Built with **Rust + Tauri v2**, **React + TypeScript + Tailwind CSS**, and the official **rclone** sidecar (bundled with `libfuse3` runtime).

```bash
# 1. Install JS/TS dependencies
npm install

# 2. Download and SHA256-verify the official rclone sidecar
npm run fetch-rclone

# 3. Run in development mode
npm run tauri dev

# 4. Build the final .AppImage in dist-appimage/
npm run build:appimage
```

</details>

## ❤️ Support the Project

If GNUSync saves you time on Linux and you'd like to support ongoing development, you can make a voluntary contribution:

[![Support via PayPal](https://img.shields.io/badge/Support_via_PayPal-00457C?style=for-the-badge&logo=paypal&logoColor=white)](https://paypal.me/lavalos84)

## License

© 2026 Dr. Lucas Serafín Ávalos. **All rights reserved.** See [LICENSE](LICENSE) for details.
