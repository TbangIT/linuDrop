# linuDrop Seamless Concurrent Wi-Fi Direct Contracts

## 1. Architecture Overview

`linuDrop` achieves zero-drop ("seamless") wireless file transfers in both directions (**PC ➔ Phone** and **Phone ➔ PC**) while keeping the primary Wi-Fi interface (e.g., `wlp1s0`) connected to the home/office router and internet:

1. **Outbound (`PC ➔ Phone`, Autonomous P2P-GO)**:
   - Instead of stopping system `wpa_supplicant` or unmanaging `wlp1s0`, `linudrop-p2p-go start` drives the running system `wpa_supplicant` over D-Bus (`fi.w1.wpa_supplicant1.Interface.P2PDevice.GroupAdd`) to spawn a concurrent virtual `p2p-<iface>-<N>` (`type P2P-GO`) interface, immediately marks ONLY `p2p-<iface>-<N>` unmanaged in NetworkManager (`Managed = false`), assigns `192.168.49.1/24` + scoped `dnsmasq` + `firewalld` trusted zone, and activates P2P `ExtendedListen` / `Listen`.
   - Automatic fallback: Only if hardware/driver rejects concurrent `GroupAdd` on all candidate frequencies does `linudrop-p2p-go` fall back to exclusive standalone `wpa_supplicant` mode (`"concurrent": false`) with full NetworkManager restoration on `stop`.

2. **Inbound (`Phone ➔ PC`, Ephemeral Virtual Station `linudrop0`)**:
   - Instead of activating a client profile on `wlp1s0` (which disconnects home Wi-Fi), `linudrop-p2p-go client-start` creates a concurrent virtual `managed` interface `linudrop0` on the same `phy` with a distinct locally-administered unicast MAC (`iw phy <phy> interface add linudrop0 type managed addr <mac>`), marks `linudrop0` `Managed = false` in NetworkManager via D-Bus before bringing it `UP`, attaches it to system `wpa_supplicant` via `CreateInterface`, associates to the phone's `DIRECT-*` hotspot (`WPA-PSK`), and obtains an IPv4 lease via `dhclient` using a sandboxed `--script` that **only** assigns the interface IPv4/subnet route (`192.168.49.0/24 dev linudrop0 metric 50`), leaving `wlp1s0`, default gateway, and `/etc/resolv.conf` untouched.
   - Automatic fallback: If `linudrop-p2p-go client-start` fails (e.g., single-VIF legacy Wi-Fi hardware), `WiFiP2pReceiver` transparently falls back to NetworkManager connection on `main_interface`.

---

## 2. Privileged Helper CLI & Runtime State Contracts (`scripts/linudrop-p2p-go`)

Installed to `/usr/local/bin/linudrop-p2p-go` (covered by `/etc/polkit-1/rules.d/50-linudrop.rules` for passwordless `pkexec` by `wheel` users).

### 2.1 Outbound P2P-GO Commands

- **Start**:
  ```bash
  pkexec /usr/local/bin/linudrop-p2p-go start <base_iface> [band_or_freq]
  ```
  - `<base_iface>`: e.g. `wlp1s0`
  - `[band_or_freq]`: `"5g"`, `"2g"`, or explicit MHz integer string (e.g. `"5180"`, `"2437"`). Defaults to `"5g"`.
  - **Runtime Directory**: `/run/linudrop-p2p-go` (`0755`)
  - **Readiness Sentinel**: `/run/linudrop-p2p-go/ready` (created **after** `state.json` is atomically written and `dnsmasq` + IP + firewalld are live)
  - **Error File (on startup failure)**: `/run/linudrop-p2p-go/error.log` (`0644`) before non-zero exit
  - **State Schema (`/run/linudrop-p2p-go/state.json`, `0644`)**:
    ```json
    {
      "iface": "p2p-wlp1s0-0",
      "base_iface": "wlp1s0",
      "ssid": "DIRECT-xx-linuDrop",
      "psk": "a1b2c3d4",
      "mac": "BC:F4:D4:06:2F:2B",
      "ip": "192.168.49.1",
      "freq": 5180,
      "concurrent": true
    }
    ```
    *Note*: `mac` MUST be the uppercase P2P Device MAC (`type P2P-device` on `<phy>`, falling back to `<iface>` MAC) so ColorOS / Realme UI P2P verification succeeds.
  - **Lifecycle**: Remains running as supervisor (up to 360s safety timeout) until `stop` or `SIGTERM`/`SIGINT`.

