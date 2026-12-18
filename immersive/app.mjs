// Glide immersive mode: camera + hand tracking + app orbs.
import {HandState, Interaction} from './gestures.mjs';

const params = new URLSearchParams(location.search);
const token = params.get('t') ?? '';
// Test hook: with ?sim, window.glideSim(hands) feeds landmarks (video-normalized, like MediaPipe's).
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
    if (o.id === OFF_ID) {
        turnOff();
        return;
    }
    launching = true;
    const l = $('launch');
    l.querySelector('.label').textContent = `Opening ${o.name}`;
    l.querySelector('.burst').style.left = `${o.x - 60}px`;
    l.querySelector('.burst').style.top = `${o.y - 60}px`;
    l.classList.add('on');
    o.el.style.opacity = '0';
    await api('open', {id: o.id}).catch(() => {});
}

/** Back to the launcher: reset the orbs and the launch animation. */
function resetLauncher() {
    launching = false;
    $('launch').classList.remove('on');
    interaction.grab = null;
    for (const o of orbs) {
        o.el.style.opacity = '';
        o.held = false;
        o.scale = 1;
        o.x = o.home.x;
        o.y = o.home.y;
    }
}

/** Tuck the launcher away; hands keep working on the desktop. */
function toDesktop() {
    api('mode', {mode: 'desktop'}).catch(() => {});
}

function turnOff() {
    say('Hand control off');
    api('exit', {}).catch(() => window.close());
}

addEventListener('keydown', e => {
    if (e.key === 'Escape')
        toDesktop();
});

// ---- link to the daemon ----------------------------------------------------

let mode = 'launcher';
let sock = null;
function connectSocket() {
    const url = new URL(`api/ws?t=${encodeURIComponent(token)}`, location.href);
    url.protocol = url.protocol.replace('http', 'ws');
    sock = new WebSocket(url);
    sock.onmessage = e => {
        const m = JSON.parse(e.data);
        if (m.type === 'mode' && m.mode !== mode) {
            mode = m.mode;
            if (mode === 'launcher')
                resetLauncher();
        }
    };
    sock.onclose = () => setTimeout(connectSocket, 1000);
}

// ---- hands -----------------------------------------------------------------

const states = {Left: new HandState(), Right: new HandState()};
// Separate smoothing/pinch state for desktop mode, in desktop coordinates.
const deskStates = {Left: new HandState({smoothing: 0.5}), Right: new HandState({smoothing: 0.5})};
let connections = [];

function toScreen(lm) {
    // The video is mirrored and cropped to cover the screen (object-fit: cover).
    const vw = video.videoWidth || 1280, vh = video.videoHeight || 720;
    const W = innerWidth, H = innerHeight;
    const s = Math.max(W / vw, H / vh);
    const dw = vw * s, dh = vh * s, ox = (W - dw) / 2, oy = (H - dh) / 2;
    return lm.map(p => ({x: ox + (1 - p.x) * dw, y: oy + p.y * dh, z: p.z}));
}

// Desktop mode: the middle of the camera view covers the whole screen, so you can
// reach the edges without stretching.
const REACH = {x0: 0.12, x1: 0.88, y0: 0.1, y1: 0.8};
function toDesk(lm) {
    const W = screen.width, H = screen.height;
    return lm.map(p => ({
        x: ((1 - p.x) - REACH.x0) / (REACH.x1 - REACH.x0) * W,
        y: (p.y - REACH.y0) / (REACH.y1 - REACH.y0) * H,
    }));
}

const clamp01 = v => Math.max(0, Math.min(1, v));

