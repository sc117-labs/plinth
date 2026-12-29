import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
const source = readFileSync(new URL('../ui/js/chat-context.js', import.meta.url));
const { context, compact, size, byteLength, summaryBeyond, SUMMARY_LONGEST } = await import('data:text/javascript;base64,' + source.toString('base64'));
const messages = [
  { role: 'user', content: '旧🙂'.repeat(4800) },
  { role: 'assistant', content: 'first' },
  { role: 'user', content: 'recent' },
  { role: 'assistant', content: 'answer', stats: { total_tokens: 1528 } },
];
const opts = { messages, limit: 1536, draft: () => 'draft', current: () => true, progress() {} };

test('usage is per request, unknown limit stays unknown, 8 left warns', () => {
  assert.deepEqual(context(messages, 1536), { used: 1528, max: 1536, left: 8, estimated: false, warn: true });
  assert.equal(context(messages, 0).left, null);
  assert.equal(context([], null).used, null);
  assert.equal(context(messages.slice(0, 2), 1536).estimated, true);
});

test('what the engine counted is used, and only the rest is estimated, at the rate of this model', () => {
  const used = (list, draft) => context(list.map(([role, content, more]) => ({ role, content, ...more })), 100_000, draft);
  const zh = '中'.repeat(1000), en = 'word '.repeat(600), q = ['user', zh];
  assert.deepEqual([zh, en, '🙂é'].map(size), [3000, 3000, 6]);
  // nothing is counted yet, or not any more: Chinese is about a token for each character, not three
  assert.equal(used([q]).used, 1016);
  // the last reply has no count: the one before it stands, and what came later is taken at its rate, 0.7 here
  const a = ['assistant', 'ok', { stats: { prompt_tokens: 711, total_tokens: 713 } }];
  assert.deepEqual([used([q, a]).used, used([q, a]).estimated], [713, false]);
  assert.deepEqual([used([q, a, q, ['assistant', en]]).used, used([q, a, q]).estimated], [713 + 16 + 700 + 16 + 700, true]);
  // thinking is in the total, but the next request has only the words
  const thought = ['assistant', en, { thinking: 'hm', stats: { prompt_tokens: 711, total_tokens: 9000 } }];
  assert.equal(used([q, thought]).used, 711 + 16 + 700);
  assert.equal(used([q, ['assistant', en, { thinking: 'hm', stats: { total_tokens: 9000 } }]]).used, 9000);
  // a short question says nothing about the model, most of it is the template
  assert.equal(used([['user', 'hi'], ['assistant', 'hello', { stats: { prompt_tokens: 60, total_tokens: 70 } }], q]).used, 70 + 1016);
  // what a picture takes is not known: a request with one gives no rate, and one that is not counted yet no number
  const picture = { attachments: [{ kind: 'image', size: 5e6 }] }, seen = ['assistant', 'ok', { stats: { prompt_tokens: 5000, total_tokens: 5001 } }];
  assert.equal(used([['user', zh, picture], seen, q]).used, 5001 + 1016);
  assert.equal(used([q, a, ['user', zh, picture], seen, q]).used, 5001 + 16 + 700);
  assert.equal(used([q, a, ['user', zh, picture]]).used, null);
  // the system prompt is in every request, so it is part of what was counted
  assert.equal(used([['system', zh.repeat(3)], q, ['assistant', 'ok', { stats: { prompt_tokens: 2822, total_tokens: 2824 } }], q]).used, 2824 + 16 + 700);
  // a text file counts as text
  assert.equal(used([['user', '', { attachments: [{ kind: 'text', size: 600_000 }] }]]).used, 200_016);
  // the whole text of a document that is only kept is not sent
  assert.equal(used([['user', '', { attachments: [{ kind: 'text', size: 600_000, mime: 'text/plain; plinth=kept' }, { kind: 'text', size: 3000, mime: 'text/plain' }] }]]).used, 1016);
});

