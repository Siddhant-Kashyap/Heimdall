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
document.getElementById('copy').addEventListener('click', async e => {
  try {
    await navigator.clipboard.writeText(document.querySelector('pre').textContent);
    e.target.textContent = 'Copied';
  } catch {
    e.target.textContent = 'Press Ctrl+C';
    getSelection().selectAllChildren(document.querySelector('pre'));
  }
  setTimeout(() => (e.target.textContent = 'Copy'), 1800);
});
