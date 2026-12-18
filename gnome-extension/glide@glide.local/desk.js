// Glide hand control on the desktop: grab windows, move them, resize them with two
// hands, and drop them on Minimize / Close / Maximize. Pure logic (no GNOME imports)
// so it can be tested in Node: see desk.test.mjs.
//
// Input each frame:
//   hands:   [{id, x, y, pinching, pinchStart, pinchEnd, openPalm}] in screen pixels
//   windows: [{id, x, y, w, h}] topmost first (frame rects)
//   screen:  {x, y, w, h} of the monitor the hands map to
// Output: {actions, hover: Map(handId → windowId), zones|null, activeZone, grabbed}

export const MIN_W = 360;
export const MIN_H = 240;

const inRect = (p, r) => p.x >= r.x && p.x < r.x + r.w && p.y >= r.y && p.y < r.y + r.h;
const dist = (a, b) => Math.hypot(a.x - b.x, a.y - b.y);
const mid = (a, b) => ({x: (a.x + b.x) / 2, y: (a.y + b.y) / 2});

/** The drop targets shown while a window is held, along the bottom of the screen. */
export function zonesFor(screen) {
    const y = screen.y + screen.h - 120, cx = screen.x + screen.w / 2, r = 62;
    return [
        {name: 'minimize', label: 'Minimize', x: cx - 190, y, r},
        {name: 'close', label: 'Close', x: cx, y, r},
        {name: 'maximize', label: 'Maximize', x: cx + 190, y, r},
    ];
}

export function zoneAt(p, zones) {
    return zones.find(z => Math.hypot(p.x - z.x, p.y - z.y) < z.r * 1.25) ?? null;
}

export class Desk {
    constructor({launcherHoldMs = 1000, lostMs = 500} = {}) {
        this.launcherHoldMs = launcherHoldMs;
        this.lostMs = lostMs;
        this.grab = null;      // {id, hand, dx, dy, rect, lastSeen}
        this.resize = null;    // {hand, d0, m0, rect0}
        this.palmsSince = null;
    }

    reset() {
        this.grab = null;
        this.resize = null;
        this.palmsSince = null;
    }

    step(hands, windows, screen, t) {
        const actions = [];
        const byId = new Map(hands.map(h => [h.id, h]));
        const hover = new Map();
        const zones = zonesFor(screen);
        let activeZone = null;

        const g = this.grab;
        if (g) {
            const win = windows.find(w => w.id === g.id);
            if (!win) {
                this.reset();   // the window went away
                return {actions, hover, zones: null, activeZone, grabbed: null};
            }
            let holder = byId.get(g.hand);
            if (!holder) {
                if (t - g.lastSeen > this.lostMs)
                    this.reset();
                return {actions, hover, zones: this.grab ? zones : null, activeZone, grabbed: this.grab?.id ?? null};
            }
            g.lastSeen = t;

            // A second hand pinches while holding: two-handed resize.
            const other = hands.find(h => h.id !== g.hand);
            if (!this.resize && other?.pinchStart && holder.pinching) {
                this.resize = {hand: other.id, d0: Math.max(dist(holder, other), 40), m0: mid(holder, other), rect0: {...g.rect}};
            }
            const r = this.resize;
            const second = r && byId.get(r.hand);
            if (r && second?.pinching && holder.pinching) {
                const s = dist(holder, second) / r.d0;
                const m = mid(holder, second);
                const w = Math.max(MIN_W, Math.min(screen.w, r.rect0.w * s));
                const h = Math.max(MIN_H, Math.min(screen.h, r.rect0.h * s));
                const cx = r.rect0.x + r.rect0.w / 2 + (m.x - r.m0.x);
                const cy = r.rect0.y + r.rect0.h / 2 + (m.y - r.m0.y);
                g.rect = {x: Math.round(cx - w / 2), y: Math.round(cy - h / 2), w: Math.round(w), h: Math.round(h)};
                actions.push({type: 'resize', id: g.id, ...g.rect});
                return {actions, hover, zones: null, activeZone, grabbed: g.id};
            }
            if (r) {
                // One hand let go: keep moving with whichever hand still pinches.
                this.resize = null;
                if (!holder.pinching && second?.pinching) {
                    g.hand = second.id;
                    holder = second;
                }
                g.dx = holder.x - g.rect.x;
                g.dy = holder.y - g.rect.y;
                if (!holder.pinching) {
                    this.grab = null;
                    return {actions, hover, zones: null, activeZone, grabbed: null};
                }
            }

            activeZone = zoneAt(holder, zones)?.name ?? null;
            if (holder.pinching) {
                g.rect = {...g.rect, x: Math.round(holder.x - g.dx), y: Math.round(holder.y - g.dy)};
                actions.push({type: 'move', id: g.id, x: g.rect.x, y: g.rect.y});
                return {actions, hover, zones, activeZone, grabbed: g.id};
            }
            // Released.
            if (activeZone)
                actions.push({type: activeZone, id: g.id});
            this.grab = null;
            return {actions, hover, zones: null, activeZone: null, grabbed: null};
        }

        for (const h of hands) {
            const w = windows.find(win => inRect(h, win));
            if (w)
                hover.set(h.id, w.id);
            if (h.pinchStart && w && !this.grab) {
                this.grab = {id: w.id, hand: h.id, dx: h.x - w.x, dy: h.y - w.y, rect: {x: w.x, y: w.y, w: w.w, h: w.h}, lastSeen: t};
                actions.push({type: 'focus', id: w.id});
            }
        }
        if (this.grab)
            return {actions, hover, zones, activeZone, grabbed: this.grab.id};

        // Both palms open and held: bring the launcher back.
        if (hands.length >= 2 && hands.every(h => h.openPalm)) {
            this.palmsSince ??= t;
            if (t - this.palmsSince >= this.launcherHoldMs) {
                this.palmsSince = null;
                actions.push({type: 'launcher'});
            }
        } else {
            this.palmsSince = null;
        }
        return {actions, hover, zones: null, activeZone, grabbed: null};
    }
}