test('large Unicode turn splits safely and independent calls merge until draft and reply fit', async () => {
  let pass, calls = 0, input = '';
  const result = await compact({ ...opts, progress(n) { pass = n; }, generate: async (m) => {
    calls++;
    assert.equal(m.length, 2);
    assert.ok((size(m[0].content) + size(m[1].content)) / 3 + 1536 / 8 + 128 <= 1536);
    assert.ok(!m[1].content.includes('�'));
    if (pass === 1) input += m[1].content;
    return pass === 1 ? 'a'.repeat(600) : 'merged';
  } });
  assert.ok(calls > 6 && pass === 2);
  assert.equal(input, 'user: ' + messages[0].content + '\nassistant: first\n');
  assert.deepEqual(result.slice(1).map(m => m.content), messages.slice(-2).map(m => m.content));
  assert.equal(result.at(-1).stats.total_tokens, 1528);
  assert.equal(messages.at(-1).beforeCompaction, undefined);
  const after = context(result, 1536, 'draft');
  assert.ok(after.estimated && after.left > 1000 && !after.warn);
  const next = context([...result, { role: 'user', content: 'draft' },
    { role: 'assistant', content: 'reply', stats: { total_tokens: 96 } }], 1536);
  assert.deepEqual(next, { used: 96, max: 1536, left: 1440, estimated: false, warn: false });
  assert.equal(result[0].role, 'system');
  assert.equal(result[0].content, 'merged\nmerged');
});

test('a megabyte is summarized in a small context, and long notes in a large one stay whole', async () => {
  const talk = [...Array(50)].flatMap(() => [{ role: 'user', content: 'words '.repeat(1700) }, { role: 'assistant', content: 'words '.repeat(1700) }]);
  let calls = 0;
  const small = await compact({ ...opts, messages: [...talk, ...messages.slice(-2)], limit: 8192, generate: async m => { calls++; return m[1].content.slice(0, m[1].content.length / 8); } });
  assert.ok(calls > 50 && size(small[0].content) / 3 < 8192);
  const notes = 'note '.repeat(20000).trim();
  const large = await compact({ ...opts, messages: [...talk.slice(0, 20), ...messages.slice(-2)], limit: 262144, generate: async (...all) => { assert.equal(all.length, 1); return notes; } });
  assert.equal(large[0].content, notes);
});

test('failure, empty output, cancellation, late completion, lack of progress or space preserve all messages', async () => {
  const before = JSON.stringify(messages);
  for (const reason of ['fail', 'empty', 'cancelled', 'stale', 'progress', 'space', 'unknown']) {
    let n = 0;
    await assert.rejects(compact({ ...opts,
      limit: reason === 'unknown' ? null : 1536,
      draft: () => reason === 'space' ? 'x'.repeat(4200) : 'draft',
      current: () => !(reason === 'cancelled' && n >= 2 || reason === 'stale' && n >= 6),
      generate: async m => {
        n++;
        if (reason === 'fail' && n === 2) throw Error('failed');
        if (reason === 'empty' && n === 2) return ' ';
        return reason === 'progress' ? m[1].content : 'ok';
      },
    }));
    assert.equal(JSON.stringify(messages), before);
    assert.equal(context(messages, 1536).left, 8);
  }
});

test('a partial count of the same model keeps the warning and does not set the rate; a genuine low rate is kept', () => {
  const zh = '中'.repeat(1000), draft = '中'.repeat(1100);
  const at = (stats) => [{ role: 'user', content: zh }, { role: 'assistant', content: 'a', stats }];
  // 1. the same model's complete counts: remaining 1031 and the warning is there
  assert.deepEqual(context(at({ prompt_tokens: 1016, total_tokens: 1017 }), 2048, draft), { used: 1017, max: 2048, left: 1031, estimated: false, warn: true });
  // 2. an explicitly marked partial count (only the uncounted part): the text is estimated instead and the warning stays
  const partial = context(at({ prompt_tokens: 10, total_tokens: 11 }), 2048, draft);
  assert.deepEqual(partial, { used: 1033, max: 2048, left: 1015, estimated: true, warn: true });
  // 3. a genuine low rate for this text (508 of 1016): counts and rate are kept, and it really fits
  assert.deepEqual(context(at({ prompt_tokens: 508, total_tokens: 509 }), 2048, draft), { used: 509, max: 2048, left: 1539, estimated: false, warn: false });
  // after a complete count, a partial one falls back to it and estimates only what came after it, not the cached prefix again
  const before = { role: 'assistant', content: 'a', stats: { prompt_tokens: 1016, total_tokens: 1017 } };
  const later = { role: 'assistant', content: 'b', stats: { prompt_tokens: 10, total_tokens: 11 } };
  const fallback = context([{ role: 'user', content: zh }, before, { role: 'user', content: '中'.repeat(10) }, later], 2048, draft);
  assert.equal(fallback.used, 1017 + 16 + 10 + 16 + 1);
  assert.equal(fallback.warn, true);
  // the summary cut rule counts UTF-8 bytes, as the desktop does
  assert.deepEqual([byteLength('中'), byteLength('abc')], [3, 3]);
  assert.deepEqual([summaryBeyond(SUMMARY_LONGEST, 37), summaryBeyond(SUMMARY_LONGEST + 1, 37), summaryBeyond(66000, 70000)], [false, true, false]);
});

