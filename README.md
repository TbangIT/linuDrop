# linuDrop

Native Linux desktop integration for the **Mutual Transfer Alliance (MTA / CatShare / Realme Share / OPPO Share / Xiaomi Share / iPhone oConnect)** file-sharing protocol, built on top of [cattysend](https://github.com/Tinnci/cattysend).

## Features

- **Native GNOME Shell Topbar Extension (`linudrop@linudrop.org`)**:
  - Opens on real button hover or click (compatible with `hidetopbar` and `blur-my-shell`).
  - Auto-scans nearby devices on open and deduplicates rotated BLE MAC addresses.
  - Shows real device names and brands (including OPPO/Realme `0x3333`/`0x3334` BLE advertisements).
  - **Paste & Send**: send files currently copied in your system clipboard without duplicating them.
  - Clear **Receive / Stop Receiving** toggle.
- **Native GTK4 + Libadwaita Companion App (`linudrop`)**:
  - Follows custom GTK4 themes natively.
  - Supports **Wayland Drag & Drop** (`Gdk.FileList` & `text/uri-list`) onto device rows with copy cursor feedback.
  - Dynamic **Wi-Fi Interface Selector** (no hardcoded `wlan0`), 5 GHz preference, download directory picker, and EN/IT localization.
- **Seamless Zero-Drop Concurrent Wi-Fi Direct (`P2P-GO` + Virtual Station)**:
  - `linudrop-p2p-go` supervisor utilizing hardware silicon OMAC BSSID slots (`p2p-<iface>-go` / `p2p-<iface>-cl`) for concurrent P2P and primary internet connection without disconnecting primary Wi-Fi or restarting NetworkManager.
  - Automatic fallback to legacy Wi-Fi Direct interface management if concurrent hardware slots are unavailable.
  - Pre-configured NetworkManager unmanaged rules (`/etc/NetworkManager/conf.d/99-linudrop-p2p.conf`) to prevent interface thrashing.

## Requirements

- Linux with **BlueZ** (`Experimental = true` in `/etc/bluetooth/main.conf` recommended for receiving), **NetworkManager**, `wpa_supplicant`, `dnsmasq`, `dhclient`, and `iw`.
- **GNOME Shell 47–50** (for the topbar extension) and **GTK4 + Libadwaita** Python bindings (`python3-gobject`).
- Rust toolchain (`cargo`) to build `linudrop-daemon`.

## Quick Install

```bash
chmod +x install.sh
./install.sh
```

Then log out and log back in to load the GNOME Shell extension, and enable it:

```bash
gnome-extensions enable linudrop@linudrop.org
```

## License

MIT — see [LICENSE](LICENSE).
