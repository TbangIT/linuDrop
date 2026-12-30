#!/usr/bin/env python3
"""
linuDrop — Native GTK4 + Libadwaita Companion App & Settings
Follows system/custom GTK4 themes, supports Wayland Drag & Drop,
clipboard "Paste & Send", and dynamic Wi-Fi interface selection.
"""

import json
import locale
import os
import sys
import urllib.parse
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, Gio, GLib, GObject, Gtk  # noqa: E402

DBUS_NAME = "org.linudrop.Daemon"
DBUS_PATH = "/org/linudrop/Daemon"
DBUS_IFACE = "org.linudrop.Daemon"

BRAND_OPTIONS = [
    ("Xiaomi", 30),
    ("realme", 11),
    ("OPPO", 10),
    ("vivo", 20),
    ("OnePlus", 41),
    ("Honor", 140),
    ("Samsung", 70),
    ("Linux", 200),
]

STRINGS = {
    "en": {
        "app_title": "linuDrop",
        "devices_tab": "Devices",
        "settings_tab": "Settings",
        "scan": "Scan",
        "scanning": "Scanning...",
        "receive_mode": "Receive",
        "receive_active": "● Stop Receiving",
        "stop": "Stop",
        "paste_send": "Paste & Send",
        "send_file": "Send File...",
        "drop_hint": "Drop files here or click Paste & Send",
        "drop_release": "Release to send files!",
        "no_devices": "No nearby devices found",
        "no_devices_sub": "Make sure Realme Share / Oppo Share / Xiaomi Share / oConnect is enabled, then click Scan.",
        "daemon_offline": "linuDrop daemon is not running",
        "daemon_offline_sub": "Start linudrop-daemon to discover devices and transfer files.",
        "start_daemon": "Start Daemon",
        "device_identity": "Device Identity",
        "device_name": "Device Name",
        "brand_id": "Protocol Brand",
        "network_group": "Network & Transfer",
        "wifi_iface": "Wi-Fi Interface",
        "prefer_5ghz": "Prefer 5 GHz Hotspot",
        "prefer_5ghz_sub": "Faster transfers; automatically falls back to 2.4 GHz if unsupported",
        "download_dir": "Download Folder",
        "auto_accept": "Auto-Accept Incoming Files",
        "save_settings": "Save Settings",
        "settings_saved": "Settings saved",
        "clipboard_empty": "No files found in clipboard",
        "sending_to": "Sending {n} file(s) to {name}...",
        "choose_files": "Choose Files to Send",
        "choose_folder": "Choose Download Folder",
    },
    "it": {
        "app_title": "linuDrop",
        "devices_tab": "Dispositivi",
        "settings_tab": "Impostazioni",
        "scan": "Scansiona",
        "scanning": "Scansione...",
        "receive_mode": "Ricevi",
        "receive_active": "● Ferma Ricezione",
        "stop": "Ferma",
        "paste_send": "Incolla e invia",
        "send_file": "Invia file...",
        "drop_hint": "Trascina i file qui o usa Incolla e invia",
        "drop_release": "Rilascia per inviare i file!",
        "no_devices": "Nessun dispositivo vicino trovato",
        "no_devices_sub": "Attiva Realme Share / Condivisione nelle vicinanze / oConnect sul telefono e premi Scansiona.",
        "daemon_offline": "Il servizio linuDrop non è attivo",
        "daemon_offline_sub": "Avvia linudrop-daemon per rilevare i dispositivi e trasferire file.",
        "start_daemon": "Avvia Servizio",
        "device_identity": "Identità Dispositivo",
        "device_name": "Nome Dispositivo",
        "brand_id": "Profilo Protocollo",
        "network_group": "Rete e Trasferimento",
        "wifi_iface": "Scheda Wi-Fi",
        "prefer_5ghz": "Preferisci Hotspot 5 GHz",
        "prefer_5ghz_sub": "Trasferimenti più veloci; ripiega su 2.4 GHz se non supportato",
        "download_dir": "Cartella Download",
        "auto_accept": "Accetta File Automaticamente",
        "save_settings": "Salva Impostazioni",
        "settings_saved": "Impostazioni salvate",
        "clipboard_empty": "Nessun file trovato negli appunti",
        "sending_to": "Invio di {n} file a {name}...",
        "choose_files": "Seleziona file da inviare",
        "choose_folder": "Seleziona cartella di download",
    },
}


