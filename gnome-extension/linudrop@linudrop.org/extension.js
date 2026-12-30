import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Graphene from 'gi://Graphene';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import * as DND from 'resource:///org/gnome/shell/ui/dnd.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const DBUS_NAME = 'org.linudrop.Daemon';
const DBUS_PATH = '/org/linudrop/Daemon';
const DND_HOVER_OPEN_DELAY_MS = 400;

const DBUS_XML = `
<node>
  <interface name="org.linudrop.Daemon">
    <method name="GetStatus">
      <arg type="s" direction="out" name="state"/>
      <arg type="s" direction="out" name="message"/>
      <arg type="d" direction="out" name="progress"/>
    </method>
    <method name="GetDevicesJson">
      <arg type="s" direction="out" name="devices_json"/>
    </method>
    <method name="StartScan">
      <arg type="u" direction="in" name="timeout_secs"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="SendFiles">
      <arg type="s" direction="in" name="device_address"/>
      <arg type="as" direction="in" name="file_paths"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="StartReceive">
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="StopTransfer">
      <arg type="b" direction="out" name="ok"/>
    </method>
    <signal name="DevicesUpdated">
      <arg type="s" name="devices_json"/>
    </signal>
    <signal name="StatusChanged">
      <arg type="s" name="state"/>
      <arg type="s" name="message"/>
      <arg type="d" name="progress"/>
    </signal>
    <signal name="TransferFinished">
      <arg type="b" name="success"/>
      <arg type="s" name="message"/>
    </signal>
  </interface>
</node>`;

const DaemonProxy = Gio.DBusProxy.makeProxyWrapper(DBUS_XML);

function isItalian() {
    const lang = GLib.getenv('LC_ALL') || GLib.getenv('LC_MESSAGES') || GLib.getenv('LANG') || '';
    return lang.toLowerCase().startsWith('it');
}

const T = isItalian() ? {
    title: 'linuDrop',
    scan: 'Scansiona',
    receive: 'Ricevi',
    receiveActive: '● Ferma Ricezione',
    stopActive: '● Ferma',
    settings: 'Impostazioni',
    pasteSend: 'Incolla',
    noDevices: 'Nessun dispositivo vicino',
    offline: 'Servizio spento (clicca per avviare)',
    clipboardEmpty: 'Nessun file negli appunti',
    sending: 'Invio in corso...',
    ready: 'Pronto',
} : {
    title: 'linuDrop',
    scan: 'Scan',
    receive: 'Receive',
    receiveActive: '● Stop Receiving',
    stopActive: '● Stop',
    settings: 'Settings',
    pasteSend: 'Paste',
    noDevices: 'No nearby devices',
    offline: 'Daemon offline (click to start)',
    clipboardEmpty: 'No files in clipboard',
    sending: 'Sending...',
    ready: 'Ready',
};

function translateStatus(msg) {
    if (!isItalian() || !msg) return msg;
    const map = {
        'Idle': 'Pronto',
        'Scanning for nearby devices...': 'Ricerca dispositivi vicini...',
        'Scan complete': 'Scansione completata',
        'Preparing transfer...': 'Preparazione trasferimento...',
        'Preparing wireless environment...': 'Preparazione ambiente wireless...',
        'Creating Wi-Fi hotspot...': 'Creazione hotspot Wi-Fi...',
        'Connecting to receiver via BLE...': 'Connessione BLE al telefono...',
        'Re-scanning receiver via BLE...': 'Riconnessione BLE al telefono...',
        'Waiting for receiver to connect...': 'In attesa di conferma sul telefono...',
        'Transferring...': 'Trasferimento in corso...',
        'Transfer complete': 'Trasferimento completato',
        'Transfer complete!': 'Trasferimento completato!',
        'Ready to receive files...': 'Pronto a ricevere file...',
        'Starting receive mode...': 'Avvio modalità ricezione...',
        'Receiving...': 'Ricezione in corso...',
        'Received and decrypted P2P info': 'Parametri P2P ricevuti e decifrati',
    };
    if (map[msg]) return map[msg];
    if (msg.startsWith('Hotspot active (seamless): '))
        return msg.replace('Hotspot active (seamless): ', 'Hotspot attivo (Wi-Fi mantenuto): ');
    if (msg.startsWith('Hotspot active: '))
        return msg.replace('Hotspot active: ', 'Hotspot attivo: ');
    if (msg.startsWith('Connected (dual-link), local IP: '))
        return msg.replace('Connected (dual-link), local IP: ', 'Connesso (Wi-Fi mantenuto), IP: ');
    if (msg.startsWith('Connected, local IP: '))
        return msg.replace('Connected, local IP: ', 'Connesso, IP: ');
    if (msg.startsWith('Connecting to Wi-Fi: '))
        return msg.replace('Connecting to Wi-Fi: ', 'Connessione Wi-Fi diretto: ');
    if (msg.startsWith('Send failed: '))
        return msg.replace('Send failed: ', 'Invio fallito: ');
    if (msg.startsWith('Receive failed: '))
        return msg.replace('Receive failed: ', 'Ricezione fallita: ');
    return msg;
}

