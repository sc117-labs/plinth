// A conversation is cut for its summary in the same places by the desktop app (src/real/chats/compact.rs) and by the chat page that
// the gateway serves to other devices, which gets ui/js/chat-context.js as /chat/context.js. Both answer the cases of chat-compact-cases.json (the Rust side: `real::chats::tests::the_text_is_cut_...`).
// Run: node --test tools/test-chat-compact-cases.mjs. After a change of the rule: node tools/test-chat-compact-cases.mjs --write
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { test } from 'node:test';

const file = new URL('./chat-compact-cases.json', import.meta.url);
const source = readFileSync(new URL('../ui/js/chat-context.js', import.meta.url));
const { compact } = await import('data:text/javascript;base64,' + source.toString('base64'));
const cases = JSON.parse(readFileSync(file, 'utf8'));

const long = ([text, times]) => text.repeat(times);
const seen = (text) => ({ bytes: Buffer.byteLength(text), sha256: createHash('sha256').update(text).digest('hex') });

async function answer({ messages, limit, draft, answers }) {
  const requests = [];
  let at;
  try {
    const result = await compact({
      messages: messages.map(([role, text, times, stats]) => ({ role, content: long([text, times]), stats })),
      limit,
      draft: () => 'x'.repeat(draft),
      current: () => true,
      progress(pass, part, parts) { at = { pass, part, parts }; },
      async generate([system, user]) {
        assert.equal(system.role, 'system');
        requests.push({ ...at, ...seen(user.content) });
        // the last answer stands for all passes after it
        return long(answers[Math.min(at.pass, answers.length) - 1]);
      },
    });
    return { requests, summary: seen(result[0].content) };
  } catch (e) {
    assert.equal(e.message, 'space');
    return { requests, summary: null };
  }
}

if (process.argv.includes('--write')) {
  for (const c of cases) c.expect = await answer(c);
  const line = (v) => JSON.stringify(v);
  const text = cases.map(({ expect, ...c }) => ` {\n${Object.entries(c).map(([k, v]) => `  ${line(k)}: ${line(v)}`).join(',\n')},\n  "expect": { "summary": ${line(expect.summary)}, "requests": [${expect.requests.map((r) => `\n   ${line(r)}`).join(',')}] }\n }`);
  writeFileSync(file, `[\n${text.join(',\n')}\n]\n`);
} else {
  for (const c of cases) test(c.name, async () => assert.deepEqual(await answer(c), c.expect));
}
