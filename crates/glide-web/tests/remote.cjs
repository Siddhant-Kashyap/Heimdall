// Pairs with a computer and talks to it, as the web app will. Run by the Rust test
// `phone::tests::glide_remote_pairs_and_talks_over_the_internet`.
// usage: node remote.cjs PKG_DIR WORD WORD WORD WORD
const { newKey, pair, Remote } = require(require('path').resolve(process.argv[2], 'glide_web.js'));

const words = process.argv.slice(3).join(' ');
const out = (k, v) => console.log(`${k}: ${v}`);

(async () => {
  const key = newKey();
  const computer = await pair(words, 'Test remote', key);
  out('paired', computer.name);

  let waiting = null; // { turn, text, done }
  let remote;
  const onMessage = (json) => {
    const m = JSON.parse(json);
    if (m.t === 'question') remote.answer(m.id, true);
    if (m.t === 'event' && waiting && m.turn === waiting.turn) {
      const e = m.event;
      if (e.kind === 'text_delta') waiting.text += e.text;
      if (e.kind === 'error') waiting.text += `ERROR ${e.message}`;
      if (['done', 'cancelled', 'error'].includes(e.kind)) waiting.done();
    }
    if (m.t === 'closed') out('closed', m.reason);
  };
  remote = await Remote.connect(key, computer.id, onMessage);
  const ask = (text) => new Promise((done) => {
    waiting = { text: '', done: null };
    waiting.done = () => done(waiting.text);
    waiting.turn = remote.ask(text);
  });
  for (const q of ['hi', 'delete']) out(q, await ask(q));
  await remote.close();
  process.exit(0);
})().catch((e) => { out('FAILED', e.message || e); process.exit(1); });