- **Stop**:
  ```bash
  pkexec /usr/local/bin/linudrop-p2p-go stop [base_iface]
  ```
  - Terminates active GO supervisor (and performs idempotent cleanup of any orphaned `p2p-<base_iface>-*` groups in system `wpa_supplicant` via D-Bus `P2PDevice.Disconnect()`, scoped `dnsmasq`, `firewalld` zone entry, and `/run/linudrop-p2p-go`). Never touches `<base_iface>` when `concurrent == true`.

### 2.2 Inbound Virtual Client Commands

- **Client Start**:
  ```bash
  pkexec /usr/local/bin/linudrop-p2p-go client-start <base_iface> <ssid> <psk> [freq_mhz]
  ```
  - `<base_iface>`: e.g. `wlp1s0`
  - `<ssid>`: decrypted target P2P-GO SSID (e.g. `DIRECT-xxxxxx`)
  - `<psk>`: decrypted WPA2 passphrase
  - `[freq_mhz]`: optional integer MHz hint (`"0"` or omitted if unknown). If `> 0`, performs a fast single-channel scan on `freq_mhz` first before falling back to full scan.
  - **Runtime Directory**: `/run/linudrop-p2p-client` (`0755`)
  - **Readiness Sentinel**: `/run/linudrop-p2p-client/ready` (created **after** `linudrop0` associates, receives DHCP IPv4 address & route, and `state.json` is atomically written)
  - **Error File (on startup failure)**: `/run/linudrop-p2p-client/error.log` (`0644`) before non-zero exit
  - **State Schema (`/run/linudrop-p2p-client/state.json`, `0644`)**:
    ```json
    {
      "iface": "linudrop0",
      "base_iface": "wlp1s0",
      "ssid": "DIRECT-xxxxxx",
      "local_ip": "192.168.49.2",
      "peer_ip": "192.168.49.1",
      "freq": 5180,
      "concurrent": true
    }
    ```
  - **Lifecycle**: Remains running as supervisor (up to 360s safety timeout) until `client-stop` or `SIGTERM`/`SIGINT`, guaranteeing virtual VIF cleanup even if the caller crashes.

- **Client Stop**:
  ```bash
  pkexec /usr/local/bin/linudrop-p2p-go client-stop [base_iface]
  ```
  - Terminates active client supervisor (and performs idempotent cleanup: kills scoped `dhclient`, calls `fi.w1.wpa_supplicant1.RemoveInterface` for `linudrop0`, removes `linudrop0` from `firewalld` trusted zone, deletes `linudrop0` via `iw dev linudrop0 del`, and removes `/run/linudrop-p2p-client`).

---

## 3. Rust Core API & Status Message Contracts (`crates/cattysend-core`)

### 3.1 `WiFiP2pSender` (`crates/cattysend-core/src/wifi/p2p_sender.rs`)
- `pub async fn create_group(&self, port: i32) -> anyhow::Result<P2pInfo>`:
  - Passes `"5g"` when `self.config.use_5ghz` is `true`, else `"2g"`, to `pkexec <helper> start <iface> <band>`.
  - Reads `/run/linudrop-p2p-go/state.json`, tracks `concurrent: bool` and `hotspot_ip: String` internally.
- `pub async fn is_concurrent(&self) -> bool`:
  - Returns `true` when the active P2P-GO runs concurrently alongside primary Wi-Fi without disconnecting `wlp1s0`.
- `pub fn get_mac_address(&self) -> anyhow::Result<String>` (make `pub(crate)` or `pub` so `workflow::sender` uses real interface MAC rather than `get_hotspot_ip()`).

### 3.2 `WiFiP2pReceiver` (`crates/cattysend-core/src/wifi/p2p_receiver.rs`)
- `pub async fn connect(&mut self, info: &P2pInfo) -> anyhow::Result<String>`:
  - When `self.config.preserve_wifi` is `true` and `linudrop-p2p-go` helper is found:
    - Invokes `pkexec <helper> client-start <main_interface> <ssid> <psk> <freq_or_0>`.
    - Polls for `/run/linudrop-p2p-client/ready` (up to 25s; exits early if child process exits non-zero, logging `/run/linudrop-p2p-client/error.log`).
    - Sets `used_p2p_mode = true`, stores `peer_ip` and `active_interface = "linudrop0"`, and returns `local_ip`.
  - On failure, logs warning and falls back to `connect_nm_dbus` / `connect_nmcli_fallback`.
