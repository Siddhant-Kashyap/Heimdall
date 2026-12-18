// Glide immersive mode: hand-gesture logic. Pure functions and small state machines,
// no DOM, so they can be unit-tested with synthetic landmarks (see gestures.test.mjs).
//
// Landmarks follow MediaPipe Hands: 0 wrist; thumb 1-4; index 5-8; middle 9-12;
// ring 13-16; pinky 17-20. Coordinates are already mapped to screen space (pixels).

export const dist = (a, b) => Math.hypot(a.x - b.x, a.y - b.y);
export const clamp01 = v => Math.max(0, Math.min(1, v));

/** Palm length (wrist → middle knuckle): the yardstick for everything else. */
export function handSize(lm) {
    return Math.max(dist(lm[0], lm[9]), 1e-6);
}

/** Thumb-tip to index-tip distance in palm lengths: ~0.1 pinched, ~1.2 spread wide. */
export function pinchRatio(lm) {
    return dist(lm[4], lm[8]) / handSize(lm);
}

/** How many of index/middle/ring/pinky are stretched out. */
export function extendedCount(lm) {
    let n = 0;
    for (const [tip, pip] of [[8, 6], [12, 10], [16, 14], [20, 18]]) {
        if (dist(lm[tip], lm[0]) > dist(lm[pip], lm[0]) * 1.12)
            n++;
    }
    return n;
}

/** The point between thumb and index tips: where a pinch "holds" things. */
export function pinchPoint(lm) {
    return {x: (lm[4].x + lm[8].x) / 2, y: (lm[4].y + lm[8].y) / 2};
}

/** 0 = fingers together/curled, 1 = hand spread wide open. */
export function spread(lm) {
    const fingers = extendedCount(lm) / 4;
    const thumbIndex = clamp01((pinchRatio(lm) - 0.45) / 0.6);
    return clamp01(thumbIndex * (0.4 + 0.6 * fingers));
}

export function isOpenPalm(lm) {
    return extendedCount(lm) === 4 && pinchRatio(lm) > 0.75;
}

/** Per-hand pinch tracking with hysteresis and cursor smoothing. */
export class HandState {
    constructor({pinchOn = 0.3, pinchOff = 0.45, smoothing = 0.45} = {}) {
        Object.assign(this, {pinchOn, pinchOff, smoothing});
        this.pinching = false;
        this.cursor = null;
    }

    update(lm) {
        const ratio = pinchRatio(lm);
        const was = this.pinching;
        if (!was && ratio < this.pinchOn)
            this.pinching = true;
        else if (was && ratio > this.pinchOff)
            this.pinching = false;
        const p = pinchPoint(lm);
        this.cursor = this.cursor
            ? {x: this.cursor.x + (p.x - this.cursor.x) * (1 - this.smoothing), y: this.cursor.y + (p.y - this.cursor.y) * (1 - this.smoothing)}
            : p;
        return {
            cursor: this.cursor,
            pinching: this.pinching,
            pinchStart: !was && this.pinching,
            pinchEnd: was && !this.pinching,
            spread: spread(lm),
            openPalm: isOpenPalm(lm),
            size: handSize(lm),
        };
    }
}

/**
 * Grab → expand → open. Pinch an orb to pick it up; it follows your hand. Then open
 * your fingers wide: the orb grows with your spread, and opens once fully spread.
 * Let it go limp (or lose the hand) to drop it back. Two open palms held = exit.
 */
export class Interaction {
    constructor(orbs, {openHoldMs = 160, dropAfterMs = 1600, lostMs = 700, exitHoldMs = 1200} = {}) {
        this.orbs = orbs; // [{id, x, y, r}]
        Object.assign(this, {openHoldMs, dropAfterMs, lostMs, exitHoldMs});
        this.grab = null; // {id, hand, since, released, lastSeen, fullSince, limpSince}
        this.palmsSince = null;
        this.hover = null;
    }

    orbAt(p) {
        let best = null;
        for (const o of this.orbs) {
            const d = Math.hypot(o.x - p.x, o.y - p.y);
            if (d < o.r * 1.35 && (!best || d < best.d))
                best = {o, d};
        }
        return best?.o ?? null;
    }

    /** hands: [{cursor, pinching, pinchStart, pinchEnd, spread, openPalm}] (index = hand id). */
    step(hands, t) {
        const events = [];
        this.hover = null;

        if (!this.grab) {
            hands.forEach((h, i) => {
                if (!h)
                    return;
                const o = this.orbAt(h.cursor);
                if (o)
                    this.hover = o.id;
                if (h.pinchStart && o && !this.grab) {
                    this.grab = {id: o.id, hand: i, since: t, released: false, lastSeen: t, fullSince: null, limpSince: null};
                    events.push({type: 'grab', id: o.id});
                }
            });
            // Exit: both palms open and held, nothing grabbed.
            const palms = hands.filter(h => h && h.openPalm).length;
            if (palms >= 2) {
                this.palmsSince ??= t;
                if (t - this.palmsSince >= this.exitHoldMs) {
                    this.palmsSince = null;
                    events.push({type: 'exit'});
                }
            } else {
                this.palmsSince = null;
            }
            return events;
        }

        const g = this.grab;
        const h = hands[g.hand];
        if (!h) {
            if (t - g.lastSeen > this.lostMs) {
                events.push({type: 'drop', id: g.id});
                this.grab = null;
            }
            return events;
        }
        g.lastSeen = t;
        events.push({type: 'move', id: g.id, x: h.cursor.x, y: h.cursor.y});
        if (h.pinching) {
            g.released = false;
            g.fullSince = null;
            g.limpSince = null;
            events.push({type: 'expand', id: g.id, amount: 0});
            return events;
        }
        g.released = true;
        const amount = h.spread;
        events.push({type: 'expand', id: g.id, amount});
        if (amount >= 0.98) {
            g.fullSince ??= t;
            if (t - g.fullSince >= this.openHoldMs) {
                events.push({type: 'open', id: g.id});
                this.grab = null;
                return events;
            }
        } else {
            g.fullSince = null;
        }
        if (amount < 0.25) {
            g.limpSince ??= t;
            if (t - g.limpSince >= this.dropAfterMs) {
                events.push({type: 'drop', id: g.id});
                this.grab = null;
            }
        } else {
            g.limpSince = null;
        }
        return events;
    }
}
