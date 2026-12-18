// Run: node immersive/gestures.test.mjs
import assert from 'node:assert/strict';
import {HandState, Interaction, extendedCount, isOpenPalm, pinchRatio, spread} from './gestures.mjs';

/** A synthetic right hand centred at (cx, cy), palm length 100px.
 *  gap: thumb-index distance in palm lengths. extended: how many of the 4 fingers are out. */
function hand(cx, cy, {gap = 1.0, extended = 4} = {}) {
    const lm = Array.from({length: 21}, () => ({x: cx, y: cy, z: 0}));
    lm[0] = {x: cx, y: cy + 100};               // wrist
    const fingerX = [-30, -10, 10, 30];
    [[5, 6, 7, 8], [9, 10, 11, 12], [13, 14, 15, 16], [17, 18, 19, 20]].forEach(([mcp, pip, dip, tip], i) => {
        const x = cx + fingerX[i];
        lm[mcp] = {x, y: cy};
        lm[pip] = {x, y: cy - 40};
        const out = i < extended;
        lm[dip] = {x, y: out ? cy - 60 : cy - 30};
        lm[tip] = {x, y: out ? cy - 80 : cy - 15};  // curled tips fold back toward the palm
    });
    lm[9] = {x: cx, y: cy};                     // middle knuckle: palm length = 100
    // Thumb tip placed `gap` palm lengths from the index tip.
    lm[4] = {x: lm[8].x - gap * 100, y: lm[8].y};
    lm[1] = {x: cx - 40, y: cy + 70}; lm[2] = {x: cx - 55, y: cy + 40}; lm[3] = {x: cx - 65, y: cy + 10};
    return lm;
}

// Geometry helpers
assert.equal(extendedCount(hand(0, 0, {extended: 4})), 4);
assert.equal(extendedCount(hand(0, 0, {extended: 1})), 1);
assert.ok(Math.abs(pinchRatio(hand(0, 0, {gap: 0.1})) - 0.1) < 1e-9);
assert.ok(isOpenPalm(hand(0, 0, {gap: 1.1})));
assert.ok(!isOpenPalm(hand(0, 0, {gap: 1.1, extended: 2})));
assert.ok(spread(hand(0, 0, {gap: 1.1})) >= 0.98, 'wide hand is fully spread');
assert.ok(spread(hand(0, 0, {gap: 0.2, extended: 1})) < 0.1, 'closed hand is not spread');

// Pinch hysteresis
const hs = new HandState({smoothing: 0});
assert.equal(hs.update(hand(0, 0, {gap: 0.6})).pinching, false);
let s = hs.update(hand(0, 0, {gap: 0.2}));
assert.ok(s.pinching && s.pinchStart);
assert.equal(hs.update(hand(0, 0, {gap: 0.4})).pinching, true, 'stays pinched inside the hysteresis band');
s = hs.update(hand(0, 0, {gap: 0.6}));
assert.ok(!s.pinching && s.pinchEnd);

// Grab → expand → open
function run(frames, orbs = [{id: 'chrome', x: 500, y: 300, r: 60}]) {
    const it = new Interaction(orbs);
    const st = new HandState({smoothing: 0});
    const events = [];
    frames.forEach(([lm, t]) => events.push(...it.step([lm ? st.update(lm) : null], t)));
    return events;
}
let ev = run([
    [hand(520, 380, {gap: 0.6}), 0],
    [hand(520, 380, {gap: 0.15}), 33],   // pinch on the orb → grab
    [hand(700, 380, {gap: 0.15}), 66],   // drag it
    [hand(700, 380, {gap: 0.7}), 100],   // start opening the hand
    [hand(700, 380, {gap: 1.2}), 133],   // fully spread
    [hand(700, 380, {gap: 1.2}), 200],
    [hand(700, 380, {gap: 1.2}), 330],
]);
const types = ev.map(e => e.type);
assert.ok(types.includes('grab'), `grab expected, got ${types}`);
assert.ok(ev.some(e => e.type === 'move' && e.x > 600), 'orb follows the hand');
assert.ok(ev.some(e => e.type === 'expand' && e.amount > 0.3 && e.amount < 0.98), 'orb grows while the hand opens');
assert.deepEqual(ev.filter(e => e.type === 'open'), [{type: 'open', id: 'chrome'}]);

// Pinching empty space grabs nothing.
ev = run([[hand(100, 100, {gap: 0.6}), 0], [hand(100, 100, {gap: 0.15}), 33]]);
assert.ok(!ev.some(e => e.type === 'grab'));

// Grab, then let the hand go limp → dropped back, not opened.
ev = run([
    [hand(520, 380, {gap: 0.6}), 0],
    [hand(520, 380, {gap: 0.15}), 33],
    [hand(520, 380, {gap: 0.5, extended: 0}), 100],
    [hand(520, 380, {gap: 0.5, extended: 0}), 1000],
    [hand(520, 380, {gap: 0.5, extended: 0}), 1800],
]);
assert.ok(ev.some(e => e.type === 'drop') && !ev.some(e => e.type === 'open'));

// Losing the hand while holding drops the orb.
ev = run([[hand(520, 380, {gap: 0.6}), 0], [hand(520, 380, {gap: 0.15}), 33], [null, 500], [null, 900]]);
assert.ok(ev.some(e => e.type === 'drop'));

// Two open palms held → exit.
const it = new Interaction([]);
const a = new HandState(), b = new HandState();
let exit = [];
for (let t = 0; t <= 1300; t += 100)
    exit.push(...it.step([a.update(hand(300, 300, {gap: 1.1})), b.update(hand(900, 300, {gap: 1.1}))], t));
assert.ok(exit.some(e => e.type === 'exit'));

console.log('gestures: all tests passed');
