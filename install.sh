#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "==> Building linudrop-daemon (release)..."
cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml" -p cattysend-daemon --bin linudrop-daemon

echo "==> Installing user binaries & UI..."
mkdir -p "$HOME/.local/bin" "$HOME/.local/share/applications" "$HOME/.config/systemd/user" "$HOME/.local/share/gnome-shell/extensions"
cp -f "$ROOT_DIR/target/release/linudrop-daemon" "$HOME/.local/bin/linudrop-daemon"
chmod +x "$ROOT_DIR/ui/linudrop-ui.py" "$ROOT_DIR/scripts/linudrop-p2p-go"
ln -sf "$ROOT_DIR/ui/linudrop-ui.py" "$HOME/.local/bin/linudrop"
cp -f "$ROOT_DIR/scripts/linudrop-p2p-go" "$HOME/.local/bin/linudrop-p2p-go"

echo "==> Installing GNOME Shell extension..."
ln -sfn "$ROOT_DIR/gnome-extension/linudrop@linudrop.org" "$HOME/.local/share/gnome-shell/extensions/linudrop@linudrop.org"

echo "==> Installing desktop entry & systemd user service..."
cat > "$HOME/.local/share/applications/org.linudrop.App.desktop" <<EOF
[Desktop Entry]
Name=linuDrop
Comment=Native Linux file sharing for Realme, OPPO, Xiaomi, OnePlus & iPhone oConnect
Exec=$HOME/.local/bin/linudrop
Icon=send-to-symbolic
Terminal=false
Type=Application
Categories=Network;Utility;FileTransfer;
StartupNotify=true
EOF

cat > "$HOME/.config/systemd/user/linudrop-daemon.service" <<EOF
[Unit]
Description=linuDrop File Sharing Daemon
After=network.target bluetooth.target graphical-session.target

[Service]
Type=simple
ExecStart=$HOME/.local/bin/linudrop-daemon
Restart=on-failure
RestartSec=3

[Install]
WantedBy=default.target
EOF

echo "==> Installing privileged Wi-Fi Direct P2P-GO helper & PolicyKit rule (requires sudo/pkexec)..."
pkexec bash -c "install -m 0755 -o root -g root '$ROOT_DIR/scripts/linudrop-p2p-go' /usr/local/bin/linudrop-p2p-go && cat > /etc/polkit-1/rules.d/50-linudrop.rules <<'POLKIT'
polkit.addRule(function(action, subject) {
    if (action.id == \"org.freedesktop.policykit.exec\" &&
        action.lookup(\"program\") == \"/usr/local/bin/linudrop-p2p-go\" &&
        subject.isInGroup(\"wheel\")) {
        return polkit.Result.YES;
    }
});
POLKIT
chmod 0644 /etc/polkit-1/rules.d/50-linudrop.rules && mkdir -p /etc/NetworkManager/conf.d && printf '[keyfile]\nunmanaged-devices=interface-name:p2p-*\n' > /etc/NetworkManager/conf.d/99-linudrop-p2p.conf && chmod 0644 /etc/NetworkManager/conf.d/99-linudrop-p2p.conf && nmcli general reload >/dev/null 2>&1 || true && /usr/local/bin/linudrop-p2p-go ensure-ble-ready >/dev/null"

systemctl --user daemon-reload
systemctl --user enable --now linudrop-daemon.service
systemctl --user restart linudrop-daemon.service

echo ""
echo "Done! Log out and log back in once to load the GNOME Shell topbar extension, then run:"
echo "  gnome-extensions enable linudrop@linudrop.org"