def detect_lang() -> str:
    for var in ("LC_ALL", "LC_MESSAGES", "LANG"):
        val = os.environ.get(var, "")
        if val.lower().startswith("it"):
            return "it"
    loc = locale.getlocale()[0] or ""
    return "it" if loc.lower().startswith("it") else "en"


T = STRINGS[detect_lang()]
IS_IT = detect_lang() == "it"


def translate_status(msg: str) -> str:
    if not IS_IT or not msg:
        return msg
    exact = {
        "Idle": "Inattivo",
        "Scanning for nearby devices...": "Ricerca dispositivi vicini...",
        "Scan complete": "Scansione completata",
        "Preparing transfer...": "Preparazione trasferimento...",
        "Preparing wireless environment...": "Preparazione ambiente wireless...",
        "Creating Wi-Fi hotspot...": "Creazione hotspot Wi-Fi...",
        "Connecting to receiver via BLE...": "Connessione BLE al destinatario...",
        "Re-scanning receiver via BLE...": "Riconnessione BLE al destinatario...",
        "Waiting for receiver to connect...": "In attesa che il destinatario si connetta...",
        "Transferring...": "Trasferimento in corso...",
        "Transfer complete": "Trasferimento completato",
        "Transfer complete!": "Trasferimento completato!",
        "Ready to receive files...": "Pronto a ricevere file...",
        "Starting receive mode...": "Avvio modalità ricezione...",
        "Receiving...": "Ricezione in corso...",
    }
    if msg in exact:
        return exact[msg]
    if msg.startswith("Hotspot active (seamless): "):
        return msg.replace("Hotspot active (seamless): ", "Hotspot attivo (Wi-Fi mantenuto): ", 1)
    if msg.startswith("Connected (dual-link), local IP: "):
        return msg.replace("Connected (dual-link), local IP: ", "Connesso (Wi-Fi mantenuto), IP locale: ", 1)
    if msg.startswith("Connected, local IP: "):
        return msg.replace("Connected, local IP: ", "Connesso, IP locale: ", 1)
    if msg.startswith("Connecting to Wi-Fi: "):
        return msg.replace("Connecting to Wi-Fi: ", "Connessione al Wi-Fi diretto: ", 1)
    if msg == "Received and decrypted P2P info":
        return "Parametri P2P ricevuti e decifrati"
    if msg.startswith("Preparing transfer to "):
        return msg.replace("Preparing transfer to ", "Preparazione invio a ", 1)
    if msg.startswith("Server listening on port "):
        return msg.replace("Server listening on port ", "Server in ascolto sulla porta ", 1)
    if msg.startswith("Hotspot active: "):
        return msg.replace("Hotspot active: ", "Hotspot attivo: ", 1)
    if msg.startswith("Send failed: "):
        return msg.replace("Send failed: ", "Invio fallito: ", 1)
    if msg.startswith("Receive failed: "):
        return msg.replace("Receive failed: ", "Ricezione fallita: ", 1)
    return msg


def parse_clipboard_paths(text: str) -> list[str]:
    paths: list[str] = []
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or line in ("copy", "cut"):
            continue
        if line.startswith("file://"):
            parsed = urllib.parse.urlparse(line)
            p = urllib.parse.unquote(parsed.path)
            if os.path.exists(p):
                paths.append(p)
        elif os.path.exists(line):
            paths.append(line)
    return paths


