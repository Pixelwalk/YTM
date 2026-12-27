import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import * as Slider from 'resource:///org/gnome/shell/ui/slider.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const BUS_NAME = 'org.mpris.MediaPlayer2.io.github.pixelwalk.ytm';
const OBJECT_PATH = '/org/mpris/MediaPlayer2';
const ROOT_IFACE = 'org.mpris.MediaPlayer2';
const PLAYER_IFACE = 'org.mpris.MediaPlayer2.Player';
const DEFAULT_TRACK_ID = '/io/github/pixelwalk/ytm/Track';
const ICON_NAME = 'audio-x-generic-symbolic';
const DEFAULT_TITLE = 'YouTube Music';

function formatTimeUs(microseconds) {
    const totalSeconds = Math.max(0, Math.floor(microseconds / 1000000));
    const minutes = Math.floor(totalSeconds / 60);
    const seconds = totalSeconds % 60;
    return `${String(minutes).padStart(2, '0')}:${String(seconds).padStart(2, '0')}`;
}

export default class YtmIndicatorExtension extends Extension {
    enable() {
        this._watchId = 0;
        this._proxy = null;
        this._proxySignalId = 0;
        this._menuSignalId = 0;
        this._pollTimeoutId = 0;
        this._cancellable = new Gio.Cancellable();

        this._durationUs = 0;
        this._positionUs = 0;
        this._trackId = DEFAULT_TRACK_ID;
        this._isPlaying = false;
        this._canSeek = false;
        this._isDragging = false;

        this._indicator = new PanelMenu.Button(0.0, DEFAULT_TITLE, false);
        this._icon = new St.Icon({
            icon_name: ICON_NAME,
            style_class: 'system-status-icon',
        });
        this._indicator.add_child(this._icon);

        this._buildMenu();

        this._menuSignalId = this._indicator.menu.connect(
            'open-state-changed',
            (_menu, isOpen) => this._onMenuOpenChanged(isOpen)
        );

        // Hidden until org.mpris.MediaPlayer2.io.github.pixelwalk.ytm is on the bus.
        this._indicator.hide();
        Main.panel.addToStatusArea(this.uuid, this._indicator);

        this._watchId = Gio.bus_watch_name(
            Gio.BusType.SESSION,
            BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            () => this._onNameAppeared(),
            () => this._onNameVanished()
        );
    }

    _buildMenu() {
        const cardItem = new PopupMenu.PopupBaseMenuItem({
            reactive: false,
            can_focus: false,
        });

        const card = new St.BoxLayout({
            orientation: Clutter.Orientation.VERTICAL,
            style_class: 'ytm-panel-card',
            x_expand: true,
        });

        // 1. Track title & artist
        const trackBox = new St.BoxLayout({
            orientation: Clutter.Orientation.VERTICAL,
            style_class: 'ytm-track-box',
            x_expand: true,
        });

        this._titleLabel = new St.Label({
            text: DEFAULT_TITLE,
            style_class: 'ytm-track-title',
            x_expand: true,
        });
        this._titleLabel.clutter_text.ellipsize = Pango.EllipsizeMode.END;

        this._artistLabel = new St.Label({
            text: 'Not playing',
            style_class: 'ytm-track-artist',
            x_expand: true,
        });
        this._artistLabel.clutter_text.ellipsize = Pango.EllipsizeMode.END;

        trackBox.add_child(this._titleLabel);
        trackBox.add_child(this._artistLabel);
        card.add_child(trackBox);

        // 2. Interactive seek slider + mm:ss labels
        const progressBox = new St.BoxLayout({
            orientation: Clutter.Orientation.VERTICAL,
            style_class: 'ytm-progress-box',
            x_expand: true,
        });

        this._slider = new Slider.Slider(0);
        this._slider.add_style_class_name('ytm-seek-slider');
        this._slider.reactive = false;

        this._slider.connect('drag-begin', () => {
            this._isDragging = true;
        });
        this._slider.connect('notify::value', () => {
            if (this._isDragging && this._durationUs > 0) {
                const targetUs = Math.round(this._slider.value * this._durationUs);
                this._timeLabel.text = `${formatTimeUs(targetUs)} / ${formatTimeUs(this._durationUs)}`;
            }
        });
        this._slider.connect('drag-end', () => {
            this._isDragging = false;
            this._seekToSlider();
        });

        const timeRow = new St.BoxLayout({
            style_class: 'ytm-time-row',
            x_expand: true,
        });
        this._timeLabel = new St.Label({
            text: '00:00 / 00:00',
            style_class: 'ytm-time-label',
            x_expand: true,
            x_align: Clutter.ActorAlign.START,
        });
        timeRow.add_child(this._timeLabel);

        progressBox.add_child(this._slider);
        progressBox.add_child(timeRow);
        card.add_child(progressBox);

        // 3. Horizontal icon-button row
        const controlsRow = new St.BoxLayout({
            style_class: 'ytm-controls-row',
            x_align: Clutter.ActorAlign.CENTER,
        });

        const prevBtn = this._makeIconButton('media-skip-backward-symbolic', 'ytm-ctrl-btn', () =>
            this._callMethod(PLAYER_IFACE, 'Previous')
        );

        this._playPauseIcon = new St.Icon({
            icon_name: 'media-playback-start-symbolic',
            icon_size: 18,
        });
        this._playPauseBtn = new St.Button({
            style_class: 'ytm-play-btn',
            can_focus: true,
            child: this._playPauseIcon,
        });
        this._playPauseBtn.connect('clicked', () =>
            this._callMethod(PLAYER_IFACE, 'PlayPause')
        );

        const nextBtn = this._makeIconButton('media-skip-forward-symbolic', 'ytm-ctrl-btn', () =>
            this._callMethod(PLAYER_IFACE, 'Next')
        );

        controlsRow.add_child(prevBtn);
        controlsRow.add_child(this._playPauseBtn);
        controlsRow.add_child(nextBtn);
        card.add_child(controlsRow);

        cardItem.add_child(card);
        this._indicator.menu.addMenuItem(cardItem);
        this._indicator.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        // 4. Footer actions
        const openItem = new PopupMenu.PopupMenuItem('Open Full Player');
        openItem.connect('activate', () => this._callMethod(ROOT_IFACE, 'Raise'));
        this._indicator.menu.addMenuItem(openItem);

        const quitItem = new PopupMenu.PopupMenuItem('Quit');
        quitItem.connect('activate', () => this._callMethod(ROOT_IFACE, 'Quit'));
        this._indicator.menu.addMenuItem(quitItem);
    }

