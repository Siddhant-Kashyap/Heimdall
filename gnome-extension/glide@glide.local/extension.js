// Glide notch: a small black island under the top bar that shows what Glide is doing.
// Talks to the Glide daemon over its Unix socket ({"cmd":"watch"} streams events).

import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import St from 'gi://St';
import Clutter from 'gi://Clutter';
import Pango from 'gi://Pango';
import Shell from 'gi://Shell';
import Meta from 'gi://Meta';
import Cairo from 'cairo';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {Desk} from './desk.js';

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

        // Not trackFullscreen: it sets `visible` itself, which un-hides the notch when
        // a window leaves fullscreen even if there is no daemon to show.
        Main.layoutManager.addTopChrome(this.actor);
        this._fullscreenId = global.display.connect('in-fullscreen-changed', () => this._render());
        this._monitorsId = Main.layoutManager.connect('monitors-changed', () => this._recenter());
        // Position always follows width, so the notch stays centred while it grows or shrinks.
        this.actor.connect('notify::width', () => this._recenter());
        this.actor.hide();
        this._hands = new Hands();
        this._handControl = new HandControl(this);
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
            this._write(conn, {cmd: 'watch', hands: true});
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
                const msg = JSON.parse(line);
                if (msg.type === 'rpc')
                    this._handleRpc(msg);
                else if (msg.type === 'hands')
                    this._handControl.update(msg.hands ?? []);
                else
                    this._onEvent(msg);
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

    // ---- hands: requests from the daemon ------------------------------------

    async _handleRpc({id, method, params}) {
        let reply;
        try {
            reply = {cmd: 'rpc_result', id, result: await this._hands.run(method, params ?? {}, this)};
        } catch (e) {
            reply = {cmd: 'rpc_result', id, error: e.message ?? String(e)};
        }
        if (this._conn) {
            try {
                this._write(this._conn, reply);
            } catch (e) {
                logError(e, 'glide: reply failed');
            }
        }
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
        const covered = s === 'idle' && Main.layoutManager.primaryMonitor?.inFullscreen;
        if (s === 'hidden' || covered) {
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
            // The row asks for its height without a width, which gives one line only.
            this._main.height = -1;
            this._main.height = this._main.get_preferred_height(w)[1];
            this._textBox.width = w;
        }

        const from = this.actor.width;
        this.actor.remove_transition('width');
        this.actor.natural_width_set = false;
        this.actor.min_width_set = false;
        const [, natW] = this.actor.get_preferred_width(-1);
        this.actor.width = from;
        // Spare pixels: on HiDPI screens rounding can otherwise cut "Yes" to "Y…".
        this._place(Math.ceil(natW) + 4, true);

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
        global.display.disconnect(this._fullscreenId);
        this._hands.destroy();
        this._handControl.destroy();
        this.actor.destroy();
    }
}

const sleep = ms => new Promise(resolve => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
    resolve();
    return GLib.SOURCE_REMOVE;
}));
const now = () => GLib.get_monotonic_time();

const KEY_NAMES = {
    ctrl: 'Control_L', control: 'Control_L', shift: 'Shift_L', alt: 'Alt_L', super: 'Super_L', meta: 'Super_L',
    win: 'Super_L', enter: 'Return', return: 'Return', esc: 'Escape', escape: 'Escape', tab: 'Tab',
    backspace: 'BackSpace', delete: 'Delete', del: 'Delete', space: 'space', up: 'Up', down: 'Down', left: 'Left',
    right: 'Right', home: 'Home', end: 'End', pageup: 'Page_Up', pagedown: 'Page_Down', insert: 'Insert',
    print: 'Print', menu: 'Menu', plus: 'plus', minus: 'minus',
};

function keyval(name) {
    const n = name.trim().toLowerCase();
    if (KEY_NAMES[n])
        return Clutter[`KEY_${KEY_NAMES[n]}`];
    if (/^f([1-9]|1[0-2])$/.test(n))
        return Clutter[`KEY_F${n.slice(1)}`];
    if ([...name.trim()].length === 1)
        return Clutter.unicode_to_keysym(n.codePointAt(0));
    throw new Error(`unknown key "${name}"`);
}

