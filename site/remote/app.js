// Glide Remote: pairs with a computer running Glide and talks to its agent over the same
// encrypted link as the Android app. The link itself is Rust, compiled to WebAssembly
// (crates/glide-web); this file is the screen, the voice and the reconnecting.
import init, { newKey, pair, Remote } from './pkg/glide_web.js';

const $ = (id) => document.getElementById(id);
const store = {
  get: (k) => localStorage.getItem(`glide.${k}`),
  set: (k, v) => localStorage.setItem(`glide.${k}`, v),
  clear: () => ['key', 'computer', 'computerName'].forEach((k) => localStorage.removeItem(`glide.${k}`)),
};

// ---------- screens ----------

function show(id) {
  for (const s of document.querySelectorAll('.screen')) s.hidden = s.id !== id;
}

function deviceName() {
  const ua = navigator.userAgent;
  if (/iPhone/.test(ua)) return 'iPhone';
  if (/iPad|Macintosh/.test(ua) && navigator.maxTouchPoints > 1) return 'iPad';
  if (/Android/.test(ua)) return 'Android phone';
  return 'Browser';
}

// ---------- pairing ----------

$('device').value = deviceName();
$('pair-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const status = $('pair-status');
  const btn = $('pair-btn');
  btn.disabled = true;
  status.className = 'status';
  status.textContent = 'Finding your computer… then say yes on it.';
  try {
    const key = newKey();
    const computer = await pair($('code').value, $('device').value.trim() || deviceName(), key);
    store.set('key', key);
    store.set('computer', computer.id);
    store.set('computerName', computer.name);
    $('code').value = '';
    status.textContent = '';
    openRemote();
  } catch (err) {
    status.className = 'status bad';
    status.textContent = message(err);
  } finally {
    btn.disabled = false;
  }
});

const message = (err) => (err && err.message) || String(err);

// ---------- the link ----------

let remote = null;
let connecting = null;
let retryIn = 3000;
let retryTimer = 0;

function setLink(state, why = '') {
  $('link').dataset.link = state;
  $('link').title = why;
  if (state !== 'online' && !busy()) setState(state === 'offline' ? 'offline' : 'idle', state === 'offline' ? 'Not connected' : 'Connecting…', why);
  else if (state === 'online' && !busy()) setState('idle', 'Ready');
}

function connect() {
  if (remote || connecting) return connecting;
  clearTimeout(retryTimer);
  setLink('connecting');
  connecting = Remote.connect(store.get('key'), store.get('computer'), onMessage)
    .then((r) => {
      remote = r;
      retryIn = 3000;
      setLink('online');
      return r;
    })
    .catch((err) => {
      setLink('offline', message(err));
      retryLater();
      throw err;
    })
    .finally(() => { connecting = null; });
  return connecting;
}

// Try again while the remote is on screen; iOS stops background pages anyway.
function retryLater() {
  clearTimeout(retryTimer);
  if (document.visibilityState !== 'visible') return;
  retryTimer = setTimeout(() => connect()?.catch(() => {}), retryIn);
  retryIn = Math.min(retryIn * 2, 30000);
}

document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible' && store.get('key') && !remote) {
    retryIn = 3000;
    connect()?.catch(() => {});
  }
});
addEventListener('online', () => { if (store.get('key') && !remote) connect()?.catch(() => {}); });

// ---------- conversation ----------

let turn = 0; // the request being answered, 0 if none
let reply = null; // its message element
let question = 0; // an open yes/no question, 0 if none

const busy = () => turn !== 0;

function add(kind, text = '') {
  const p = document.createElement('p');
  p.className = `msg ${kind}`;
  p.textContent = text;
  $('log').append(p);
  p.scrollIntoView({ block: 'end' });
  return p;
}

function setState(state, text, sub = '') {
  $('notch').dataset.state = state;
  $('state-text').textContent = text;
  $('state-sub').textContent = sub;
}

function setBusy(on) {
  $('send').hidden = on;
  $('stop').hidden = !on;
}

