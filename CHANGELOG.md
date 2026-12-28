# Changelog

All notable changes to this project are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Video on web pages:** Pages play MP4 (H.264) and WebM (VP9) video, also inside embedded frames and on pages without scripts. Each video is decoded in its own sandboxed process, and long files load in parts. Autoplay, looping, seeking, posters, playback events, and error reports follow the web standard. Videos play without sound for now, and streams that a page assembles through `MediaSource` show no picture. Videos outside the visible area keep their time and events, and use no decoding or drawing time.
- **Faster drawing:** Blur filters, inline SVG shapes, and text in large web fonts take much less processor time, with the same pixels.

### Changed

- **Pages fit the window:** Pages are laid out at the real size of the window and follow each resize, including embedded frames, media queries, and `resize` events. Without a window on screen, `browser.windows.resize` also sets the page size.

### Fixed

- **Responsive window during slow pages:** The window opens at once and stays usable while a page loads or runs a long script. Other tabs keep working, and a tab closes on the first click.
- **Connections opened while a page loads:** A WebSocket that a page opens during loading now connects. Such connections were dropped before.
- **New page after a link:** A page opened from another page no longer shows the old page or misplaced text.
- **Back and forward buttons:** Back and Forward are gray and do nothing when the tab has no page to go to. The menus, keyboard shortcuts, screen reader actions, and the control list for agents follow the same state.
- **Honest media support answers:** `canPlayType` and `MediaSource.isTypeSupported` report only formats that play, so pages choose a file that works.
- **Password fields in the desktop window:** Password and card fields are visible to the person at the screen. Screenshots and frames for agents still hide them, including inside embedded pages from other sites.

## [0.0.0] (alpha-1) - 2026-12-25

First public alpha release of Browsr, a standalone browser built natively for AI agents and humans sharing one live session.

### Added

- **AI-native browsing over AXP 1.0:** Headless-first browser server exposing 40 capabilities across tabs, navigation, page reading and interaction, downloads, bookmarks, history, permissions, profiles, settings, extensions, developer tools, workspaces, privacy controls, credentials, sync, and recovery.
- **Human and AI in one live session:** Desktop browser window and on-demand visual viewer attached to the same live browser state as AI agents, allowing instant human takeover without reloading or signing in again.
- **Desktop browser interface:** Full multi-tab workspace with vertical or horizontal tabs, address bar, bookmarks, history, downloads, reading list, password manager, 20-section settings, dark and light themes, keyboard navigation, accessibility support, and developer tools with responsive mobile device preview.
- **Security and site isolation:** Multi-process rendering with Linux process sandboxing to isolate each website origin, strict network protections, and redaction of sensitive fields before visual capture.
- **Modern web engine:** Pure-Rust HTML, CSS (flexbox, grid, and media queries), Shadow DOM, and JavaScript engine supporting ES modules, streaming network requests, WebSockets, persistent per-profile storage (cookies, local storage, IndexedDB, and offline cache), Web Workers, rich text editing, and 2D canvas drawing.
- **Typography and international text:** Bundled Orlo Sans and Orlo Mono fonts, webfont loading, variable font support, right-to-left text ordering, complex script shaping (including Arabic and Indic scripts), and automatic system font fallback.
- **Media and real-time communications:** Media element and encrypted media script interfaces, media file metadata, and live WebRTC audio and video sessions. Pages did not show video in this release.
- **Encrypted sync and profiles:** Separate persistent user profiles with optional end-to-end encrypted sync via local storage, WebDAV, self-hosted HTTP, or local network pairing, backed by system keyring storage.
- **Cross-platform packaging and release tooling:** Prebuilt archives, installers, checksums, signed update manifests, and one-line install scripts for Linux, macOS, and Windows.

[Unreleased]: https://github.com/ml-rust/axp-browser/compare/v0.0.0-alpha.1...HEAD
[0.0.0]: https://github.com/ml-rust/axp-browser/releases/tag/v0.0.0-alpha.1
