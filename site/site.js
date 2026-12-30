// The notch at the top acts out one short conversation.
const notch = document.querySelector('.notch');
const [main, sub] = [notch.querySelector('b'), notch.querySelector('small')];
const bars = notch.querySelector('.bars');
for (let i = 0; i < 14; i++) {
  const b = document.createElement('i');
  b.style.animationDelay = `${-((i * 37) % 100) / 100}s`;
  b.style.setProperty('--h', 1 - Math.abs(i - 6.5) / 9);
  bars.append(b);
}
const scenes = [
  ['listening', 'Listening…', '', 2800],
  ['thinking', '“Clear out my old invoices”', 'Looking in Documents', 2800],
  ['confirm', 'Should I delete 3 files?', 'Say yes or no', 3200],
  ['thinking', '“Yes”', 'Approved', 1600],
  ['speaking', 'Done. Three old invoices are gone.', '', 3600],
];
function show([state, text, small]) {
  const from = notch.offsetWidth;
  notch.dataset.state = state;
  main.textContent = text;
  sub.textContent = small;
  notch.style.width = '';
  const to = notch.offsetWidth;
  notch.style.width = `${from}px`;
  notch.offsetWidth;
  notch.style.width = `${to}px`;
}
if (!matchMedia('(prefers-reduced-motion: reduce)').matches) {
  let i = 0;
  const next = () => {
    show(scenes[i]);
    setTimeout(next, scenes[i][3]);
    i = (i + 1) % scenes.length;
  };
  document.fonts.ready.then(next);
}
// Install: one tab per system, opened on the visitor's own.
const tabs = [...document.querySelectorAll('[role=tab]')];
function select(tab, focus) {
  for (const t of tabs) {
    const on = t === tab;
    t.setAttribute('aria-selected', on);
    t.tabIndex = on ? 0 : -1;
    document.getElementById(t.getAttribute('aria-controls')).hidden = !on;
  }
  if (focus) tab.focus();
}
tabs.forEach((t, i) => {
  t.addEventListener('click', () => select(t));
  t.addEventListener('keydown', e => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (step) select(tabs[(i + step + tabs.length) % tabs.length], true);
  });
});
const ua = navigator.userAgentData?.platform || navigator.platform || navigator.userAgent;
if (/win/i.test(ua)) select(document.getElementById('t-win'));
else if (/linux|x11/i.test(ua) && !/android/i.test(navigator.userAgent)) select(document.getElementById('t-linux'));

for (const button of document.querySelectorAll('.copy')) {
  button.addEventListener('click', async () => {
    const pre = button.parentElement.querySelector('pre');
    try {
      await navigator.clipboard.writeText(pre.textContent);
      button.textContent = 'Copied';
    } catch {
      button.textContent = 'Press Ctrl+C';
      getSelection().selectAllChildren(pre);
    }
    setTimeout(() => (button.textContent = 'Copy'), 1800);
  });
}