async function ask(text) {
  text = text.trim();
  if (!text) return;
  if (question && /^(yes|yeah|yep|sure|ok(ay)?|go ahead|do it)\b/i.test(text)) return answer(true);
  if (question && /^(no|nope|don'?t|cancel|stop)\b/i.test(text)) return answer(false);
  voice.unlock();
  voice.stop();
  add('u', text);
  if (!remote) {
    setState('idle', 'Connecting…');
    try { await connect(); } catch (err) {
      add('note bad', `Not sent: ${message(err)}`);
      return;
    }
  }
  if (busy()) remote.cancel(turn);
  reply = add('g');
  turn = remote.ask(text);
  setBusy(true);
  setState('thinking', 'Working on it…');
}

function finish(note) {
  if (note) add('note', note);
  if (reply && !reply.textContent) reply.remove();
  turn = 0;
  reply = null;
  setBusy(false);
  voice.flush();
  if (!question) setState(voice.speaking() ? 'speaking' : remote ? 'idle' : 'offline', voice.speaking() ? 'Speaking…' : remote ? 'Ready' : 'Not connected');
}

function answer(yes) {
  if (!question || !remote) return;
  remote.answer(question, yes);
  add('u', yes ? 'Yes' : 'No');
  // What Glide says next belongs under the answer.
  if (reply) {
    if (reply.textContent) reply = add('g');
    else $('log').append(reply);
  }
  closeQuestion();
}

function closeQuestion() {
  question = 0;
  $('yn').hidden = true;
  if (busy()) setState('thinking', 'Working on it…');
  else setState('idle', 'Ready');
}

function onMessage(json) {
  const m = JSON.parse(json);
  switch (m.t) {
    case 'event': {
      if (m.turn !== turn) break;
      const e = m.event;
      if (e.kind === 'text_delta') {
        reply.textContent += e.text;
        reply.scrollIntoView({ block: 'end' });
        voice.feed(e.text);
      } else if (e.kind === 'tool_use') {
        if (!question) setState('thinking', 'Working on it…', e.summary || e.name);
      } else if (e.kind === 'done') {
        finish();
      } else if (e.kind === 'cancelled') {
        finish('Stopped.');
      } else if (e.kind === 'error') {
        add('note bad', e.message);
        finish();
      }
      break;
    }
    case 'say':
      add('note', m.text);
      voice.say(m.text);
      break;
    case 'question':
      question = m.id;
      setState('confirm', m.text, 'Answer Yes or No');
      $('yn').hidden = false;
      voice.say(m.text);
      break;
    case 'question_over':
      if (m.id === question) closeQuestion();
      break;
    case 'closed':
      remote = null;
      if (question) closeQuestion();
      if (busy()) finish('The connection dropped. Your computer may have done part of the job.');
      setLink('offline', m.reason);
      retryLater();
      break;
  }
}

// ---------- spoken replies (the browser's own voice) ----------

const voice = (() => {
  const synth = window.speechSynthesis;
  let on = store.get('speak') !== 'off';
  let buffer = '';
  let queued = 0;
  const say = (text) => {
    if (!on || !synth || !text.trim()) return;
    const u = new SpeechSynthesisUtterance(text.trim());
    queued++;
    u.onstart = () => { if (!question && $('notch').dataset.state !== 'thinking') setState('speaking', 'Speaking…'); };
    u.onend = u.onerror = () => {
      if (--queued === 0 && $('notch').dataset.state === 'speaking') setState(remote ? 'idle' : 'offline', remote ? 'Ready' : 'Not connected');
    };
    synth.speak(u);
  };
  return {
    say,
    // Speak whole sentences as the reply streams in.
    // A sentence ends at . ! or ? followed by a space; the rest waits for more, or for flush().
    feed(text) {
      buffer += text;
      const end = /[.!?]+\s+/g;
      let from = 0;
      let m;
      while ((m = end.exec(buffer))) {
        say(buffer.slice(from, m.index + m[0].length));
        from = m.index + m[0].length;
      }
      buffer = buffer.slice(from);
    },
    flush() { say(buffer); buffer = ''; },
    stop() { buffer = ''; queued = 0; synth?.cancel(); },
    speaking: () => queued > 0,
    // iOS only speaks after a tap has spoken once.
    unlock() { if (on && synth && !this.unlocked) { synth.speak(new SpeechSynthesisUtterance('')); this.unlocked = true; } },
    toggle() { on = !on; store.set('speak', on ? 'on' : 'off'); if (!on) this.stop(); return on; },
    get on() { return on; },
  };
})();

// ---------- talking (the browser's own speech recognition) ----------

const Recognition = window.SpeechRecognition || window.webkitSpeechRecognition;
if (Recognition) {
  const mic = $('mic');
  mic.hidden = false;
  let rec = null;
  let heard = '';
  const start = (e) => {
    e.preventDefault();
    if (rec) return;
    voice.unlock();
    voice.stop();
    heard = '';
    rec = new Recognition();
    rec.lang = navigator.language || 'en-US';
    rec.interimResults = true;
    rec.onresult = (ev) => {
      heard = Array.from(ev.results, (r) => r[0].transcript).join('');
      $('ask').value = heard;
    };
    rec.onerror = (ev) => {
      if (ev.error === 'not-allowed') add('note bad', 'Microphone access was refused. Allow it in the browser settings, or type instead.');
    };
    rec.onend = () => {
      mic.classList.remove('on');
      rec = null;
      if (heard.trim()) { $('ask').value = ''; ask(heard); }
      else if (!busy() && !question) setState(remote ? 'idle' : 'offline', remote ? 'Ready' : 'Not connected');
    };
    mic.classList.add('on');
    setState('listening', 'Listening…', 'Let go when you finish');
    rec.start();
  };
  const end = () => rec?.stop();
  mic.addEventListener('pointerdown', start);
  mic.addEventListener('pointerup', end);
  mic.addEventListener('pointercancel', end);
  mic.addEventListener('pointerleave', end);
  mic.addEventListener('contextmenu', (e) => e.preventDefault());
}

// ---------- controls ----------

$('ask-form').addEventListener('submit', (e) => {
  e.preventDefault();
  const text = $('ask').value;
  $('ask').value = '';
  ask(text);
});
$('stop').addEventListener('click', () => {
  voice.stop();
  if (busy() && remote) remote.cancel(turn);
});
$('yes').addEventListener('click', () => answer(true));
$('no').addEventListener('click', () => answer(false));

const menu = $('menu');
const closeMenu = () => { menu.hidden = true; $('menu-btn').setAttribute('aria-expanded', 'false'); };
$('menu-btn').addEventListener('click', (e) => {
  e.stopPropagation();
  menu.hidden = !menu.hidden;
  $('menu-btn').setAttribute('aria-expanded', String(!menu.hidden));
});
document.addEventListener('click', (e) => { if (!menu.contains(e.target)) closeMenu(); });
$('new-chat').addEventListener('click', () => {
  closeMenu();
  voice.stop();
  if (busy() && remote) remote.cancel(turn);
  remote?.reset();
  $('log').replaceChildren();
});
$('voice-toggle').addEventListener('click', () => {
  $('voice-toggle').textContent = `Spoken replies: ${voice.toggle() ? 'on' : 'off'}`;
});
let forgetArmed = 0;
$('forget').addEventListener('click', async () => {
  if (!forgetArmed) {
    $('forget').textContent = 'Tap again to forget';
    forgetArmed = setTimeout(() => { forgetArmed = 0; $('forget').textContent = 'Forget this computer'; }, 3000);
    return;
  }
  clearTimeout(forgetArmed);
  forgetArmed = 0;
  $('forget').textContent = 'Forget this computer';
  closeMenu();
  clearTimeout(retryTimer);
  const r = remote;
  remote = null;
  await r?.close();
  store.clear();
  $('log').replaceChildren();
  show('pair');
});

// ---------- start ----------

function openRemote() {
  $('computer').textContent = store.get('computerName') || 'Your computer';
  $('voice-toggle').textContent = `Spoken replies: ${voice.on ? 'on' : 'off'}`;
  show('remote');
  connect()?.catch(() => {});
}

const bars = document.querySelector('#notch .bars');
for (let i = 0; i < 12; i++) {
  const b = document.createElement('i');
  b.style.animationDelay = `${-((i * 37) % 100) / 100}s`;
  b.style.setProperty('--h', 1 - Math.abs(i - 5.5) / 8);
  bars.append(b);
}

if ('serviceWorker' in navigator) navigator.serviceWorker.register('sw.js').catch(() => {});

try {
  await init();
  if (store.get('key') && store.get('computer')) openRemote();
  else show('pair');
} catch (err) {
  $('loading').innerHTML = '';
  const p = document.createElement('p');
  p.className = 'note';
  p.textContent = `Glide Remote could not start in this browser: ${message(err)}`;
  $('loading').append(p);
}