function sendDesk(res) {
    if (sock?.readyState !== WebSocket.OPEN)
        return;
    const W = screen.width, H = screen.height;
    const hands = res.landmarks.map((lm, i) => {
        const label = res.handedness?.[i]?.[0]?.categoryName ?? (i ? 'Left' : 'Right');
        const pts = toDesk(lm);
        const h = deskStates[label].update(pts);
        return {
            id: label,
            x: clamp01(h.cursor.x / W), y: clamp01(h.cursor.y / H),
            pinching: h.pinching, pinchStart: h.pinchStart, pinchEnd: h.pinchEnd, openPalm: h.openPalm,
            tips: [4, 8, 12, 16, 20].map(k => [clamp01(pts[k].x / W), clamp01(pts[k].y / H)]),
        };
    });
    sock.send(JSON.stringify({type: 'hands', hands}));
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
let frames = 0, fpsT = performance.now();
let lastHands = [null, null];

/** One detection result (real or simulated): drive the launcher or the desktop. */
function onResult(res, now) {
    frames++;
    if (mode === 'desktop') {
        lastHands = [null, null];
        sendDesk(res);
        return;
    }
    const hands = [null, null];
    res.landmarks.forEach((lm, i) => {
        const label = res.handedness?.[i]?.[0]?.categoryName ?? (i ? 'Left' : 'Right');
        const pts = toScreen(lm);
        hands[label === 'Right' ? 0 : 1] = {...states[label].update(pts), pts};
    });
    lastHands = hands;
    $('tracked').textContent = `HANDS ${res.landmarks.length}`;
    if (launching)
        return;
    for (const ev of interaction.step(hands, now)) {
        const o = orbs.find(x => x.id === ev.id);
        if (ev.type === 'grab') {
            o.held = true;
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
            toDesktop();
        }
    }
}

/** Drawing only; detection runs on its own (it must keep going while hidden). */
function draw() {
    requestAnimationFrame(draw);
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    if (mode === 'launcher') {
        lastHands.forEach(h => h && drawHand(h.pts, h, orbs.some(o => o.held)));
        render();
    }
}

setInterval(() => {
    const now = performance.now();
    $('fps').textContent = `${Math.round(frames * 1000 / (now - fpsT))} FPS`;
    frames = 0;
    fpsT = now;
    $('clock').textContent = new Date().toLocaleTimeString([], {hour: '2-digit', minute: '2-digit'});
}, 1000);

if (params.has('sim')) {
    window.glideSim = hands => onResult({landmarks: hands.map(h => h.lm), handedness: hands.map(h => [{categoryName: h.label}])}, performance.now());
    window.glideMode = () => mode;
}

/** Reads camera frames straight from the track: unlike requestAnimationFrame this
 *  keeps running when the window is minimized or covered. */
async function detectLoop(track) {
    if (params.has('sim'))
        return;
    if ('MediaStreamTrackProcessor' in window) {
        const reader = new MediaStreamTrackProcessor({track, maxBufferSize: 1}).readable.getReader();
        for (;;) {
            const {value: frame, done} = await reader.read();
            if (done)
                break;
            try {
                if (landmarker)
                    onResult(landmarker.detectForVideo(frame, performance.now()), performance.now());
            } catch (e) {
                console.error(e);
            } finally {
                frame.close();
            }
        }
        return;
    }
    // Fallback: poll the video element.
    let last = -1;
    setInterval(() => {
        if (landmarker && video.readyState >= 2 && video.currentTime !== last) {
            last = video.currentTime;
            onResult(landmarker.detectForVideo(video, performance.now()), performance.now());
        }
    }, 30);
}

// ---- start -----------------------------------------------------------------

const OFF_ID = '__off';

async function start() {
    const tiles = await (await api('tiles')).json();
    tiles.push({id: OFF_ID, name: 'Hands off', glyph: '⏻', color: '#ff7a8a'});
    orbs = tiles.map(makeOrb);
    layout();
    addEventListener('resize', layout);
    render();
    requestAnimationFrame(draw);
    connectSocket();

    let stream;
    try {
        stream = await navigator.mediaDevices.getUserMedia({video: {width: {ideal: 1280}, height: {ideal: 720}, facingMode: 'user'}, audio: false});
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
        detectLoop(stream.getVideoTracks()[0]);
    } catch (e) {
        say(`Hand tracking failed to load · click an app or press Esc`);
        console.error(e);
    }
}

start();
