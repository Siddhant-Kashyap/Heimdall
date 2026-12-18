// Glide immersive mode: camera + hand tracking + app orbs.
import {HandState, Interaction} from './gestures.mjs';

const params = new URLSearchParams(location.search);
const token = params.get('t') ?? '';
// Test hook: with ?sim, a test can feed hand landmarks (video-normalized, like MediaPipe's).
let simFrame = null;
if (params.has('sim'))
    window.glideSim = hands => { simFrame = hands; };
const api = (path, body) => fetch(`api/${path}?t=${encodeURIComponent(token)}`, body === undefined
    ? {}
    : {method: 'POST', headers: {'content-type': 'application/json'}, body: JSON.stringify(body)});

const $ = id => document.getElementById(id);
const video = $('cam');
const canvas = $('hands');
const ctx = canvas.getContext('2d');
const status = $('status');

const say = (text, hide = false) => {
    status.textContent = text;
    status.classList.toggle('hidden', hide);
};

// ---- orbs ------------------------------------------------------------------

let orbs = [];      // {id, name, el, home:{x,y}, x, y, r, scale}
let interaction = new Interaction([]);

function layout() {
    const W = innerWidth, H = innerHeight, n = orbs.length;
    const cx = W / 2, cy = H * 0.5, rx = Math.min(W * 0.38, 720), ry = H * 0.3;
    orbs.forEach((o, i) => {
        // An upper arc, like a halo above the user's head.
        const a = n === 1 ? -Math.PI / 2 : Math.PI * (1.08 + 0.84 * (i / (n - 1)));
        o.home = {x: cx + rx * Math.cos(a), y: cy + ry * Math.sin(a)};
        if (!o.held) {
            o.x = o.home.x;
            o.y = o.home.y;
        }
    });
    interaction.orbs = orbs.map(o => ({id: o.id, x: o.home.x, y: o.home.y, r: 59}));
    canvas.width = W * devicePixelRatio;
    canvas.height = H * devicePixelRatio;
}

function makeOrb(t) {
    const el = document.createElement('div');
    el.className = 'orb idle';
    el.style.animationDelay = `${-Math.random() * 4}s`;
    const ring = document.createElement('div');
    ring.className = 'ring';
    el.append(ring);
    if (t.icon) {
        const img = document.createElement('img');
        img.className = 'icon';
        img.src = `${t.icon}?t=${encodeURIComponent(token)}`;
        img.alt = '';
        el.append(img);
    } else {
        const g = document.createElement('div');
        g.className = 'glyph';
        g.textContent = t.glyph ?? t.name[0];
        g.style.color = t.color ?? '#fff';
        el.append(g);
    }
    const name = document.createElement('div');
    name.className = 'name';
    name.textContent = t.name;
    el.append(name);
    el.addEventListener('click', () => open(o));   // mouse fallback
    $('orbs').append(el);
    const o = {id: t.id, name: t.name, el, x: 0, y: 0, scale: 1, held: false};
    return o;
}

function render() {
    for (const o of orbs) {
        o.el.style.left = `${o.x}px`;
        o.el.style.top = `${o.y}px`;
        o.el.style.transform = `scale(${o.scale})`;
        o.el.classList.toggle('held', o.held);
        o.el.classList.toggle('idle', !o.held);
        o.el.classList.toggle('hover', interaction.hover === o.id && !o.held);
    }
}

let launching = false;
async function open(o) {
    if (launching)
        return;
    launching = true;
    const l = $('launch');
    l.querySelector('.label').textContent = `Opening ${o.name}`;
    l.style.left = '0';
    l.querySelector('.burst').style.left = `${o.x - 60}px`;
    l.querySelector('.burst').style.top = `${o.y - 60}px`;
    l.classList.add('on');
    o.el.style.opacity = '0';
    await api('open', {id: o.id}).catch(() => {});
}

function exit() {
    say('Leaving immersive mode');
    api('exit', {}).catch(() => window.close());
}

addEventListener('keydown', e => {
    if (e.key === 'Escape')
        exit();
});

// ---- hands -----------------------------------------------------------------

const states = {Left: new HandState(), Right: new HandState()};
let connections = [];

function toScreen(lm) {
    // The video is mirrored and cropped to cover the screen (object-fit: cover).
    const vw = video.videoWidth || 1280, vh = video.videoHeight || 720;
    const W = innerWidth, H = innerHeight;
    const s = Math.max(W / vw, H / vh);
    const dw = vw * s, dh = vh * s, ox = (W - dw) / 2, oy = (H - dh) / 2;
    return lm.map(p => ({x: ox + (1 - p.x) * dw, y: oy + p.y * dh, z: p.z}));
}

