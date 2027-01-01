import { openUi } from './tools/ui-in-edge.mjs';
const seed = () => { window.capAnswers.asr_dictation_start = { id: 'a', lang: 'en', prep: { state: 'downloading', done_bytes: 8400000, total_bytes: 75300000 } }; };
const ui = await openUi({ hash: '#/chat', seed });
await ui.page.click('#chat-mic');
await ui.page.waitForSelector('.chat-voice-row');
await ui.page.waitForTimeout(600);
const probe = () => ui.page.evaluate(() => {
  const g = (s) => { const e = document.querySelector(s); return e ? getComputedStyle(e).backgroundColor : null; };
  return { theme: document.documentElement.dataset.theme, body: g('body'), app: g('.app'), main: g('#main'), panel: g('.chat-app'), row: g('.chat-voice-row'),
           anims: document.getAnimations().length };
});
await ui.theme('dark');
console.log('t+0   ', JSON.stringify(await probe()));
await ui.page.waitForTimeout(120); console.log('t+120 ', JSON.stringify(await probe()));
await ui.page.waitForTimeout(400); console.log('t+520 ', JSON.stringify(await probe()));
await ui.page.waitForTimeout(1000); console.log('t+1520', JSON.stringify(await probe()));
console.log('anims now', await ui.page.evaluate(() => document.getAnimations().map(a => ({ n: a.animationName || a.transitionProperty, t: a.effect?.getTiming?.().duration })).slice(0, 10)));
await ui.browser.close();
