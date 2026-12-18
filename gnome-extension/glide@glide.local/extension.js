// Glide notch: a small black island under the top bar that shows what Glide is doing.
// Talks to the Glide daemon over its Unix socket ({"cmd":"watch"} streams events).

import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import St from 'gi://St';
import Clutter from 'gi://Clutter';
import Pango from 'gi://Pango';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const BARS = 16;
const MAX_TEXT_W = 440;
const MIN_TEXT_W = 120;
const RECONNECT_MS = 2000;
const IDLE_AFTER_MS = 2500;
const NOTICE_MS = 2500;

function socketPath() {
    const dir = GLib.getenv('XDG_RUNTIME_DIR') || `/tmp/glide-${GLib.get_user_name()}`;
    return GLib.build_filenamev([dir, 'glide.sock']);
}

function vbox(props) {
    const b = new St.BoxLayout(props);
    if ('orientation' in b)
        b.orientation = Clutter.Orientation.VERTICAL;
    else
        b.vertical = true;
    return b;
}

function tail(text, n) {
    const t = text.replace(/\s+/g, ' ').trim();
    return t.length <= n ? t : `…${t.slice(t.length - n).replace(/^\S*\s/, '')}`;
}

class Notch {
    constructor() {
        this._state = 'hidden'; // hidden | idle | listening | processing | thinking | confirm | notice
        this._level = 0;
        this._speaking = false;
        this._reply = '';
        this._timers = new Set();
        this._anim = 0;
        this._t = 0;
        this._barH = new Array(BARS).fill(4);

        this.actor = new St.BoxLayout({
            style_class: 'glide-notch',
            reactive: true,
            track_hover: true,
            style: 'spacing: 10px;',
            y_align: Clutter.ActorAlign.START,
        });
        this.actor.set_pivot_point(0.5, 0);

        this._orb = new St.Widget({style_class: 'glide-orb idle', y_align: Clutter.ActorAlign.CENTER});
        this._orb.set_pivot_point(0.5, 0.5);
        this.actor.add_child(this._orb);

        this._bars = new St.BoxLayout({style: 'spacing: 3px;', y_align: Clutter.ActorAlign.CENTER, height: 28});
        this._barActors = [];
        for (let i = 0; i < BARS; i++) {
            const bar = new St.Widget({style_class: 'glide-bar', height: 4, y_align: Clutter.ActorAlign.CENTER});
            this._barActors.push(bar);
            this._bars.add_child(bar);
        }
        this.actor.add_child(this._bars);

        this._textBox = vbox({y_align: Clutter.ActorAlign.CENTER});
        this._main = new St.Label({style_class: 'glide-text'});
        // Up to ~2 lines; the text is pre-trimmed to its tail, so never ellipsize.
        this._main.clutter_text.line_wrap = true;
        this._main.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
        this._main.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
        this._sub = new St.Label({style_class: 'glide-sub'});
        this._sub.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        this._textBox.add_child(this._main);
        this._textBox.add_child(this._sub);
        this.actor.add_child(this._textBox);

        this._buttons = new St.BoxLayout({style: 'spacing: 6px;', y_align: Clutter.ActorAlign.CENTER});
        const no = new St.Button({style_class: 'glide-btn', label: 'No'});
        const yes = new St.Button({style_class: 'glide-btn yes', label: 'Yes'});
        no.connect('clicked', () => this._send({cmd: 'answer', yes: false}));
        yes.connect('clicked', () => this._send({cmd: 'answer', yes: true}));
        this._buttons.add_child(no);
        this._buttons.add_child(yes);
        this.actor.add_child(this._buttons);

        // Voice chip (shown on hover when idle): click for the next voice.
        this._voiceName = '';
        this._chip = new St.Button({style_class: 'glide-chip', y_align: Clutter.ActorAlign.CENTER, track_hover: true});
        this._chip.connect('clicked', () => this._send({cmd: 'voice', name: 'next'}));
        this.actor.add_child(this._chip);

        // Left click: talk (or finish talking). Right click: stop.
        this.actor.connect('button-release-event', (_a, event) => {
            if (this._state === 'confirm' || this._chip.hover)
                return Clutter.EVENT_PROPAGATE;
            this._send({cmd: event.get_button() === 3 ? 'stop' : 'toggle'});
            return Clutter.EVENT_STOP;
        });
        this.actor.connect('notify::hover', () => {
            if (this._state === 'idle')
                this._render();
        });

        Main.layoutManager.addTopChrome(this.actor, {trackFullscreen: true});
        this._monitorsId = Main.layoutManager.connect('monitors-changed', () => this._recenter());
        // Position always follows width, so the notch stays centred while it grows or shrinks.
        this.actor.connect('notify::width', () => this._recenter());
        this.actor.hide();
        this._connect();
    }