function isTerminal(app) {
    return /terminal|ptyxis|console|konsole|alacritty|kitty|wezterm|xterm|tilix|terminator|foot|ghostty/i.test(app);
}

const IMMERSIVE_TITLE = 'Glide · Immersive';

/** Normal windows on the current workspace that can be moved, topmost first. */
function desktopWindows() {
    const ws = global.workspace_manager.get_active_workspace();
    const list = global.display.get_tab_list(Meta.TabList.NORMAL_ALL, ws)
        .filter(w => !w.minimized && w.showing_on_its_workspace?.() !== false && w.get_title() !== IMMERSIVE_TITLE);
    return global.display.sort_windows_by_stacking(list).reverse();
}

function isMaximized(w) {
    if (w.is_maximized)
        return w.is_maximized();
    return w.get_maximized?.() === Meta.MaximizeFlags.BOTH;
}

function unmaximize(w) {
    if (w.set_unmaximize_flags)   // Mutter 18+
        w.unmaximize();
    else
        w.unmaximize(Meta.MaximizeFlags.BOTH);
}

function maximize(w) {
    if (w.set_maximize_flags)
        w.maximize();
    else
        w.maximize(Meta.MaximizeFlags.BOTH);
}

/** Window actions shared by hand control and the agent's `window` tool. */
function windowAction(w, action, r = {}) {
    switch (action) {
    case 'focus':
        Main.activateWindow(w);
        break;
    case 'close':
        w.delete(global.get_current_time());
        break;
    case 'minimize':
        w.minimize();
        break;
    case 'maximize':
        maximize(w);
        break;
    case 'restore':
        if (w.minimized)
            w.unminimize();
        if (isMaximized(w))
            unmaximize(w);
        Main.activateWindow(w);
        break;
    case 'move':
        if (isMaximized(w))
            unmaximize(w);
        w.move_frame(true, Math.round(r.x), Math.round(r.y));
        break;
    case 'resize': {
        if (isMaximized(w))
            unmaximize(w);
        const f = w.get_frame_rect();
        w.move_resize_frame(true, Math.round(r.x ?? f.x), Math.round(r.y ?? f.y), Math.round(r.w ?? f.width), Math.round(r.h ?? f.height));
        break;
    }
    default:
        throw new Error(`unknown window action ${action}`);
    }
}

// Hand control on the desktop: the immersive page tracks the hands (in a hidden
// window) and streams them here; this draws cursors over everything and moves,
// resizes, minimizes, closes and maximizes windows. The overlay never takes input.
class HandControl {
    constructor(notch) {
        this._notch = notch;
        this._desk = new Desk();
        this._hands = [];
        this._state = null;
        this._canvas = new St.DrawingArea({reactive: false, visible: false});
        this._canvas.connect('repaint', area => this._paint(area));
        Main.layoutManager.uiGroup.add_child(this._canvas);
        this._fit();
        this._monitorsId = Main.layoutManager.connect('monitors-changed', () => this._fit());
    }

    _fit() {
        const m = Main.layoutManager.primaryMonitor;
        if (!m)
            return;
        this._mon = {x: m.x, y: m.y, w: m.width, h: m.height};
        this._canvas.set_position(m.x, m.y);
        this._canvas.set_size(m.width, m.height);
    }

