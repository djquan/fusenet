// A minimal Chrome DevTools Protocol client over Node's built-in WebSocket. No npm packages.
//
// launchChrome starts a headless Chrome with a fresh profile and attaches to its one page. Its
// answer has `send(method, params)`, `on(method, handler)`, `evaluate(expression)` (the value of
// an expression, with promises awaited) and `close()`.
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export async function launchChrome({ chrome, port, width = 1280, height = 900, scheme = 'light' }) {
  const profile = mkdtempSync(join(tmpdir(), 'fusenet-chrome-'));
  const child = spawn(chrome, [
    '--headless=new', `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`,
    '--no-first-run', '--no-default-browser-check', '--disable-gpu', '--hide-scrollbars',
    `--window-size=${width},${height}`, '--disable-extensions', '--disable-component-update',
    '--disable-background-networking', '--metrics-recording-only', '--no-sandbox', 'about:blank',
  ], { stdio: 'ignore' });
  let version;
  for (let i = 0; i < 300 && !version; i++) {
    try { version = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json(); } catch { await sleep(100); }
  }
  if (!version) throw new Error('chrome did not start');
  const pages = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
  const page = pages.find((p) => p.type === 'page');
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });
  let id = 0;
  const pending = new Map();
  const listeners = new Map();
  ws.onmessage = (message) => {
    const msg = JSON.parse(message.data);
    if (msg.id && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(JSON.stringify(msg.error)));
      else resolve(msg.result);
    } else if (msg.method) {
      for (const handler of listeners.get(msg.method) ?? []) handler(msg.params);
    }
  };
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const n = ++id;
    pending.set(n, { resolve, reject });
    ws.send(JSON.stringify({ id: n, method, params }));
  });
  const evaluate = async (expression) => {
    const out = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (out.exceptionDetails) throw new Error(`evaluate: ${JSON.stringify(out.exceptionDetails)}`);
    return out.result.value;
  };
  await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: scheme }] });
  return {
    version: version.Browser,
    send,
    evaluate,
    on: (method, handler) => listeners.set(method, [...(listeners.get(method) ?? []), handler]),
    async close() {
      try { ws.close(); } catch { /* already closed */ }
      child.kill('SIGKILL');
      await sleep(200);
      // Chrome's other processes write in it until they are gone too.
      rmSync(profile, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
    },
  };
}
