import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';

const script = await readFile(new URL('../assets/sharing.js', import.meta.url), 'utf8');

async function setup(clipboard) {
  const handlers = {};
  let selected = 0;
  const input = { value: 'https://example.com', select() { selected++; }, addEventListener() {} };
  const button = { dataset: { copy: 'tunnel-url' }, textContent: 'Sao chép', addEventListener(event, fn) { handlers[event] = fn; } };
  const document = { querySelectorAll() { return [button]; }, getElementById() { return input; } };
  vm.runInNewContext(script, { document, navigator: { clipboard }, setTimeout() { return 1; }, clearTimeout() {} });
  await handlers.click();
  return { button, selected };
}

test('successful clipboard write reports success', async () => {
  let value;
  const result = await setup({ async writeText(text) { value = text; } });
  assert.equal(value, 'https://example.com');
  assert.equal(result.button.textContent, 'Đã sao chép');
  assert.equal(result.selected, 0);
});

for (const [name, clipboard] of [['unavailable', undefined], ['rejected', { async writeText() { throw Error('denied'); } }]]) {
  test(`${name} clipboard selects and instructs manual copying`, async () => {
    const result = await setup(clipboard);
    assert.equal(result.selected, 1);
    assert.equal(result.button.textContent, 'Hãy sao chép thủ công');
  });
}

test('current step has a visible style', async () => {
  const css = await readFile(new URL('../assets/app.css', import.meta.url), 'utf8');
  assert.match(css, /\.sharing-steps\s+\[aria-current=["']step["']\]\s*\{[^}]+\}/);
});