    update(raw) {
        const m = this._mon;
        if (!m)
            return;
        // Hands arrive normalized to the monitor (0..1).
        this._hands = raw.map(h => ({
            ...h,
            x: m.x + h.x * m.w,
            y: m.y + h.y * m.h,
            tips: (h.tips ?? []).map(([x, y]) => [m.x + x * m.w, m.y + y * m.h]),
        }));
        const wins = desktopWindows();
        const rects = wins.map(w => {
            const f = w.get_frame_rect();
            return {id: w.get_id(), x: f.x, y: f.y, w: f.width, h: f.height};
        });
        const state = this._desk.step(this._hands, rects, m, GLib.get_monotonic_time() / 1000);
        for (const a of state.actions)
            this._do(a, wins);
        this._state = {...state, rects};
        // Front-most so the cursors stay above new windows and menus.
        Main.layoutManager.uiGroup.set_child_above_sibling(this._canvas, null);
        this._canvas.visible = this._hands.length > 0 || !!state.grabbed;
        this._canvas.queue_repaint();
        // If the stream stops (page closed), clear the overlay.
        if (this._idle)
            GLib.source_remove(this._idle);
        this._idle = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 700, () => {
            this._idle = 0;
            this.clear();
            return GLib.SOURCE_REMOVE;
        });
    }

    clear() {
        this._hands = [];
        this._state = null;
        this._desk.reset();
        this._canvas.visible = false;
    }

    _do(a, wins) {
        if (a.type === 'launcher') {
            this._notch._send({cmd: 'immersive', action: 'show'});
            return;
        }
        const w = wins.find(x => x.get_id() === a.id);
        if (!w)
            return;
        try {
            windowAction(w, a.type, a);
        } catch (e) {
            logError(e, 'glide: window action');
        }
    }

    _paint(area) {
        const cr = area.get_context();
        const m = this._mon;
        const st = this._state;
        try {
            cr.setOperator(Cairo.Operator.CLEAR);
            cr.paint();
            cr.setOperator(Cairo.Operator.OVER);
            if (!st || !m)
                return;
            cr.translate(-m.x, -m.y);

            // Glow around hovered / held windows.
            const lit = new Set([...st.hover.values()]);
            if (st.grabbed)
                lit.add(st.grabbed);
            for (const r of st.rects.filter(x => lit.has(x.id))) {
                const held = r.id === st.grabbed;
                for (const [wd, a] of [[10, 0.12], [5, 0.25], [2, 0.9]]) {
                    cr.setLineWidth(wd);
                    cr.setSourceRGBA(held ? 0.61 : 0.37, held ? 0.48 : 0.95, 1, a);
                    roundRect(cr, r.x - 3, r.y - 3, r.w + 6, r.h + 6, 14);
                    cr.stroke();
                }
            }

            // Drop zones while holding a window.
            for (const z of st.zones ?? []) {
                const on = st.activeZone === z.name;
                const [cr_, cg, cb] = z.name === 'close' ? [1, 0.3, 0.38] : z.name === 'minimize' ? [0.37, 0.95, 1] : [0.61, 0.48, 1];
                cr.newPath();   // showText leaves a current point; don't join to it
                cr.arc(z.x, z.y, z.r * (on ? 1.18 : 1), 0, 2 * Math.PI);
                cr.setSourceRGBA(0.02, 0.06, 0.12, on ? 0.85 : 0.6);
                cr.fillPreserve();
                cr.setLineWidth(on ? 4 : 2);
                cr.setSourceRGBA(cr_, cg, cb, on ? 1 : 0.7);
                cr.stroke();
                drawZoneIcon(cr, z, [cr_, cg, cb]);
                cr.selectFontFace('Sans', Cairo.FontSlant.NORMAL, Cairo.FontWeight.BOLD);
                cr.setFontSize(13);
                const ext = cr.textExtents(z.label.toUpperCase());
                cr.moveTo(z.x - ext.width / 2, z.y + z.r + 24);
                cr.setSourceRGBA(1, 1, 1, on ? 1 : 0.75);
                cr.showText(z.label.toUpperCase());
            }

            // Hands: fingertips and a pinch ring.
            for (const h of this._hands) {
                cr.newPath();
                const held = st.grabbed && this._desk.grab && (this._desk.grab.hand === h.id || this._desk.resize?.hand === h.id);
                const [r, g, b] = held ? [0.75, 0.66, 1] : [0.37, 0.95, 1];
                for (const [x, y] of h.tips) {
                    cr.newPath();
                    cr.arc(x, y, 5, 0, 2 * Math.PI);
                    cr.setSourceRGBA(1, 1, 1, 0.85);
                    cr.fill();
                }
                const rad = h.pinching ? 11 : 24;
                for (const [wd, a] of [[9, 0.18], [3, 0.95]]) {
                    cr.newPath();
                    cr.arc(h.x, h.y, rad, 0, 2 * Math.PI);
                    cr.setLineWidth(wd);
                    cr.setSourceRGBA(r, g, b, a);
                    cr.stroke();
                }
                if (h.pinching) {
                    cr.newPath();
                    cr.arc(h.x, h.y, 5, 0, 2 * Math.PI);
                    cr.setSourceRGBA(1, 1, 1, 0.95);
                    cr.fill();
                }
            }
        } finally {
            cr.$dispose();
        }
    }

    destroy() {
        if (this._idle)
            GLib.source_remove(this._idle);
        Main.layoutManager.disconnect(this._monitorsId);
        this._canvas.destroy();
    }
}

