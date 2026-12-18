// Run: node gnome-extension/glide@glide.local/desk.test.mjs
import assert from 'node:assert/strict';
import {Desk, MIN_W, zonesFor} from './desk.js';

const screen = {x: 0, y: 0, w: 1920, h: 1080};
const hand = (id, x, y, pinching = false, extra = {}) => ({id, x, y, pinching, pinchStart: false, pinchEnd: false, openPalm: false, ...extra});
const pinchStart = (id, x, y) => hand(id, x, y, true, {pinchStart: true});

function play(frames, windows) {
    const d = new Desk();
    const out = [];
    let wins = windows.map(w => ({...w}));
    frames.forEach((hands, i) => {
        const r = d.step(hands, wins, screen, i * 33);
        out.push(r);
        // Apply moves/resizes like the shell would.
        for (const a of r.actions) {
            wins = wins.map(w => w.id !== a.id ? w
                : a.type === 'move' ? {...w, x: a.x, y: a.y}
                    : a.type === 'resize' ? {...w, x: a.x, y: a.y, w: a.w, h: a.h} : w);
        }
    });
    return {out, wins, actions: out.flatMap(r => r.actions)};
}

const chrome = {id: 1, x: 200, y: 100, w: 800, h: 600};
const files = {id: 2, x: 600, y: 300, w: 700, h: 500};   // on top of chrome
const wins = [files, chrome];

// Hover reports the topmost window under each hand.
let r = play([[hand('R', 700, 400)]], wins);
assert.equal(r.out[0].hover.get('R'), 2);
r = play([[hand('R', 300, 200)]], wins);
assert.equal(r.out[0].hover.get('R'), 1);

// Pinch on a window grabs and focuses it; it follows the hand keeping the grab offset.
r = play([
    [pinchStart('R', 300, 200)],
    [hand('R', 400, 260, true)],
    [hand('R', 500, 300, true)],
    [hand('R', 500, 300, false, {pinchEnd: true})],
], wins);
assert.deepEqual(r.actions[0], {type: 'focus', id: 1});
const c = r.wins.find(w => w.id === 1);
assert.deepEqual([c.x, c.y], [400, 200], 'moved by the hand delta');
assert.equal(r.out.at(-1).grabbed, null, 'released');
assert.ok(r.out[1].zones?.length === 3, 'drop zones show while holding');

// Pinching empty desktop grabs nothing.
r = play([[pinchStart('R', 1700, 900)]], wins);
assert.equal(r.actions.length, 0);

// Two-handed resize: second hand pinches, hands move apart → window grows around their midpoint.
r = play([
    [pinchStart('R', 400, 300)],
    [hand('R', 400, 300, true), pinchStart('L', 600, 300)],
    [hand('R', 300, 300, true), hand('L', 700, 300, true)],   // distance 200 → 400: ×2
], [chrome]);
const big = r.wins[0];
assert.equal(big.w, 1600);
assert.equal(big.h, 1080, 'height clamps to the screen');
assert.equal(big.x + big.w / 2, chrome.x + chrome.w / 2, 'stays centred (midpoint did not move)');

// Squeezing never goes below the minimum size.
r = play([
    [pinchStart('R', 400, 300)],
    [hand('R', 400, 300, true), pinchStart('L', 800, 300)],
    [hand('R', 590, 300, true), hand('L', 610, 300, true)],
], [chrome]);
assert.equal(r.wins[0].w, MIN_W);

// After resizing, releasing the second hand goes back to moving with the first.
r = play([
    [pinchStart('R', 400, 300)],
    [hand('R', 400, 300, true), pinchStart('L', 600, 300)],
    [hand('R', 400, 300, true), hand('L', 600, 300, true)],
    [hand('R', 400, 300, true), hand('L', 600, 300, false)],
    [hand('R', 450, 300, true), hand('L', 600, 300, false)],
], [chrome]);
assert.equal(r.wins[0].x, chrome.x + 50);
assert.equal(r.wins[0].w, chrome.w);

// Dropping on a zone closes / minimizes / maximizes.
for (const z of zonesFor(screen)) {
    r = play([
        [pinchStart('R', 300, 200)],
        [hand('R', z.x, z.y, true)],
        [hand('R', z.x, z.y, false)],
    ], [chrome]);
    assert.equal(r.out[1].activeZone, z.name);
    assert.deepEqual(r.actions.at(-1), {type: z.name, id: 1});
}

// Losing the hand while holding lets go (no zone action).
{
    const d = new Desk();
    d.step([pinchStart('R', 300, 200)], [chrome], screen, 0);
    d.step([], [chrome], screen, 100);
    assert.ok(d.grab, 'brief dropout keeps the grab');
    d.step([], [chrome], screen, 700);
    assert.equal(d.grab, null);
}

// Both palms held → launcher.
{
    const d = new Desk();
    let acts = [];
    for (let t = 0; t <= 1100; t += 100)
        acts.push(...d.step([hand('R', 300, 300, false, {openPalm: true}), hand('L', 900, 300, false, {openPalm: true})], [], screen, t).actions);
    assert.deepEqual(acts, [{type: 'launcher'}]);
}

console.log('desk: all tests passed');