- `pub fn peer_ip(&self) -> Option<String>`:
  - Returns `Some(peer_ip)` from `state.json` if available (so `workflow::receiver` uses exact DHCP server / GO IP, falling back to `get_gateway_ip(&local_ip)`).
- `pub async fn disconnect(&mut self) -> anyhow::Result<()>`:
  - Calls `pkexec <helper> client-stop <main_interface>` when helper client mode was used (or `/run/linudrop-p2p-client` exists), and cleans up NM fallback connections if fallback was used.

### 3.3 Standardized UI Status Strings (`workflow/sender.rs`, `workflow/receiver.rs`, `ui/`, `gnome-extension/`)
- Sender status when `wifi_sender.is_concurrent().await` is `true`:
  - `"Hotspot active (seamless): <SSID>"`
- Sender status when fallback exclusive mode was used:
  - `"Hotspot active: <SSID>"`
- Receiver status when `wifi_receiver.is_dual_connected().await` is `true`:
  - `"Connected (dual-link), local IP: <IP>"`
- Receiver HTTP download (`transfer/receiver_client.rs`):
  - Streams response chunks via `response.chunk().await?` and emits incremental `callback.on_progress(downloaded_bytes, expected_total)` during download so large transfers (e.g. 63 MB `testbackup.zip`) report smooth progress in UI and GNOME extension.


---

## 4. Deterministic Environment Preparation & Self-Healing BLE Contracts (v2 Hardening)

### 4.1 3-Tier Outbound Wi-Fi Environment Preparation (`scripts/linudrop-p2p-go start`)
1. **Tier 1 (Non-DFS Connected or Offline)**: If `<base_iface>` is disconnected or connected on an allowed non-DFS channel (`sta_freq in allowed_freqs`), start concurrent `p2p-<iface>-go` immediately on `sta_freq` (or preferred band when offline).
2. **Tier 2 (Automatic In-Place L2 Non-DFS BSSID Roam)**: If `max_channels == 1` and `<base_iface>` is connected on a 5 GHz DFS/radar channel (`sta_freq not in allowed_freqs`):
   - Query `fi.w1.wpa_supplicant1` for `<base_iface>`'s `CurrentBSS` (`SSID`) and `BSSs` (triggering an active scan if needed) to locate the best non-DFS BSSID of the **exact same SSID**.
   - Save `/run/linudrop-p2p-go/roam_pin.json`, set `bssid` on `CurrentNetwork.Properties`, call `Reassociate()` for an in-place L2 roam (preserving NetworkManager connection, IPv4 address, and sockets), wait up to `4.0s` for `get_iface_freq(base_iface) in allowed_freqs`, and start concurrent `p2p-<iface>-go` on the new non-DFS `sta_freq`.
   - On `stop` / `cleanup_go`, reset `bssid` to `"any"` on `CurrentNetwork.Properties` without disconnecting `<base_iface>`.
3. **Tier 3 (Zero-Phantom Fallback on DFS-Only Routers)**: If `max_channels == 1` and `<base_iface>` remains on a DFS channel because no non-DFS BSSID exists for that SSID, NEVER create a cross-channel beaconless concurrent GO; immediately fall back to `start_legacy_exclusive_go` (`"concurrent": false`) with automatic NetworkManager restoration after transfer.

### 4.2 Self-Healing BLE & Bounded Timeouts (`cattysend-core` & `cattysend-daemon`)
- Abort any active `scan_task` + wait `200ms` at the start of `send_files` and `start_receive` in `dbus_service.rs`.
- Enforce a strict `6s` timeout on `bluer::Device::connect()`, GATT characteristic read, and GATT characteristic write (calling `device.disconnect()` on connect timeout to cancel BlueZ's 120s `LE Create Connection` wait).
- Perform a fast targeted live BLE refresh scan (early-exiting as soon as target `sender_id` or `name` or `address` is observed, max `3.0s`) right after `wifi_sender.create_group` completes (and on retry) so BlueZ's controller LE cache is always warm and rotated Realme RPA MAC addresses are resolved automatically.
- Emit `"Preparing wireless environment..."` (`"Preparazione ambiente wireless..."`) during environment setup and expose a one-click `Stop` / `Ferma` button + live progress `%` in the GNOME Shell extension during both `sending` and `receiving`.