    // ---- daemon connection -------------------------------------------------

    _connect() {
        this._cancel = new Gio.Cancellable();
        const client = new Gio.SocketClient();
        client.connect_async(Gio.UnixSocketAddress.new(socketPath()), this._cancel, (c, res) => {
            let conn;
            try {
                conn = c.connect_finish(res);
            } catch (e) {
                if (!this._destroyed)
                    this._later(RECONNECT_MS, () => this._connect(), 'reconnect');
                return;
            }
            this._conn = conn;
            this._write(conn, {cmd: 'watch'});
            this._in = new Gio.DataInputStream({base_stream: conn.get_input_stream(), close_base_stream: true});
            this._readLine();
        });
    }

    _readLine() {
        this._in.read_line_async(GLib.PRIORITY_DEFAULT, this._cancel, (s, res) => {
            let line = null;
            try {
                [line] = s.read_line_finish_utf8(res);
            } catch (e) {
                line = null;
            }
            if (line === null) {
                this._disconnected();
                return;
            }
            try {
                this._onEvent(JSON.parse(line));
            } catch (e) {
                logError(e, 'glide: bad event');
            }
            this._readLine();
        });
    }

    _disconnected() {
        this._conn = null;
        if (this._destroyed)
            return;
        this._setState('hidden');
        this._later(RECONNECT_MS, () => this._connect(), 'reconnect');
    }

    _write(conn, obj) {
        const bytes = new TextEncoder().encode(`${JSON.stringify(obj)}\n`);
        conn.get_output_stream().write_all(bytes, null);
    }

    // One-shot command on its own connection.
    _send(obj) {
        const client = new Gio.SocketClient();
        client.connect_async(Gio.UnixSocketAddress.new(socketPath()), null, (c, res) => {
            try {
                const conn = c.connect_finish(res);
                this._write(conn, obj);
                const input = new Gio.DataInputStream({base_stream: conn.get_input_stream(), close_base_stream: true});
                input.read_line_async(GLib.PRIORITY_DEFAULT, null, (s, r) => {
                    try {
                        s.read_line_finish_utf8(r);
                    } catch (e) {}
                    conn.close(null);
                });
            } catch (e) {
                logError(e, 'glide: command failed');
            }
        });
    }

    // ---- events ------------------------------------------------------------