function roundRect(cr, x, y, w, h, r) {
    cr.newSubPath();
    cr.arc(x + w - r, y + r, r, -Math.PI / 2, 0);
    cr.arc(x + w - r, y + h - r, r, 0, Math.PI / 2);
    cr.arc(x + r, y + h - r, r, Math.PI / 2, Math.PI);
    cr.arc(x + r, y + r, r, Math.PI, 1.5 * Math.PI);
    cr.closePath();
}

function drawZoneIcon(cr, z, [r, g, b]) {
    const s = 16;
    cr.newPath();
    cr.setSourceRGBA(r, g, b, 1);
    cr.setLineWidth(3.5);
    cr.setLineCap(Cairo.LineCap.ROUND);
    if (z.name === 'close') {
        cr.moveTo(z.x - s, z.y - s); cr.lineTo(z.x + s, z.y + s);
        cr.moveTo(z.x + s, z.y - s); cr.lineTo(z.x - s, z.y + s);
    } else if (z.name === 'minimize') {
        cr.moveTo(z.x - s, z.y + 6); cr.lineTo(z.x + s, z.y + 6);
    } else {
        roundRect(cr, z.x - s, z.y - s + 2, 2 * s, 2 * s - 4, 4);
    }
    cr.stroke();
}

// Glide's eyes and hands inside GNOME Shell. Only the Glide daemon (over its private
// socket) can ask for these.
class Hands {
    run(method, p, notch) {
        switch (method) {
        case 'screenshot': return this.screenshot(p, notch);
        case 'click': return this.click(p);
        case 'move': return this.move(p);
        case 'type': return this.type(p);
        case 'keys': return this.keys(p);
        case 'scroll': return this.scroll(p);
        case 'list_windows': return this.listWindows();
        case 'focus_window': return this.focusWindow(p);
        case 'focused': return this.focused();
        case 'open_app': return this.openApp(p);
        case 'window': return this.window(p);
        case 'immersive_window': return this.immersiveWindow(p);
        default: throw new Error(`unknown method ${method}`);
        }
    }

    _pointer() {
        if (!this._ptr)
            this._ptr = Clutter.get_default_backend().get_default_seat().create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        return this._ptr;
    }

    _keyboard() {
        if (!this._kbd)
            this._kbd = Clutter.get_default_backend().get_default_seat().create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        return this._kbd;
    }

    focused() {
        const w = global.display.focus_window;
        if (!w)
            return {app: '', title: ''};
        const app = Shell.WindowTracker.get_default().get_window_app(w);
        const b = w.get_buffer_rect();
        const f = w.get_frame_rect();
        return {
            app: app?.get_name() ?? w.get_wm_class() ?? '', title: w.get_title() ?? '', id: w.get_id(), pid: w.get_pid(),
            buffer: {x: b.x, y: b.y, width: b.width, height: b.height}, frame: {x: f.x, y: f.y, width: f.width, height: f.height},
        };
    }