function parseUriList(raw) {
    if (!raw) return [];
    const paths = [];
    for (const line of raw.split(/\r?\n/)) {
        const trimmed = line.trim();
        if (!trimmed || trimmed.startsWith('#') || trimmed === 'copy' || trimmed === 'cut')
            continue;
        if (trimmed.startsWith('file://')) {
            try {
                const [path] = GLib.filename_from_uri(trimmed);
                if (path && GLib.file_test(path, GLib.FileTest.EXISTS))
                    paths.push(path);
            } catch (_e) { /* ignore invalid URI */ }
        } else if (GLib.file_test(trimmed, GLib.FileTest.EXISTS)) {
            paths.push(trimmed);
        }
    }
    return paths;
}

const LinuDropIndicator = GObject.registerClass(
class LinuDropIndicator extends PanelMenu.Button {
    _init() {
        super._init(0.5, 'linuDrop');

        this._icon = new St.Icon({
            icon_name: 'send-to-symbolic',
            style_class: 'system-status-icon',
        });
        this.add_child(this._icon);

        this._devices = [];
        this._proxy = null;
        this._hoverTimeoutId = 0;
        this._signalIds = [];
        this._receiving = false;
        this._daemonState = 'idle';

        this._buildMenu();
        this._initProxy();

        // Auto-scan whenever the popup opens so stale devices are pruned & rotated MACs refreshed
        this.menu.connect('open-state-changed', (_menu, isOpen) => {
            if (isOpen && this._daemonState === 'idle') {
                this._startScan(5);
            }
        });

        // Real button hover (respects hide-my-topbar since hidden panel actor is not hovered)
        this.connect('notify::hover', () => {
            if (this.hover && !this.menu.isOpen) {
                this._clearHoverTimeout();
                this._hoverTimeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 180, () => {
                    this._hoverTimeoutId = 0;
                    if (this.hover && !this.menu.isOpen) {
                        this.menu.open(true);
                    }
                    return GLib.SOURCE_REMOVE;
                });
            } else if (!this.hover) {
                this._clearHoverTimeout();
            }
        });

        // Direct file drag & drop into a non-modal drop drawer (works with both
        // mouse and touch without triggering Main.pushModal(), so the dragged
        // file keeps following the cursor/finger smoothly).
        this._dndOpenTimeoutId = 0;
        this._pendingDragFiles = null;
        this._dndReadStarted = false;
        this._lastDndX = -1;
        this._lastDndY = -1;
        this._dropDrawer = null;
        this._dropDrawerRows = [];
        this._hoveredDropDevice = null;
        this._hoveredDropItem = null;
        this._xdndEndId = 0;

        this._dragMonitor = {
            dragMotion: (dragEvent) => {
                this._lastDndX = dragEvent.x;
                this._lastDndY = dragEvent.y;

                if (this._dndOpenTimeoutId && !this._actorContainsPoint(this, dragEvent.x, dragEvent.y))
                    this._clearDndOpenTimeout();

                if (this._dropDrawer) {
                    let matched = null;
                    for (const entry of this._dropDrawerRows) {
                        if (this._actorContainsPoint(entry.row, dragEvent.x, dragEvent.y)) {
                            matched = entry;
                            break;
                        }
                    }
                    if (matched)
                        this._setHoveredDropDevice(matched.dev, matched.row);
                    else
                        this._clearHoveredDropDevice();
                } else if (this._hoveredDropItem && !this._actorContainsPoint(this._hoveredDropItem, dragEvent.x, dragEvent.y)) {
                    this._clearHoveredDropDevice();
                }

                return DND.DragMotionResult.CONTINUE;
            },
            dragDrop: () => DND.DragDropResult.CONTINUE,
        };
        DND.addDragMonitor(this._dragMonitor);

        if (Main.xdndHandler) {
            this._xdndEndId = Main.xdndHandler.connect('drag-end', () => {
                this._onExternalDragEnd();
            });
        }
    }

    _actorContainsPoint(actor, x, y) {
        if (!actor || !actor.visible)
            return false;
        try {
            const extents = actor.get_transformed_extents();
            return extents.contains_point(new Graphene.Point({x, y}));
        } catch (_e) {
            return false;
        }
    }

    _isFileDndActive() {
        try {
            const selection = global.display?.get_selection?.();
            if (!selection)
                return false;
            const mimetypes = selection.get_mimetypes(Meta.SelectionType.SELECTION_DND) ?? [];
            return mimetypes.includes('text/uri-list') ||
                mimetypes.includes('x-special/gnome-copied-files');
        } catch (_e) {
            return false;
        }
    }

    _ensureDndFilesRead() {
        if (this._dndReadStarted)
            return;
        this._dndReadStarted = true;
        this._pendingDragFiles = null;

        try {
            const selection = global.display?.get_selection?.();
            if (!selection)
                return;
            const mimetypes = selection.get_mimetypes(Meta.SelectionType.SELECTION_DND) ?? [];
            const mime = mimetypes.includes('text/uri-list')
                ? 'text/uri-list'
                : (mimetypes.includes('x-special/gnome-copied-files') ? 'x-special/gnome-copied-files' : null);
            if (!mime)
                return;

            const stream = Gio.MemoryOutputStream.new_resizable();
            selection.transfer_async(Meta.SelectionType.SELECTION_DND, mime, -1, stream, null, (sel, res) => {
                try {
                    sel.transfer_finish(res);
                    stream.close(null);
                    const bytes = stream.steal_as_bytes();
                    if (bytes) {
                        const raw = new TextDecoder().decode(bytes.get_data());
                        const paths = parseUriList(raw);
                        if (paths.length > 0)
                            this._pendingDragFiles = paths;
                    }
                } catch (_e) {
                    // Selection transfer may fail if drag ended early
                }
            });
        } catch (_e) {
            // Ignore if selection API unavailable
        }
    }

    _clearDndOpenTimeout() {
        if (this._dndOpenTimeoutId) {
            GLib.source_remove(this._dndOpenTimeoutId);
            this._dndOpenTimeoutId = 0;
        }
    }

    _clearHoveredDropDevice() {
        if (this._hoveredDropItem) {
            try {
                this._hoveredDropItem.remove_style_class_name('linudrop-drop-hover');
            } catch (_e) {}
            this._hoveredDropItem = null;
        }
        this._hoveredDropDevice = null;
    }

    _setHoveredDropDevice(dev, item) {
        if (this._hoveredDropItem === item)
            return;
        this._clearHoveredDropDevice();
        this._hoveredDropDevice = dev;
        this._hoveredDropItem = item;
        item.add_style_class_name('linudrop-drop-hover');
    }

    _onDeviceDragOver(dev, item) {
        if (!this._isFileDndActive())
            return DND.DragMotionResult.CONTINUE;
        this._ensureDndFilesRead();
        this._setHoveredDropDevice(dev, item);
        return DND.DragMotionResult.COPY_DROP;
    }

    _onExternalDragEnd() {
        this._clearDndOpenTimeout();
        const targetDev = this._hoveredDropDevice;
        const files = this._pendingDragFiles;
        this._clearHoveredDropDevice();
        this._closeDropDrawer();
        this._pendingDragFiles = null;
        this._dndReadStarted = false;
        this._lastDndX = -1;
        this._lastDndY = -1;

        if (targetDev && files && files.length > 0) {
            this._sendFiles(targetDev, files);
        }
    }

    _getDeduplicatedDevices() {
        if (!this._devices || this._devices.length === 0)
            return [];

        const unique = [];
        const scoreDev = (d) => {
            const devId = d.id || d.sender_id;
            return (d.name && d.name !== '<unknown>' ? 1 : 0)
                + (devId && devId !== '0000' ? 1 : 0)
                + (d.brand && d.brand !== 'Unknown' ? 1 : 0);
        };
        const sameDev = (a, b) => {
            const aId = a.id || a.sender_id;
            const bId = b.id || b.sender_id;
            if (a.address && a.address === b.address) return true;
            if (aId && aId !== '0000' && aId === bId) return true;
            if (a.name && a.name !== '<unknown>' && a.name === b.name) {
                return a.brand === b.brand || a.brand === 'Unknown' || b.brand === 'Unknown';
            }
            return false;
        };
        for (const dev of this._devices) {
            const idx = unique.findIndex((e) => sameDev(e, dev));
            if (idx >= 0) {
                if (scoreDev(dev) >= scoreDev(unique[idx]))
                    unique[idx] = dev;
            } else {
                unique.push(dev);
            }
        }
        return unique;
    }

    _openDropDrawer() {
        if (this._dropDrawer)
            return;

        if (this._daemonState === 'idle')
            this._startScan(5);

        this._dropDrawer = new St.BoxLayout({
            vertical: true,
            reactive: true,
            style_class: 'popup-menu-content linudrop-drop-drawer',
            style: 'padding: 10px 12px; spacing: 6px; min-width: 280px;',
        });

        Main.uiGroup.add_child(this._dropDrawer);
        this._populateDropDrawer();
        this._positionDropDrawer();
    }

    _populateDropDrawer() {
        if (!this._dropDrawer)
            return;

        this._clearHoveredDropDevice();
        this._dropDrawer.destroy_all_children();
        this._dropDrawerRows = [];

        const title = new St.Label({
            text: T.title,
            style_class: 'linudrop-title',
            style: 'padding: 2px 6px 4px 6px;',
        });
        this._dropDrawer.add_child(title);

        const devices = this._getDeduplicatedDevices();
        if (devices.length === 0) {
            const empty = new St.Label({
                text: this._proxy?.g_name_owner ? T.noDevices : T.offline,
                style_class: 'linudrop-status',
                style: 'padding: 8px 6px;',
            });
            this._dropDrawer.add_child(empty);
            return;
        }

        for (const dev of devices) {
            const row = new St.BoxLayout({
                reactive: true,
                style_class: 'linudrop-device-box',
                style: 'padding: 8px 10px; border-radius: 8px;',
                x_expand: true,
            });
            const icon = new St.Icon({icon_name: 'phone-symbolic', icon_size: 20});
            row.add_child(icon);

            const textCol = new St.BoxLayout({vertical: true, x_expand: true});
            textCol.add_child(new St.Label({text: dev.name || 'Device'}));
            textCol.add_child(new St.Label({
                text: dev.brand || dev.address,
                style_class: 'linudrop-device-brand',
            }));
            row.add_child(textCol);

            row._delegate = {
                handleDragOver: () => this._onDeviceDragOver(dev, row),
            };

            this._dropDrawer.add_child(row);
            this._dropDrawerRows.push({dev, row});
        }
    }

    _positionDropDrawer() {
        if (!this._dropDrawer)
            return;

        const monitor = Main.layoutManager.primaryMonitor ?? Main.layoutManager.monitors[0];
        const [indX, indY] = this.get_transformed_position();
        const [indW, indH] = this.get_transformed_size();
        const [, natW] = this._dropDrawer.get_preferred_width(-1);
        const drawerW = Math.max(natW, 290);

        let x = Math.round(indX + indW / 2 - drawerW / 2);
        let y = Math.round(indY + indH + 6);
        if (monitor) {
            x = Math.max(monitor.x + 8, Math.min(x, monitor.x + monitor.width - drawerW - 8));
            y = Math.max(monitor.y + Main.layoutManager.panelBox.height + 4, y);
        }
        this._dropDrawer.set_position(x, y);
    }

    _closeDropDrawer() {
        this._dropDrawerRows = [];
        if (this._dropDrawer) {
            try {
                this._dropDrawer.destroy();
            } catch (_e) {}
            this._dropDrawer = null;
        }
    }

    _launchOrActivateWindow() {
        const appSys = Shell.AppSystem.get_default();
        const app = appSys.lookup_app('org.linudrop.App.desktop');
        if (app) {
            const windows = app.get_windows();
            if (windows.length > 0) {
                Main.activateWindow(windows[0]);
                return;
            }
            app.launch(0, -1, Shell.AppLaunchGpu.APP_PREF);
            return;
        }

        const win = global.display.list_all_windows().find(w => {
            const wmClass = (w.get_wm_class() || '').toLowerCase();
            return wmClass.includes('linudrop');
        });
        if (win) {
            Main.activateWindow(win);
            return;
        }

        try {
            const ctx = global.create_app_launch_context(0, -1);
            const appInfo = Gio.AppInfo.create_from_commandline(
                'linudrop',
                'linuDrop',
                Gio.AppInfoCreateFlags.NONE
            );
            appInfo.launch([], ctx);
        } catch (_e) {
            try {
                GLib.spawn_command_line_async('linudrop');
            } catch (_e2) {}
        }
    }

    handleDragOver() {
        if (!this._isFileDndActive())
            return DND.DragMotionResult.CONTINUE;

        this._ensureDndFilesRead();

        if (!this._dropDrawer && !this._dndOpenTimeoutId) {
            this._dndOpenTimeoutId = GLib.timeout_add(
                GLib.PRIORITY_DEFAULT,
                DND_HOVER_OPEN_DELAY_MS,
                () => {
                    this._dndOpenTimeoutId = 0;
                    if (
                        !this._dropDrawer &&
                        this._isFileDndActive() &&
                        this._actorContainsPoint(this, this._lastDndX, this._lastDndY)
                    ) {
                        this._openDropDrawer();
                    }
                    return GLib.SOURCE_REMOVE;
                }
            );
        }
        return DND.DragMotionResult.COPY_DROP;
    }

    _clearHoverTimeout() {
        if (this._hoverTimeoutId) {
            GLib.source_remove(this._hoverTimeoutId);
            this._hoverTimeoutId = 0;
        }
    }

    _buildMenu() {
        // Header row
        const headerItem = new PopupMenu.PopupBaseMenuItem({reactive: false, can_focus: false});
        const headerBox = new St.BoxLayout({style_class: 'linudrop-popup-header', x_expand: true});
        const titleLbl = new St.Label({text: T.title, style_class: 'linudrop-title', x_expand: true, y_align: Clutter.ActorAlign.CENTER});
        headerBox.add_child(titleLbl);

        const scanBtn = new St.Button({label: T.scan, style_class: 'button linudrop-action-btn'});
        scanBtn.connect('clicked', () => this._startScan());
        headerBox.add_child(scanBtn);
        this._scanBtn = scanBtn;

        this._receiveBtn = new St.Button({label: T.receive, style_class: 'button linudrop-action-btn', toggle_mode: true});
        this._receiveBtn.connect('clicked', () => this._toggleReceive());
        headerBox.add_child(this._receiveBtn);

        headerItem.add_child(headerBox);
        this.menu.addMenuItem(headerItem);

        // Status label
        const statusItem = new PopupMenu.PopupBaseMenuItem({reactive: false, can_focus: false});
        this._statusLabel = new St.Label({text: T.ready, style_class: 'linudrop-status'});
        statusItem.add_child(this._statusLabel);
        this.menu.addMenuItem(statusItem);

        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        // Devices section
        this._devicesSection = new PopupMenu.PopupMenuSection();
        this.menu.addMenuItem(this._devicesSection);

        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        // Footer actions
        const settingsItem = new PopupMenu.PopupMenuItem(T.settings);
        settingsItem.connect('activate', () => GLib.spawn_command_line_async('linudrop --settings'));
        this.menu.addMenuItem(settingsItem);

        this._renderDevices();
    }

    _formatStatus(state, msg, prog) {
        const base = translateStatus(msg) || T.ready;
        if (state !== 'idle' && typeof prog === 'number' && prog > 0.0 && prog < 1.0) {
            return `${base} (${Math.round(prog * 100)}%)`;
        }
        return base;
    }

    _initProxy() {
        try {
            this._proxy = new DaemonProxy(
                Gio.DBus.session,
                DBUS_NAME,
                DBUS_PATH,
                (proxy, error) => {
                    if (error) {
                        this._statusLabel.text = T.offline;
                        return;
                    }
                    this._refreshFromDaemon();
                }
            );
            this._signalIds.push(
                this._proxy.connectSignal('DevicesUpdated', (_p, _s, [jsonStr]) => {
                    try {
                        this._devices = JSON.parse(jsonStr);
                        this._renderDevices();
                    } catch (_e) {}
                }),
                this._proxy.connectSignal('StatusChanged', (_p, _s, [state, msg, prog]) => {
                    this._daemonState = state;
                    this._statusLabel.text = this._formatStatus(state, msg, prog);
                    this._updateActionButtons(state);
                }),
                this._proxy.connectSignal('TransferFinished', (_p, _s, [ok, msg]) => {
                    const tr = translateStatus(msg);
                    this._statusLabel.text = tr;
                    Main.notify('linuDrop', tr);
                })
            );
        } catch (_e) {
            this._statusLabel.text = T.offline;
        }
    }

    _refreshFromDaemon() {
        if (!this._proxy || !this._proxy.g_name_owner) {
            this._statusLabel.text = T.offline;
            return;
        }
        this._proxy.GetDevicesJsonRemote(([jsonStr], err) => {
            if (!err && jsonStr) {
                try {
                    this._devices = JSON.parse(jsonStr);
                    this._renderDevices();
                } catch (_e) {}
            }
        });
        this._proxy.GetStatusRemote(([state, msg, p], err) => {
            if (!err) {
                this._daemonState = state;
                this._statusLabel.text = this._formatStatus(state, msg, p);
                this._updateActionButtons(state);
            }
        });
    }

    _updateActionButtons(state) {
        this._daemonState = state;
        const isReceiving = state === 'receiving';
        const isSending = state === 'sending';
        const busy = isSending || isReceiving;

        if (this._scanBtn) {
            this._scanBtn.reactive = !busy;
            this._scanBtn.can_focus = !busy;
        }

        if (isReceiving) {
            this._receiveBtn.checked = true;
            this._receiveBtn.label = T.receiveActive;
            this._receiveBtn.add_style_class_name('linudrop-receive-active');
        } else if (isSending) {
            this._receiveBtn.checked = true;
            this._receiveBtn.label = T.stopActive;
            this._receiveBtn.add_style_class_name('linudrop-receive-active');
        } else {
            this._receiveBtn.checked = false;
            this._receiveBtn.label = T.receive;
            this._receiveBtn.remove_style_class_name('linudrop-receive-active');
        }
    }

    _ensureDaemonRunning(thenCb) {
        if (this._proxy && this._proxy.g_name_owner) {
            thenCb();
            return;
        }
        try {
            GLib.spawn_command_line_async('linudrop-daemon');
            GLib.timeout_add(GLib.PRIORITY_DEFAULT, 900, () => {
                this._refreshFromDaemon();
                thenCb();
                return GLib.SOURCE_REMOVE;
            });
        } catch (e) {
            this._statusLabel.text = `${e}`;
        }
    }

    _startScan(timeoutSecs = 5) {
        this._ensureDaemonRunning(() => {
            this._proxy?.StartScanRemote(timeoutSecs, () => {});
        });
    }

    _toggleReceive() {
        this._ensureDaemonRunning(() => {
            if (this._daemonState === 'sending' || this._daemonState === 'receiving' || !this._receiveBtn.checked) {
                this._proxy?.StopTransferRemote(() => {});
            } else {
                this._proxy?.StartReceiveRemote(() => {});
            }
        });
    }

    _renderDevices() {
        this._devicesSection.removeAll();
        this._devicesSection.box?.destroy_all_children?.();
        const unique = this._getDeduplicatedDevices();
        if (unique.length === 0) {
            const empty = new PopupMenu.PopupMenuItem(
                this._proxy?.g_name_owner ? T.noDevices : T.offline
            );
            empty.connect('activate', () => this._startScan());
            this._devicesSection.addMenuItem(empty);
            if (this._dropDrawer)
                this._populateDropDrawer();
            return;
        }

        if (this._dropDrawer)
            this._populateDropDrawer();

        for (const dev of unique) {
            const item = new PopupMenu.PopupBaseMenuItem({reactive: true});
            const box = new St.BoxLayout({style_class: 'linudrop-device-box', x_expand: true});

            const icon = new St.Icon({icon_name: 'phone-symbolic', icon_size: 20});
            box.add_child(icon);

            const textCol = new St.BoxLayout({vertical: true, x_expand: true});
            textCol.add_child(new St.Label({text: dev.name || 'Device'}));
            textCol.add_child(new St.Label({text: dev.brand || dev.address, style_class: 'linudrop-device-brand'}));
            box.add_child(textCol);

            const pasteBtn = new St.Button({label: T.pasteSend, style_class: 'button linudrop-action-btn'});
            pasteBtn.connect('clicked', () => this._pasteAndSend(dev));
            box.add_child(pasteBtn);

            item.add_child(box);

            // Click row -> paste & send (or open file chooser window if clipboard empty)
            item.connect('activate', () => this._pasteAndSend(dev, true));

            // Allow dropping dragged files directly onto a device row in the popup
            item._delegate = {
                handleDragOver: () => this._onDeviceDragOver(dev, item),
            };

            this._devicesSection.addMenuItem(item);
        }
    }

    _pasteAndSend(dev, fallbackOpenWindow = false) {
        const cb = St.Clipboard.get_default();
        const tryText = () => {
            cb.get_text(St.ClipboardType.CLIPBOARD, (_cb, text) => {
                const paths = parseUriList(text);
                if (paths.length > 0) {
                    this._sendFiles(dev, paths);
                } else if (fallbackOpenWindow) {
                    this.menu.close();
                    GLib.spawn_command_line_async('linudrop');
                } else {
                    this._statusLabel.text = T.clipboardEmpty;
                    Main.notify('linuDrop', T.clipboardEmpty);
                }
            });
        };

        cb.get_content(St.ClipboardType.CLIPBOARD, 'text/uri-list', (_cb, bytes) => {
            if (bytes) {
                const raw = new TextDecoder().decode(bytes.get_data());
                const paths = parseUriList(raw);
                if (paths.length > 0) {
                    this._sendFiles(dev, paths);
                    return;
                }
            }
            tryText();
        });
    }

    _sendFiles(dev, paths) {
        this._statusLabel.text = T.sending;
        this._proxy?.SendFilesRemote(dev.address, paths, () => {});
    }

    destroy() {
        this._clearHoverTimeout();
        this._clearDndOpenTimeout();
        this._clearHoveredDropDevice();
        this._closeDropDrawer();
        if (this._dragMonitor) {
            DND.removeDragMonitor(this._dragMonitor);
            this._dragMonitor = null;
        }
        if (this._xdndEndId && Main.xdndHandler) {
            Main.xdndHandler.disconnect(this._xdndEndId);
            this._xdndEndId = 0;
        }
        if (this._proxy) {
            for (const id of this._signalIds)
                this._proxy.disconnectSignal(id);
        }
        this._signalIds = [];
        super.destroy();
    }
});

export default class LinuDropExtension extends Extension {
    enable() {
        this._indicator = new LinuDropIndicator();
        Main.panel.addToStatusArea(this.uuid, this._indicator);
    }

    disable() {
        this._indicator?.destroy();
        this._indicator = null;
    }
}