class LinuDropWindow(Adw.ApplicationWindow):
    def __init__(self, app: Adw.Application, open_settings: bool = False):
        super().__init__(application=app, title=T["app_title"])
        self.set_default_size(520, 620)
        self.proxy: Gio.DBusProxy | None = None
        self.devices: list[dict] = []
        self.available_ifaces: list[dict] = []
        self.selected_download_dir = str(Path.home() / "Downloads")

        css_provider = Gtk.CssProvider()
        css_provider.load_from_data(
            b"""
            .linudrop-drop-active {
                background-color: alpha(@accent_bg_color, 0.20);
                border: 2px solid @accent_bg_color;
                border-radius: 10px;
            }
            """
        )
        Gtk.StyleContext.add_provider_for_display(
            Gdk.Display.get_default(),
            css_provider,
            Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION,
        )

        self.toast_overlay = Adw.ToastOverlay()
        self.set_content(self.toast_overlay)

        toolbar_view = Adw.ToolbarView()
        self.toast_overlay.set_child(toolbar_view)

        header = Adw.HeaderBar()
        self.stack = Adw.ViewStack()
        switcher = Adw.ViewSwitcher(stack=self.stack, policy=Adw.ViewSwitcherPolicy.WIDE)
        header.set_title_widget(switcher)

        self.scan_btn = Gtk.Button(label=T["scan"])
        self.scan_btn.add_css_class("suggested-action")
        self.scan_btn.connect("clicked", self.on_scan_clicked)
        header.pack_start(self.scan_btn)

        self.receive_btn = Gtk.ToggleButton(label=T["receive_mode"])
        self.receive_btn.connect("toggled", self.on_receive_toggled)
        header.pack_end(self.receive_btn)

        toolbar_view.add_top_bar(header)
        toolbar_view.set_content(self.stack)

        # Page 1: Devices
        devices_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        devices_box.set_margin_top(16)
        devices_box.set_margin_bottom(16)
        devices_box.set_margin_start(16)
        devices_box.set_margin_end(16)

        self.status_banner = Adw.Banner(title="")
        self.status_banner.set_revealed(False)
        devices_box.append(self.status_banner)

        self.progress_bar = Gtk.ProgressBar()
        self.progress_bar.set_visible(False)
        devices_box.append(self.progress_bar)

        self.devices_stack = Gtk.Stack()
        self.devices_stack.set_vexpand(True)

        # Empty / Offline state
        self.empty_status = Adw.StatusPage(
            icon_name="network-wireless-signal-excellent-symbolic",
            title=T["no_devices"],
            description=T["no_devices_sub"],
        )
        self.devices_stack.add_named(self.empty_status, "empty")

        self.offline_status = Adw.StatusPage(
            icon_name="network-offline-symbolic",
            title=T["daemon_offline"],
            description=T["daemon_offline_sub"],
        )
        start_btn = Gtk.Button(label=T["start_daemon"])
        start_btn.add_css_class("pill")
        start_btn.add_css_class("suggested-action")
        start_btn.set_halign(Gtk.Align.CENTER)
        start_btn.connect("clicked", self.on_start_daemon_clicked)
        self.offline_status.set_child(start_btn)
        self.devices_stack.add_named(self.offline_status, "offline")

        scrolled = Gtk.ScrolledWindow()
        scrolled.set_vexpand(True)
        self.devices_list = Gtk.ListBox()
        self.devices_list.set_selection_mode(Gtk.SelectionMode.NONE)
        self.devices_list.add_css_class("boxed-list")
        scrolled.set_child(self.devices_list)
        self.devices_stack.add_named(scrolled, "list")

        devices_box.append(self.devices_stack)

        self.stack.add_titled_with_icon(
            devices_box, "devices", T["devices_tab"], "phone-symbolic"
        )

        # Page 2: Settings
        prefs_page = Adw.PreferencesPage()

        id_group = Adw.PreferencesGroup(title=T["device_identity"])
        self.name_row = Adw.EntryRow(title=T["device_name"])
        id_group.add(self.name_row)

        brand_model = Gtk.StringList.new([b[0] for b in BRAND_OPTIONS])
        self.brand_row = Adw.ComboRow(title=T["brand_id"], model=brand_model)
        id_group.add(self.brand_row)
        prefs_page.add(id_group)

        net_group = Adw.PreferencesGroup(title=T["network_group"])
        self.iface_model = Gtk.StringList()
        self.iface_row = Adw.ComboRow(title=T["wifi_iface"], model=self.iface_model)
        net_group.add(self.iface_row)

        self.ghz5_row = Adw.SwitchRow(
            title=T["prefer_5ghz"], subtitle=T["prefer_5ghz_sub"]
        )
        net_group.add(self.ghz5_row)

        self.dir_row = Adw.ActionRow(title=T["download_dir"], subtitle=self.selected_download_dir)
        dir_btn = Gtk.Button(icon_name="folder-open-symbolic", valign=Gtk.Align.CENTER)
        dir_btn.add_css_class("flat")
        dir_btn.connect("clicked", self.on_choose_folder)
        self.dir_row.add_suffix(dir_btn)
        net_group.add(self.dir_row)

        self.auto_accept_row = Adw.SwitchRow(title=T["auto_accept"])
        net_group.add(self.auto_accept_row)
        prefs_page.add(net_group)

        save_group = Adw.PreferencesGroup()
        save_btn = Gtk.Button(label=T["save_settings"])
        save_btn.add_css_class("suggested-action")
        save_btn.add_css_class("pill")
        save_btn.set_halign(Gtk.Align.CENTER)
        save_btn.connect("clicked", self.on_save_settings)
        save_group.add(save_btn)
        prefs_page.add(save_group)

        self.stack.add_titled_with_icon(
            prefs_page, "settings", T["settings_tab"], "emblem-system-symbolic"
        )

        if open_settings:
            self.stack.set_visible_child_name("settings")

        self.connect_dbus()

    def show_toast(self, text: str) -> None:
        self.toast_overlay.add_toast(Adw.Toast.new(text))

    def connect_dbus(self) -> None:
        try:
            self.proxy = Gio.DBusProxy.new_for_bus_sync(
                Gio.BusType.SESSION,
                Gio.DBusProxyFlags.NONE,
                None,
                DBUS_NAME,
                DBUS_PATH,
                DBUS_IFACE,
                None,
            )
            if not self.proxy.get_name_owner():
                self.devices_stack.set_visible_child_name("offline")
                return
            self.proxy.connect("g-signal", self.on_dbus_signal)
            self.refresh_all()
        except Exception:
            self.devices_stack.set_visible_child_name("offline")

    def on_start_daemon_clicked(self, _btn: Gtk.Button) -> None:
        try:
            Gio.Subprocess.new(["linudrop-daemon"], Gio.SubprocessFlags.NONE)
            GLib.timeout_add(900, lambda: (self.connect_dbus(), False)[1])
        except Exception as e:
            self.show_toast(str(e))

    def refresh_all(self) -> None:
        if not self.proxy:
            return
        try:
            dev_res = self.proxy.call_sync("GetDevicesJson", None, Gio.DBusCallFlags.NONE, -1, None)
            self.devices = json.loads(dev_res.unpack()[0])
            self.rebuild_devices()

            set_res = self.proxy.call_sync("GetSettingsJson", None, Gio.DBusCallFlags.NONE, -1, None)
            self.load_settings_ui(json.loads(set_res.unpack()[0]))
            self.on_scan_clicked(self.scan_btn)
        except Exception:
            self.devices_stack.set_visible_child_name("offline")

    def load_settings_ui(self, data: dict) -> None:
        self.name_row.set_text(data.get("device_name", "linuDrop"))
        brand_id = data.get("brand_id", 30)
        for idx, (_, bid) in enumerate(BRAND_OPTIONS):
            if bid == brand_id:
                self.brand_row.set_selected(idx)
                break

        self.available_ifaces = data.get("available_interfaces", [])
        while self.iface_model.get_n_items() > 0:
            self.iface_model.remove(0)
        current_iface = data.get("wifi_interface", "")
        sel_idx = 0
        for idx, iface in enumerate(self.available_ifaces):
            label = f"{iface['name']} ({iface['state']}) — {iface['mac']}"
            self.iface_model.append(label)
            if iface["name"] == current_iface:
                sel_idx = idx
        if self.available_ifaces:
            self.iface_row.set_selected(sel_idx)

        self.ghz5_row.set_active(bool(data.get("supports_5ghz", True)))
        self.selected_download_dir = data.get("download_dir", self.selected_download_dir)
        self.dir_row.set_subtitle(self.selected_download_dir)
        self.auto_accept_row.set_active(bool(data.get("auto_accept", False)))

    def on_dbus_signal(self, _proxy, _sender, signal_name: str, params: GLib.Variant) -> None:
        if signal_name == "DevicesUpdated":
            self.devices = json.loads(params.unpack()[0])
            self.rebuild_devices()
        elif signal_name == "StatusChanged":
            state, msg, progress = params.unpack()
            msg = translate_status(msg)
            self.status_banner.set_title(msg)
            self.status_banner.set_revealed(bool(msg) and state != "idle")
            if state in ("sending", "receiving") and progress > 0:
                self.progress_bar.set_visible(True)
                self.progress_bar.set_fraction(max(0.0, min(1.0, progress)))
            else:
                self.progress_bar.set_visible(False)
            self.scan_btn.set_label(T["scanning"] if state == "scanning" else T["scan"])
            is_recv = state == "receiving"
            self.receive_btn.set_label(T["receive_active"] if is_recv else T["receive_mode"])
            if is_recv:
                self.receive_btn.add_css_class("destructive-action")
            else:
                self.receive_btn.remove_css_class("destructive-action")
        elif signal_name == "TransferFinished":
            _ok, msg = params.unpack()
            msg = translate_status(msg)
            self.progress_bar.set_visible(False)
            self.status_banner.set_revealed(False)
            self.show_toast(msg)

    def rebuild_devices(self) -> None:
        while child := self.devices_list.get_first_child():
            self.devices_list.remove(child)

        if not self.devices:
            self.devices_stack.set_visible_child_name("empty")
            return

        self.devices_stack.set_visible_child_name("list")

        def score_dev(d: dict) -> int:
            dev_id = d.get("id") or d.get("sender_id")
            return (
                int(bool(d.get("name") and d.get("name") != "<unknown>"))
                + int(bool(dev_id and dev_id != "0000"))
                + int(bool(d.get("brand") and d.get("brand") != "Unknown"))
            )

        def same_dev(a: dict, b: dict) -> bool:
            a_id = a.get("id") or a.get("sender_id")
            b_id = b.get("id") or b.get("sender_id")
            if a.get("address") and a.get("address") == b.get("address"):
                return True
            if a_id and a_id != "0000" and a_id == b_id:
                return True
            if a.get("name") and a.get("name") != "<unknown>" and a.get("name") == b.get("name"):
                return a.get("brand") == b.get("brand") or a.get("brand") == "Unknown" or b.get("brand") == "Unknown"
            return False

        unique_devices: list[dict] = []
        for dev in self.devices:
            idx = next((i for i, e in enumerate(unique_devices) if same_dev(e, dev)), -1)
            if idx >= 0:
                if score_dev(dev) >= score_dev(unique_devices[idx]):
                    unique_devices[idx] = dev
            else:
                unique_devices.append(dev)

        for dev in unique_devices:
            default_sub = f"{dev.get('brand', '')} • {T['drop_hint']}"
            row = Adw.ActionRow(
                title=dev.get("name", "Unknown"),
                subtitle=default_sub,
            )
            icon = Gtk.Image.new_from_icon_name("phone-symbolic")
            row.add_prefix(icon)

            paste_btn = Gtk.Button(label=T["paste_send"], valign=Gtk.Align.CENTER)
            paste_btn.add_css_class("flat")
            paste_btn.connect("clicked", lambda _b, d=dev: self.paste_and_send(d))
            row.add_suffix(paste_btn)

            file_btn = Gtk.Button(icon_name="document-send-symbolic", valign=Gtk.Align.CENTER)
            file_btn.set_tooltip_text(T["send_file"])
            file_btn.add_css_class("suggested-action")
            file_btn.connect("clicked", lambda _b, d=dev: self.choose_and_send(d))
            row.add_suffix(file_btn)

            # Native Wayland Drag & Drop target (supports Gdk.FileList and text/uri-list) with Copy cursor
            drop_target = Gtk.DropTarget.new(GObject.TYPE_NONE, Gdk.DragAction.COPY)
            drop_target.set_gtypes([Gdk.FileList, GObject.TYPE_STRING])

            def on_enter(_dt, _x, _y, r=row):
                r.add_css_class("linudrop-drop-active")
                r.set_subtitle(f"📥 {T['drop_release']}")
                return Gdk.DragAction.COPY

            def on_leave(_dt, r=row, sub=default_sub):
                r.remove_css_class("linudrop-drop-active")
                r.set_subtitle(sub)

            drop_target.connect("enter", on_enter)
            drop_target.connect("leave", on_leave)
            drop_target.connect("drop", lambda _dt, val, _x, _y, d=dev, r=row, sub=default_sub: self.on_drop_files(val, d, r, sub))
            row.add_controller(drop_target)

            self.devices_list.append(row)

    def on_drop_files(self, value, dev: dict, row: Adw.ActionRow, default_sub: str = "") -> bool:
        row.remove_css_class("linudrop-drop-active")
        if default_sub:
            row.set_subtitle(default_sub)
        if isinstance(value, Gdk.FileList):
            paths = [f.get_path() for f in value.get_files() if f.get_path()]
            if paths:
                self.send_paths(dev, paths)
                return True
        elif isinstance(value, str):
            paths = parse_clipboard_paths(value)
            if paths:
                self.send_paths(dev, paths)
                return True
        return False

    def paste_and_send(self, dev: dict) -> None:
        clipboard = self.get_clipboard()

        def on_files_read(cb, res):
            try:
                val = cb.read_value_finish(res)
                if isinstance(val, Gdk.FileList):
                    paths = [f.get_path() for f in val.get_files() if f.get_path()]
                    if paths:
                        self.send_paths(dev, paths)
                        return
            except Exception:
                pass
            cb.read_text_async(None, on_text_read)

        def on_text_read(cb, res):
            try:
                text = cb.read_text_finish(res) or ""
                paths = parse_clipboard_paths(text)
                if paths:
                    self.send_paths(dev, paths)
                    return
            except Exception:
                pass
            self.show_toast(T["clipboard_empty"])

        clipboard.read_value_async(Gdk.FileList, GLib.PRIORITY_DEFAULT, None, on_files_read)

    def choose_and_send(self, dev: dict) -> None:
        dialog = Gtk.FileDialog(title=T["choose_files"])

        def on_done(dlg, res):
            try:
                files = dlg.open_multiple_finish(res)
                paths = [files.get_item(i).get_path() for i in range(files.get_n_items())]
                paths = [p for p in paths if p]
                if paths:
                    self.send_paths(dev, paths)
            except Exception:
                pass

        dialog.open_multiple(self, None, on_done)

    def send_paths(self, dev: dict, paths: list[str]) -> None:
        if not self.proxy:
            return
        self.show_toast(T["sending_to"].format(n=len(paths), name=dev.get("name", "")))
        self.proxy.call(
            "SendFiles",
            GLib.Variant("(sas)", (dev["address"], paths)),
            Gio.DBusCallFlags.NONE,
            -1,
            None,
            None,
        )

    def on_scan_clicked(self, _btn: Gtk.Button) -> None:
        if self.proxy:
            self.proxy.call("StartScan", GLib.Variant("(u)", (15,)), Gio.DBusCallFlags.NONE, -1, None, None)

    def on_receive_toggled(self, btn: Gtk.ToggleButton) -> None:
        if not self.proxy:
            return
        if btn.get_active():
            self.proxy.call("StartReceive", None, Gio.DBusCallFlags.NONE, -1, None, None)
        else:
            self.proxy.call("StopTransfer", None, Gio.DBusCallFlags.NONE, -1, None, None)

    def on_choose_folder(self, _btn: Gtk.Button) -> None:
        dialog = Gtk.FileDialog(title=T["choose_folder"])

        def on_done(dlg, res):
            try:
                folder = dlg.select_folder_finish(res)
                if folder and folder.get_path():
                    self.selected_download_dir = folder.get_path()
                    self.dir_row.set_subtitle(self.selected_download_dir)
            except Exception:
                pass

        dialog.select_folder(self, None, on_done)

    def on_save_settings(self, _btn: Gtk.Button) -> None:
        if not self.proxy:
            return
        brand_idx = self.brand_row.get_selected()
        brand_id = BRAND_OPTIONS[brand_idx][1] if brand_idx < len(BRAND_OPTIONS) else 30
        iface_idx = self.iface_row.get_selected()
        wifi_iface = (
            self.available_ifaces[iface_idx]["name"]
            if iface_idx < len(self.available_ifaces)
            else ""
        )
        payload = {
            "device_name": self.name_row.get_text().strip() or "linuDrop",
            "brand_id": brand_id,
            "supports_5ghz": self.ghz5_row.get_active(),
            "wifi_interface": wifi_iface,
            "download_dir": self.selected_download_dir,
            "auto_accept": self.auto_accept_row.get_active(),
        }
        self.proxy.call_sync(
            "UpdateSettingsJson",
            GLib.Variant("(s)", (json.dumps(payload),)),
            Gio.DBusCallFlags.NONE,
            -1,
            None,
        )
        self.show_toast(T["settings_saved"])


class LinuDropApp(Adw.Application):
    def __init__(self):
        super().__init__(
            application_id="org.linudrop.App",
            flags=Gio.ApplicationFlags.HANDLES_COMMAND_LINE,
        )
        self.open_settings = False

    def do_command_line(self, command_line: Gio.ApplicationCommandLine) -> int:
        args = command_line.get_arguments()
        self.open_settings = "--settings" in args
        self.activate()
        return 0

    def do_activate(self) -> None:
        win = self.props.active_window
        if not win:
            win = LinuDropWindow(self, open_settings=self.open_settings)
        elif self.open_settings:
            win.stack.set_visible_child_name("settings")
        win.present()


if __name__ == "__main__":
    app = LinuDropApp()
    sys.exit(app.run(sys.argv))
