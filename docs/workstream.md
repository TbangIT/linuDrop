# linuDrop Seamless Concurrent Wi-Fi Workstreams (v2 Hardening)

Strict non-overlapping sub-tree allocation per Antigravity Multi-Agent Orchestrator Protocol:

| Workstream | Assigned Directory Scope | Responsibility | Model Tier |
| :--- | :--- | :--- | :--- |
| **Workstream A: 3-Tier Wi-Fi Environment Prep** | `scripts/` (`scripts/linudrop-p2p-go`) | In-place L2 non-DFS BSSID roam when `wlp1s0` is on DFS, unpin `"bssid": "any"` on `stop`, and zero-phantom exclusive fallback on DFS-only routers. | `flash_lite` (Hydrogen) |
| **Workstream B: Self-Healing BLE & Bounded Timeouts** | `crates/cattysend-core/` and `crates/cattysend-daemon/` | `6s` BlueZ connect/read/write timeouts, fast early-exit live RPA target refresh right before BLE handshake (+ retry), `scan_task` abort before send/receive, `cargo test` & release daemon build. | `flash_lite` (Hydrogen) |
| **Workstream C: Bulletproof GNOME Extension & UI** | `gnome-extension/` and `ui/` | One-click `Stop / Ferma` during both `sending` and `receiving`, live progress `%` in topbar status, disable `Scan` mid-transfer, localize `"Preparing wireless environment..."`. | `flash_lite` (Hydrogen) |