    async screenshot({monitor}, notch) {
        const lm = Main.layoutManager;
        const idx = monitor ?? global.display.focus_window?.get_monitor() ?? lm.primaryIndex;
        const m = lm.monitors[idx];
        if (!m)
            throw new Error(`there is no monitor ${idx} (there are ${lm.monitors.length})`);
        const dir = GLib.getenv('XDG_RUNTIME_DIR') || GLib.get_tmp_dir();
        const path = GLib.build_filenamev([dir, `glide-shot-${now()}.png`]);
        const stream = Gio.File.new_for_path(path).replace(null, false, Gio.FileCreateFlags.PRIVATE, null);
        // Keep the notch out of the picture.
        const shown = notch.actor.visible;
        notch.actor.hide();
        try {
            await new Shell.Screenshot().screenshot_area(m.x, m.y, m.width, m.height, stream);
        } finally {
            stream.close(null);
            if (shown)
                notch.actor.show();
        }
        const f = this.focused();
        return {
            path, x: m.x, y: m.y, width: m.width, height: m.height, monitor: idx,
            monitors: lm.monitors.length, focused: f.app ? `${f.app} — ${f.title}` : 'none',
        };
    }

    async click({x, y, button = 'left', clicks = 1}) {
        const b = {left: Clutter.BUTTON_PRIMARY, middle: Clutter.BUTTON_MIDDLE, right: Clutter.BUTTON_SECONDARY}[button];
        if (!b)
            throw new Error(`unknown button ${button}`);
        const p = this._pointer();
        // Arrive like a real pointer (a step short, then on target) and hover a moment,
        // so widgets see the pointer enter before the press.
        await this.move({x, y});
        for (let i = 0; i < Math.min(clicks, 3); i++) {
            p.notify_button(now(), b, Clutter.ButtonState.PRESSED);
            await sleep(25);
            p.notify_button(now(), b, Clutter.ButtonState.RELEASED);
            await sleep(60);
        }
        return {};
    }

    async move({x, y}) {
        const p = this._pointer();
        const [cx, cy] = global.get_pointer();
        p.notify_absolute_motion(now(), cx + (x - cx) * 0.9, cy + (y - cy) * 0.9);
        await sleep(30);
        p.notify_absolute_motion(now(), x, y);
        await sleep(90);
        return {};
    }

    async _tap(kv) {
        const k = this._keyboard();
        k.notify_keyval(now(), kv, Clutter.KeyState.PRESSED);
        await sleep(6);
        k.notify_keyval(now(), kv, Clutter.KeyState.RELEASED);
        await sleep(6);
    }