    _makeIconButton(iconName, styleClass, onClick) {
        const icon = new St.Icon({
            icon_name: iconName,
            icon_size: 16,
        });
        const btn = new St.Button({
            style_class: styleClass,
            can_focus: true,
            child: icon,
        });
        btn.connect('clicked', onClick);
        return btn;
    }

    disable() {
        this._stopPolling();

        if (this._cancellable) {
            this._cancellable.cancel();
            this._cancellable = null;
        }

        if (this._watchId) {
            Gio.bus_unwatch_name(this._watchId);
            this._watchId = 0;
        }

        this._clearProxy();

        if (this._indicator) {
            if (this._menuSignalId) {
                this._indicator.menu.disconnect(this._menuSignalId);
                this._menuSignalId = 0;
            }
            this._indicator.destroy();
            this._indicator = null;
        }

        this._icon = null;
        this._titleLabel = null;
        this._artistLabel = null;
        this._slider = null;
        this._timeLabel = null;
        this._playPauseBtn = null;
        this._playPauseIcon = null;
    }

    _onNameAppeared() {
        this._clearProxy();

        Gio.DBusProxy.new_for_bus(
            Gio.BusType.SESSION,
            Gio.DBusProxyFlags.NONE,
            null,
            BUS_NAME,
            OBJECT_PATH,
            PLAYER_IFACE,
            this._cancellable,
            (_source, res) => {
                let proxy;
                try {
                    proxy = Gio.DBusProxy.new_for_bus_finish(res);
                } catch (e) {
                    if (!e.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        console.warn(`[ytm-indicator] Failed to create MPRIS proxy: ${e}`);
                    return;
                }

                if (!this._indicator)
                    return;

                this._proxy = proxy;
                this._proxySignalId = this._proxy.connect(
                    'g-properties-changed',
                    () => this._syncFromProxy()
                );
                this._syncFromProxy();
                this._refreshPosition();
                this._indicator.show();
            }
        );
    }

    _onNameVanished() {
        this._stopPolling();
        this._clearProxy();
        this._durationUs = 0;
        this._positionUs = 0;
        this._isPlaying = false;
        this._canSeek = false;

        if (this._titleLabel)
            this._titleLabel.text = DEFAULT_TITLE;
        if (this._artistLabel)
            this._artistLabel.text = 'Not playing';
        if (this._playPauseIcon)
            this._playPauseIcon.icon_name = 'media-playback-start-symbolic';
        if (this._slider) {
            this._slider.value = 0;
            this._slider.reactive = false;
        }
        if (this._timeLabel)
            this._timeLabel.text = '00:00 / 00:00';
        if (this._indicator)
            this._indicator.hide();
    }

    _clearProxy() {
        if (this._proxy && this._proxySignalId) {
            this._proxy.disconnect(this._proxySignalId);
            this._proxySignalId = 0;
        }
        this._proxy = null;
    }

    _onMenuOpenChanged(isOpen) {
        if (isOpen && this._proxy) {
            this._refreshPosition();
            this._startPolling();
        } else {
            this._stopPolling();
        }
    }

    _startPolling() {
        if (this._pollTimeoutId)
            return;
        this._pollTimeoutId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 1, () => {
            if (!this._indicator || !this._indicator.menu.isOpen || !this._proxy) {
                this._pollTimeoutId = 0;
                return GLib.SOURCE_REMOVE;
            }
            if (this._isPlaying && !this._isDragging)
                this._refreshPosition();
            return GLib.SOURCE_CONTINUE;
        });
    }