    _onEvent(ev) {
        switch (ev.type) {
        case 'status':
            this._setState(ev.listening ? 'listening' : ev.busy ? 'thinking' : 'idle');
            break;
        case 'listening':
            if (ev.active) {
                this._main.text = 'Listening…';
                this._sub.text = '';
                this._setState('listening');
            } else if (this._state === 'listening') {
                this._main.text = '…';
                this._setState('processing');
            }
            break;
        case 'voice': {
            const first = !this._voiceName;
            this._voiceName = ev.name;
            this._chip.label = `🔊 ${ev.name[0].toUpperCase()}${ev.name.slice(1)}`;
            if (!first && this._state === 'idle')
                this._render();
            break;
        }
        case 'level':
            this._level = ev.rms;
            break;
        case 'heard':
            this._main.text = `“${tail(ev.text, 90)}”`;
            this._sub.text = `understood in ${ev.stt_ms} ms`;
            this._setState('thinking');
            break;
        case 'turn_started':
            this._reply = '';
            if (this._state !== 'thinking')
                this._main.text = tail(ev.text, 90);
            this._sub.text = 'Thinking…';
            this._setState('thinking');
            break;
        case 'activity':
            this._sub.text = ev.text;
            this._render();
            break;
        case 'assistant_delta':
            this._reply += ev.text;
            this._main.text = tail(this._reply, 120);
            this._sub.text = '';
            this._setState('thinking');
            break;
        case 'speaking':
            this._speaking = ev.active;
            this._render();
            this._maybeIdle();
            break;
        case 'turn_ended':
            if (ev.outcome === 'cancelled') {
                this._sub.text = 'Stopped';
            } else if (ev.outcome.startsWith('error')) {
                this._sub.text = ev.outcome.replace(/^error:\s*/, '');
                this._orbClass('error');
            }
            this._busyDone = true;
            this._maybeIdle();
            break;
        case 'confirm_request':
            this._main.text = ev.question;
            this._sub.text = 'Say yes or no';
            this._setState('confirm');
            break;
        case 'confirm_resolved':
            this._sub.text = ev.approved ? 'Approved' : 'Declined';
            this._setState('thinking');
            break;
        case 'notice':
            this._main.text = ev.text;
            this._sub.text = '';
            this._setState('notice');
            this._later(NOTICE_MS, () => {
                if (this._state === 'notice')
                    this._setState('idle');
            }, 'notice');
            break;
        }
    }

    // Collapse once nothing is happening for a moment.
    _maybeIdle() {
        this._later(IDLE_AFTER_MS, () => {
            if (this._speaking || ['listening', 'processing', 'confirm', 'idle', 'hidden'].includes(this._state))
                return;
            if (!this._busyDone)
                return;
            this._setState('idle');
        }, 'idle');
    }

    // ---- rendering -----------------------------------------------------------

    _setState(s) {
        if (s === 'thinking' && this._state !== 'thinking')
            this._busyDone = false;
        this._state = s;
        this._render();
    }

    _orbClass(c) {
        this._orb.style_class = `glide-orb ${c}`;
    }

    _render() {
        const s = this._state;
        if (s === 'hidden') {
            this.actor.hide();
            this._stopAnim();
            return;
        }
        if (!this.actor.visible) {
            this.actor.show();
            this.actor.opacity = 0;
            this.actor.ease({opacity: 255, duration: 200, mode: Clutter.AnimationMode.EASE_OUT_QUAD});
        }

        const idle = s === 'idle';
        const hoverHint = idle && this.actor.hover;
        this._orbClass({
            idle: 'idle', notice: 'idle', listening: '', processing: 'thinking',
            thinking: this._speaking ? 'speaking' : 'thinking', confirm: 'confirm',
        }[s] ?? '');
        if (this._sub.text.startsWith('Error') && s === 'thinking')
            this._orbClass('error');

        this._bars.visible = s === 'listening' || (s === 'thinking' && this._speaking);
        this._buttons.visible = s === 'confirm';
        this._chip.visible = hoverHint && this._voiceName.length > 0;
        this._textBox.visible = !idle || hoverHint;
        if (hoverHint) {
            this._main.text = 'Glide';
            this._sub.text = 'Click or Super+G to talk · right-click stops';
        }
        this._sub.visible = this._sub.text.length > 0;
        if (s === 'listening')
            this._textBox.visible = true;

        if (idle)
            this.actor.remove_style_class_name('glide-attn');
        else
            this.actor.add_style_class_name('glide-attn');

        // Text width: as wide as needed, within limits.
        if (this._textBox.visible) {
            this._textBox.width = -1;
            this._main.width = -1;
            const [, mainW] = this._main.get_preferred_width(-1);
            const [, subW] = this._sub.visible ? this._sub.get_preferred_width(-1) : [0, 0];
            const w = Math.max(MIN_TEXT_W, Math.min(MAX_TEXT_W, Math.max(mainW, subW)));
            this._main.width = w;
            this._textBox.width = w;
        }

        const from = this.actor.width;
        this.actor.remove_transition('width');
        this.actor.natural_width_set = false;
        this.actor.min_width_set = false;
        const [, natW] = this.actor.get_preferred_width(-1);
        this.actor.width = from;
        this._place(Math.ceil(natW), true);

        if (s === 'listening' || s === 'processing' || s === 'thinking' || s === 'confirm')
            this._startAnim();
        else
            this._stopAnim();
    }