    async type({text}) {
        // Plain ASCII is typed key by key; anything else is pasted.
        if (/^[\x20-\x7e\n\t]*$/.test(text)) {
            for (const ch of text) {
                const kv = ch === '\n' ? Clutter.KEY_Return : ch === '\t' ? Clutter.KEY_Tab : Clutter.unicode_to_keysym(ch.codePointAt(0));
                await this._tap(kv);
            }
            return {method: 'keys'};
        }
        St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, text);
        await sleep(50);
        await this.keys({keys: isTerminal(this.focused().app) ? 'ctrl+shift+v' : 'ctrl+v'});
        return {method: 'paste'};
    }

    async keys({keys}) {
        const parts = keys.split('+').filter(s => s.length > 0);
        const kvs = parts.map(keyval);
        const k = this._keyboard();
        for (const kv of kvs) {
            k.notify_keyval(now(), kv, Clutter.KeyState.PRESSED);
            await sleep(15);
        }
        for (const kv of kvs.reverse()) {
            k.notify_keyval(now(), kv, Clutter.KeyState.RELEASED);
            await sleep(15);
        }
        return {};
    }

    async scroll({x, y, direction = 'down', amount = 5}) {
        const dir = {up: Clutter.ScrollDirection.UP, down: Clutter.ScrollDirection.DOWN,
            left: Clutter.ScrollDirection.LEFT, right: Clutter.ScrollDirection.RIGHT}[direction];
        if (dir === undefined)
            throw new Error(`unknown direction ${direction}`);
        const p = this._pointer();
        p.notify_absolute_motion(now(), x, y);
        await sleep(30);
        for (let i = 0; i < Math.min(amount, 30); i++) {
            p.notify_discrete_scroll(now(), dir, Clutter.ScrollSource.WHEEL);
            await sleep(20);
        }
        return {};
    }

    listWindows() {
        const tracker = Shell.WindowTracker.get_default();
        return global.display.get_tab_list(Meta.TabList.NORMAL_ALL, null).map(w => ({
            id: w.get_id(),
            app: tracker.get_window_app(w)?.get_name() ?? w.get_wm_class() ?? '',
            title: w.get_title() ?? '',
            focused: w.has_focus(),
            minimized: w.minimized,
            monitor: w.get_monitor(),
        }));
    }

    focusWindow({id}) {
        const w = global.display.get_tab_list(Meta.TabList.NORMAL_ALL, null).find(x => x.get_id() === id);
        if (!w)
            throw new Error(`no window with id ${id}`);
        Main.activateWindow(w);
        return {title: w.get_title() ?? ''};
    }

    /** The agent's window tool: find a window by id, title or app name, then act on it. */
    window({window: query, action, x, y, width, height}) {
        const all = global.display.get_tab_list(Meta.TabList.NORMAL_ALL, null).filter(w => w.get_title() !== IMMERSIVE_TITLE);
        const tracker = Shell.WindowTracker.get_default();
        let w;
        if (query === undefined || query === null || query === '') {
            w = global.display.focus_window;
        } else if (typeof query === 'number' || /^\d+$/.test(String(query))) {
            w = all.find(x => x.get_id() === Number(query));
        } else {
            const q = String(query).toLowerCase();
            const app = x => (tracker.get_window_app(x)?.get_name() ?? x.get_wm_class() ?? '').toLowerCase();
            w = all.find(x => app(x) === q) ?? all.find(x => app(x).includes(q)) ?? all.find(x => (x.get_title() ?? '').toLowerCase().includes(q));
        }
        if (!w)
            throw new Error(`no window matches "${query}"`);
        const name = `${tracker.get_window_app(w)?.get_name() ?? ''} — ${w.get_title() ?? ''}`;
        windowAction(w, action, {x, y, w: width, h: height});
        const f = w.get_frame_rect();
        const m = Main.layoutManager.monitors[w.get_monitor()] ?? Main.layoutManager.primaryMonitor;
        return {
            window: name, action,
            frame: {x: f.x, y: f.y, width: f.width, height: f.height},
            screen: {x: m.x, y: m.y, width: m.width, height: m.height},
        };
    }

    /** Shows the immersive launcher (full screen, focused) or tucks it away. */
    immersiveWindow({show}) {
        const w = global.display.get_tab_list(Meta.TabList.NORMAL_ALL, null).find(x => x.get_title() === IMMERSIVE_TITLE)
            ?? global.get_window_actors().map(a => a.meta_window).find(x => x.get_title() === IMMERSIVE_TITLE);
        if (!w)
            return {found: false};
        if (show) {
            if (w.minimized)
                w.unminimize();
            Main.activateWindow(w);
        } else {
            w.minimize();
        }
        return {found: true};
    }

    openApp({name}) {
        const q = name.trim().toLowerCase();
        const sys = Shell.AppSystem.get_default();
        const infos = sys.get_installed().filter(i => i.should_show());
        const score = i => {
            const n = (i.get_name() ?? '').toLowerCase();
            const id = (i.get_id() ?? '').toLowerCase().replace(/\.desktop$/, '');
            if (n === q || id === q)
                return 4;
            if (n.startsWith(q) || id.split(/[._-]/).includes(q))
                return 3;
            if (n.includes(q) || id.includes(q))
                return 2;
            const kw = (i.get_keywords?.() ?? []).map(k => k.toLowerCase());
            return kw.includes(q) ? 1 : 0;
        };
        const best = infos.map(i => [score(i), i]).filter(([sc]) => sc > 0).sort((a, b) => b[0] - a[0])[0];
        if (!best)
            throw new Error(`no installed app matches "${name}"`);
        const app = sys.lookup_app(best[1].get_id());
        if (!app)
            throw new Error(`could not open ${best[1].get_name()}`);
        app.activate();
        return {name: app.get_name()};
    }

    destroy() {
        this._ptr = null;
        this._kbd = null;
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