    _stopPolling() {
        if (this._pollTimeoutId) {
            GLib.Source.remove(this._pollTimeoutId);
            this._pollTimeoutId = 0;
        }
    }

    _syncFromProxy() {
        if (!this._proxy || !this._titleLabel || !this._artistLabel || !this._playPauseIcon)
            return;

        const statusVar = this._proxy.get_cached_property('PlaybackStatus');
        const status = statusVar ? statusVar.deep_unpack() : 'Stopped';
        this._isPlaying = status === 'Playing';
        this._playPauseIcon.icon_name = this._isPlaying
            ? 'media-playback-pause-symbolic'
            : 'media-playback-start-symbolic';

        const canSeekVar = this._proxy.get_cached_property('CanSeek');
        this._canSeek = canSeekVar ? Boolean(canSeekVar.deep_unpack()) : false;

        const metaVar = this._proxy.get_cached_property('Metadata');
        const meta = metaVar ? metaVar.recursiveUnpack() : {};

        const title = typeof meta['xesam:title'] === 'string' && meta['xesam:title'].length > 0
            ? meta['xesam:title']
            : DEFAULT_TITLE;
        const artists = Array.isArray(meta['xesam:artist']) ? meta['xesam:artist'] : [];
        const artist = artists.filter(a => typeof a === 'string' && a.length > 0).join(', ');

        this._titleLabel.text = title;
        this._artistLabel.text = artist || (title === DEFAULT_TITLE ? 'Not playing' : '');

        if (typeof meta['mpris:trackid'] === 'string' && meta['mpris:trackid'].startsWith('/'))
            this._trackId = meta['mpris:trackid'];
        else
            this._trackId = DEFAULT_TRACK_ID;

        const lengthVal = Number(meta['mpris:length'] ?? 0);
        this._durationUs = Number.isFinite(lengthVal) && lengthVal > 0 ? lengthVal : 0;

        this._updateProgressUi();
    }

    _updateProgressUi() {
        if (!this._slider || !this._timeLabel || this._isDragging)
            return;

        if (this._durationUs > 0) {
            const clamped = Math.max(0, Math.min(this._positionUs, this._durationUs));
            this._slider.reactive = this._canSeek;
            this._slider.value = clamped / this._durationUs;
            this._timeLabel.text = `${formatTimeUs(clamped)} / ${formatTimeUs(this._durationUs)}`;
        } else {
            this._slider.reactive = false;
            this._slider.value = 0;
            this._timeLabel.text = '00:00 / 00:00';
        }
    }

    _refreshPosition() {
        if (!this._proxy)
            return;

        Gio.DBus.session.call(
            BUS_NAME,
            OBJECT_PATH,
            'org.freedesktop.DBus.Properties',
            'Get',
            new GLib.Variant('(ss)', [PLAYER_IFACE, 'Position']),
            null,
            Gio.DBusCallFlags.NONE,
            -1,
            this._cancellable,
            (conn, res) => {
                let reply;
                try {
                    reply = conn.call_finish(res);
                } catch (e) {
                    if (!e.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        return;
                    return;
                }
                const inner = reply.get_child_value(0).get_variant();
                const posUs = Number(inner.deep_unpack());
                if (Number.isFinite(posUs) && posUs >= 0) {
                    this._positionUs = posUs;
                    this._updateProgressUi();
                }
            }
        );
    }

    _seekToSlider() {
        if (!this._canSeek || this._durationUs <= 0)
            return;

        const targetUs = Math.max(
            0,
            Math.min(this._durationUs, Math.round(this._slider.value * this._durationUs))
        );
        this._positionUs = targetUs;
        this._updateProgressUi();

        Gio.DBus.session.call(
            BUS_NAME,
            OBJECT_PATH,
            PLAYER_IFACE,
            'SetPosition',
            new GLib.Variant('(ox)', [this._trackId, targetUs]),
            null,
            Gio.DBusCallFlags.NONE,
            -1,
            null,
            (conn, res) => {
                try {
                    conn.call_finish(res);
                } catch (e) {
                    console.warn(`[ytm-indicator] SetPosition failed: ${e}`);
                }
            }
        );
    }

    _callMethod(iface, method) {
        Gio.DBus.session.call(
            BUS_NAME,
            OBJECT_PATH,
            iface,
            method,
            null,
            null,
            Gio.DBusCallFlags.NONE,
            -1,
            null,
            (conn, res) => {
                try {
                    conn.call_finish(res);
                } catch (e) {
                    console.warn(`[ytm-indicator] D-Bus call ${iface}.${method} failed: ${e}`);
                }
            }
        );
    }
}