    _recenter() {
        const m = Main.layoutManager.primaryMonitor;
        if (!m)
            return;
        this.actor.set_position(Math.round(m.x + (m.width - this.actor.width) / 2), m.y + Main.panel.height);
    }

    _place(width, animate) {
        this.actor.remove_transition('width');
        if (!animate || !this.actor.visible) {
            this.actor.width = width;
            this._recenter();
            return;
        }
        this.actor.ease({width, duration: 280, mode: Clutter.AnimationMode.EASE_OUT_BACK});
    }

    _startAnim() {
        if (this._anim)
            return;
        this._anim = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 33, () => {
            this._tick();
            return GLib.SOURCE_CONTINUE;
        });
    }

    _stopAnim() {
        if (this._anim) {
            GLib.source_remove(this._anim);
            this._anim = 0;
        }
        this._orb.scale_x = this._orb.scale_y = 1;
    }

    _tick() {
        this._t += 0.033;
        const t = this._t;
        // Orb: breathe; faster while thinking.
        const speed = this._state === 'listening' ? 3 + this._level * 6 : this._speaking ? 5 : 2.4;
        const amp = this._state === 'listening' ? 0.08 + this._level * 0.35 : 0.12;
        const k = 1 + amp * Math.sin(t * speed);
        this._orb.scale_x = this._orb.scale_y = k;

        if (!this._bars.visible)
            return;
        for (let i = 0; i < BARS; i++) {
            const center = 1 - Math.abs(i - (BARS - 1) / 2) / (BARS / 2); // 0 edges → 1 middle
            let target;
            if (this._state === 'listening') {
                const wobble = 0.55 + 0.45 * Math.sin(t * 9 + i * 1.7) * Math.sin(t * 4.3 + i * 0.6);
                // A faint shimmer even in silence, so it always looks alive.
                const lv = Math.max(this._level, 0.14);
                target = 4 + 24 * lv * (0.35 + 0.65 * center) * Math.abs(wobble);
            } else {
                // Speaking: smooth travelling wave.
                const w = Math.sin(t * 6 - i * 0.55) * 0.5 + 0.5;
                target = 4 + 14 * w * (0.4 + 0.6 * center);
            }
            const h = this._barH[i] + (target - this._barH[i]) * 0.45;
            this._barH[i] = h;
            this._barActors[i].height = Math.max(3, Math.round(h));
        }
    }

    _later(ms, fn, key) {
        if (key && this[`_t_${key}`]) {
            GLib.source_remove(this[`_t_${key}`]);
            this._timers.delete(this[`_t_${key}`]);
        }
        const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
            this._timers.delete(id);
            if (key)
                this[`_t_${key}`] = 0;
            fn();
            return GLib.SOURCE_REMOVE;
        });
        this._timers.add(id);
        if (key)
            this[`_t_${key}`] = id;
    }

    destroy() {
        this._destroyed = true;
        this._cancel?.cancel();
        try {
            this._conn?.close(null);
        } catch (e) {}
        this._stopAnim();
        for (const id of this._timers)
            GLib.source_remove(id);
        this._timers.clear();
        Main.layoutManager.disconnect(this._monitorsId);
        this.actor.destroy();
    }
}

export default class GlideExtension extends Extension {
    enable() {
        this._notch = new Notch();
    }

    disable() {
        this._notch?.destroy();
        this._notch = null;
    }
}