test('a partial prompt with a completion-inflated total still falls back to the previous count and the estimate', () => {
  // window 2048: the previous complete reply counted 1755, the next reports prompt 10 / total 150 (a partial prompt with completion tokens)
  const messages = [
    { role: 'user', content: '中'.repeat(1000) },
    { role: 'assistant', content: 'a', stats: { prompt_tokens: 1016, total_tokens: 1755 } },
    { role: 'user', content: 'b'.repeat(300) },
    { role: 'assistant', content: 'c'.repeat(144), stats: { prompt_tokens: 10, total_tokens: 150 } },
  ];
  assert.deepEqual(context(messages, 2048), { used: 1935, max: 2048, left: 113, estimated: true, warn: true });
  // even without an earlier count, a partial prompt does not let its inflated total stand in for the context
  const only = messages.slice(2);
  assert.deepEqual(context(only, 2048), { used: 180, max: 2048, left: 1868, estimated: true, warn: false });
});

test('a tool reply uses its last round for the context and warnings while the reply keeps its totals', () => {
  const stats = { prompt_tokens: 1900, total_tokens: 2035, completion_tokens: 135, last_prompt_tokens: 900, last_total_tokens: 928 };
  const messages = [{ role: 'user', content: 'q' }, { role: 'assistant', content: 'a'.repeat(84), stats }];
  assert.deepEqual(context(messages, 2048), { used: 928, max: 2048, left: 1120, estimated: false, warn: false });
  // the summed counts alone would show 13 left and warn
  const sums = [{ role: 'user', content: 'q' }, { role: 'assistant', content: 'a'.repeat(84), stats: { prompt_tokens: 1900, total_tokens: 2035, completion_tokens: 135 } }];
  assert.deepEqual(context(sums, 2048), { used: 2035, max: 2048, left: 13, estimated: false, warn: true });
  // thinking is not in the next request: the last round's prompt plus the words is used, not the summed prompt
  const thinking = [{ role: 'user', content: 'q' }, { role: 'assistant', content: 'a', thinking: 'hm', stats }];
  const t = context(thinking, 2048);
  assert.equal(t.used, 900 + 16 + 1);
  assert.equal(t.warn, false);
});

test('a tool reply whose last round has only a prompt does not fall back to the summed total', () => {
  const stats = { prompt_tokens: 1900, total_tokens: 2035, completion_tokens: 135, last_prompt_tokens: 900 };
  const shown = (extra) => [{ role: 'user', content: 'q' }, { role: 'assistant', content: 'a'.repeat(84), stats: { ...stats, ...extra } }];
  // window 2048: last prompt 900 plus the words, never the summed 2035 that showed 13 left and warned
  assert.deepEqual(context(shown(), 2048), { used: 900 + 16 + 28, max: 2048, left: 1104, estimated: true, warn: false });
  assert.deepEqual(context(shown({ last_total_tokens: null }), 2048), { used: 944, max: 2048, left: 1104, estimated: true, warn: false });
  // a last round with only a total uses it and does not fall back to the summed prompt either
  const onlyTotal = { prompt_tokens: 1900, total_tokens: 2035, completion_tokens: 135, last_total_tokens: 928 };
  assert.deepEqual(context([{ role: 'user', content: 'q' }, { role: 'assistant', content: 'a'.repeat(84), stats: onlyTotal }], 2048), { used: 928, max: 2048, left: 1120, estimated: false, warn: false });
  // both last-round fields explicitly empty: the reply is estimated, not read from the sums
  const empty = { ...stats, last_prompt_tokens: null, last_total_tokens: null };
  assert.equal(context([{ role: 'user', content: 'q' }, { role: 'assistant', content: 'a'.repeat(84), stats: empty }], 2048).used, 17 + 44);
});