function drawHand(pts, h, held) {
    const d = devicePixelRatio;
    ctx.save();
    ctx.scale(d, d);
    ctx.lineCap = 'round';
    ctx.shadowColor = held ? 'rgba(155,123,255,0.95)' : 'rgba(94,242,255,0.9)';
    ctx.shadowBlur = 16;
    ctx.strokeStyle = held ? 'rgba(190,170,255,0.9)' : 'rgba(94,242,255,0.85)';
    ctx.lineWidth = 3;
    ctx.beginPath();
    for (const {start, end} of connections) {
        ctx.moveTo(pts[start].x, pts[start].y);
        ctx.lineTo(pts[end].x, pts[end].y);
    }
    ctx.stroke();
    ctx.fillStyle = '#ffffff';
    for (const [i, p] of pts.entries()) {
        ctx.beginPath();
        ctx.arc(p.x, p.y, [4, 8, 12, 16, 20].includes(i) ? 5.5 : 3.2, 0, Math.PI * 2);
        ctx.fill();
    }
    // Pinch cursor: a ring that closes as the fingers meet.
    const c = h.cursor;
    const r = h.pinching ? 10 : 22 - 10 * Math.max(0, 1 - h.spread);
    ctx.lineWidth = 2.5;
    ctx.strokeStyle = h.pinching ? '#ffffff' : 'rgba(94,242,255,0.95)';
    ctx.beginPath();
    ctx.arc(c.x, c.y, r, 0, Math.PI * 2);
    ctx.stroke();
    if (h.pinching) {
        ctx.fillStyle = 'rgba(255,255,255,0.85)';
        ctx.beginPath();
        ctx.arc(c.x, c.y, 5, 0, Math.PI * 2);
        ctx.fill();
    }
    ctx.restore();
}

let landmarker = null;
let frames = 0, fpsT = performance.now(), lastVideoTime = -1;

function loop() {
    requestAnimationFrame(loop);
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    const now = performance.now();
    let hands = [null, null];
    if (simFrame) {
        const res = {landmarks: simFrame.map(h => h.lm), handedness: simFrame.map(h => [{categoryName: h.label}])};
        simFrame = null;
        frames++;
        $('tracked').textContent = `HANDS ${res.landmarks.length}`;
        res.landmarks.forEach((lm, i) => {
            const label = res.handedness[i][0].categoryName;
            const pts = toScreen(lm);
            hands[label === 'Right' ? 0 : 1] = {...states[label].update(pts), pts};
        });
        lastHands = hands;
    } else if (landmarker && !params.has('sim') && video.readyState >= 2 && video.currentTime !== lastVideoTime) {
        lastVideoTime = video.currentTime;
        const res = landmarker.detectForVideo(video, now);
        frames++;
        res.landmarks.forEach((lm, i) => {
            const label = res.handedness?.[i]?.[0]?.categoryName ?? (i ? 'Left' : 'Right');
            const pts = toScreen(lm);
            const h = states[label].update(pts);
            hands[label === 'Right' ? 0 : 1] = {...h, pts};
        });
        $('tracked').textContent = `HANDS ${res.landmarks.length}`;
        lastHands = hands;
    } else {
        // No new camera frame: keep the hands, but don't repeat one-shot pinch edges.
        hands = lastHands.map(h => h && {...h, pinchStart: false, pinchEnd: false});
    }
    if (!launching && (landmarker || params.has('sim'))) {
        for (const ev of interaction.step(hands, now)) {
            const o = orbs.find(x => x.id === ev.id);
            if (ev.type === 'grab') {
                o.held = true;
                navigator.vibrate?.(10);
            } else if (ev.type === 'move' && o) {
                o.x = ev.x;
                o.y = ev.y;
            } else if (ev.type === 'expand' && o) {
                o.scale = 1.15 + ev.amount * 1.9;
            } else if (ev.type === 'drop' && o) {
                o.held = false;
                o.scale = 1;
                o.x = o.home.x;
                o.y = o.home.y;
            } else if (ev.type === 'open' && o) {
                o.held = false;
                open(o);
            } else if (ev.type === 'exit') {
                exit();
            }
        }
    }
    hands.forEach(h => h && drawHand(h.pts, h, orbs.some(o => o.held)));
    render();
    if (now - fpsT > 1000) {
        $('fps').textContent = `${Math.round(frames * 1000 / (now - fpsT))} FPS`;
        frames = 0;
        fpsT = now;
        $('clock').textContent = new Date().toLocaleTimeString([], {hour: '2-digit', minute: '2-digit'});
    }
}
let lastHands = [null, null];

// ---- start -----------------------------------------------------------------

async function start() {
    const tiles = await (await api('tiles')).json();
    orbs = tiles.map(makeOrb);
    layout();
    addEventListener('resize', layout);
    render();
    requestAnimationFrame(loop);

    try {
        const stream = await navigator.mediaDevices.getUserMedia({video: {width: {ideal: 1280}, height: {ideal: 720}, facingMode: 'user'}, audio: false});
        video.srcObject = stream;
        await video.play();
    } catch (e) {
        say(`Camera unavailable (${e.name}) · click an app or press Esc`);
        return;
    }
    say('Loading hand tracking…');
    try {
        const {FilesetResolver, HandLandmarker} = await import('./assets/vision_bundle.mjs');
        connections = HandLandmarker.HAND_CONNECTIONS;
        const fileset = await FilesetResolver.forVisionTasks('./assets/wasm');
        const make = delegate => HandLandmarker.createFromOptions(fileset, {
            baseOptions: {modelAssetPath: './assets/hand_landmarker.task', delegate},
            runningMode: 'VIDEO',
            numHands: 2,
            minHandDetectionConfidence: 0.6,
            minHandPresenceConfidence: 0.6,
            minTrackingConfidence: 0.5,
        });
        landmarker = await make('GPU').catch(() => make('CPU'));
        say('Raise your hand', false);
        setTimeout(() => say('', true), 1800);
    } catch (e) {
        say(`Hand tracking failed to load · click an app or press Esc`);
        console.error(e);
    }
}

start();
