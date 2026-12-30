// A headless Chrome that a Rust test drives one command at a time.
//
//   node drive.mjs '{"chrome": "/usr/bin/google-chrome", "port": 9222, "width": 1280, "height": 900}'
//
// It reads one JSON command per line on stdin and answers each with one JSON line on stdout,
// {"ok": true, "value": ...} or {"ok": false, "error": "..."}. When stdin closes, it quits.
// A command is {"cmd": name, ...}:
//
//   goto url [timeoutMs]          navigates and waits for the page's load event (30 s by default)
//   eval expr                     the value of a JavaScript expression (promises awaited)
//   waitFor expr [timeoutMs]      polls the expression until it is truthy, and answers its value
//   click selector                clicks the first element that matches, once it is there (3 s at most)
//                                 and htmx has settled what it swapped in (a swapped-in button has no
//                                 handler for 20 ms, and a person cannot click that fast)
//   files selector paths          chooses these files (absolute paths) in the first <input type=file>
//                                 that matches, as a person does in the picker: change fires
//   drag phase paths [x y]        a real drag of these files over the page: phase is dragEnter,
//                                 dragOver or drop (Chrome sends no dragleave for dragCancel)
//   press key [shift]             a real key press: ArrowDown, ArrowUp, Home, End, Escape, Tab or Enter
//   cookie name value url         sets a cookie
//   permit origin permissions     lets the page of this origin use these browser permissions, such
//                                 as clipboardReadWrite and clipboardSanitizedWrite, and makes the
//                                 page count as focused (the clipboard is refused to one that is not)
//   viewport width height [mobile] [scale]   scale is the device pixel ratio, 1 by default
//   timeZone value               the named time zone of the device
//   scheme light|dark             prefers-color-scheme
//   face own|wide|large           the text of the page that is open: in the machine's font, in the
//                                 monospace one, which is wider than any font for reading, or in the
//                                 machine's font with the browser's text set a fifth larger
//   throttle rate                 CPU throttling, 1 for none
//   network mbits ms              a connection of that many Mbit/s each way and that round trip
//   offline on                    whether no request reaches the server, as when it is away
//   hold pattern [first] [answers]
//                                 keeps the requests whose address matches (`*/live?*`) in the browser,
//                                 the first so many of them or all; with `answers`, the server has
//                                 the request, and its answer is what is kept
//   held                          how many it has kept so far
//   release [pattern]             lets those it keeps go, and every later one, of one pattern or all
//   refuse pattern                answers those it keeps of one pattern `502`, as a proxy does, and
//                                 lets every later one go
//   trace                         starts a DevTools trace
//   traceEnd seconds [skip]       ends it, and answers the numbers of `seconds` of it, from `skip`
//                                 seconds in (1 by default)
//   clearCache                    empties the browser's cache, so that the next page is a first visit
//   metrics                       Chrome's own counts of the page: LayoutCount, ScriptDuration and so on
//   screenshot path               writes a PNG
//   problems                      the CSP violations, script errors, console errors and native
//                                 dialogs since the last call, and clears them
//
// A page that opens a native alert, confirm or prompt is a failure (`problems` lists it under
// `dialogs`, and the dialog is dismissed): fusenet asks in its own <dialog>, which a test answers
// through the page. A beforeunload prompt is accepted, so a test can leave a page. Nothing is
// installed: the protocol is spoken over Node's built-in WebSocket.
import { writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { analyze } from './analyze.mjs';
import { launchChrome, sleep } from './cdp.mjs';

const options = JSON.parse(process.argv[2]);
const chrome = await launchChrome(options);
const { send, evaluate } = chrome;

const problems = { csp: [], errors: [], console: [], dialogs: [] };
chrome.on('Runtime.exceptionThrown', (p) => problems.errors.push(p.exceptionDetails.exception?.description ?? p.exceptionDetails.text));
chrome.on('Log.entryAdded', (p) => {
  if (p.entry.level === 'error') problems.console.push(`${p.entry.source}: ${p.entry.text}`);
});
chrome.on('Runtime.consoleAPICalled', (p) => {
  if (p.type === 'error') problems.console.push(`console: ${p.args.map((a) => a.value ?? a.description).join(' ')}`);
});
chrome.on('Page.javascriptDialogOpening', (p) => {
  const leaving = p.type === 'beforeunload';
  if (!leaving) problems.dialogs.push(`${p.type}: ${p.message}`);
  send('Page.handleJavaScriptDialog', { accept: leaving }).catch(() => {});
});

await send('Page.enable');
await send('Runtime.enable');
await send('Log.enable');
await send('Network.enable');
await send('Page.addScriptToEvaluateOnNewDocument', {
  source: `
    window.__fusenet = { csp: [], errors: [] };
    document.addEventListener('securitypolicyviolation', (e) => window.__fusenet.csp.push(e.violatedDirective + ' ' + e.blockedURI));
    window.addEventListener('error', (e) => window.__fusenet.errors.push(String(e.message)));
    window.addEventListener('unhandledrejection', (e) => window.__fusenet.errors.push(String(e.reason)));
  `,
});

// What the page itself saw, taken before it is left.
const harvest = async () => {
  try {
    const seen = await evaluate('JSON.stringify(window.__fusenet || {csp: [], errors: []})');
    const { csp = [], errors = [] } = JSON.parse(seen);
    problems.csp.push(...csp);
    problems.errors.push(...errors);
    await evaluate('window.__fusenet = { csp: [], errors: [] }');
  } catch { /* no page yet */ }
};

const waitFor = async (expression, timeoutMs = 10000) => {
  const started = Date.now();
  let last;
  while (Date.now() - started < timeoutMs) {
    try {
      last = await evaluate(expression);
      if (last) return last;
    } catch (error) {
      last = String(error);
    }
    await sleep(50);
  }
  throw new Error(`waitFor timed out after ${timeoutMs} ms: ${expression} (last: ${JSON.stringify(last)})`);
};

const holds = new Map();
const isOf = (pattern, url) => new RegExp(`^${pattern.split('*').map((part) => part.replace(/[.+?^${}()|[\]\\]/g, '\\$&')).join('.*')}$`).test(url);
chrome.on('Fetch.requestPaused', ({ requestId, request, responseStatusCode, responseErrorReason }) => {
  const answered = responseStatusCode !== undefined || responseErrorReason !== undefined;
  const hold = [...holds].find(([pattern, { answers, first, kept }]) => answers === answered && kept.length < first && isOf(pattern, request.url));
  if (hold) hold[1].kept.push(requestId);
  else send('Fetch.continueRequest', { requestId }).catch(() => {});
});
const holdThese = () => send('Fetch.enable', {
  patterns: [...holds].map(([urlPattern, { answers }]) => ({ urlPattern, requestStage: answers ? 'Response' : 'Request' })),
});

let trace = null;

const commands = {
  async goto({ url, timeoutMs = 30000 }) {
    await harvest();
    const loaded = new Promise((resolve) => chrome.on('Page.loadEventFired', resolve));
    // Chrome can wait for response headers before it answers Page.navigate.
    const navigate = async () => {
      const nav = await send('Page.navigate', { url });
      if (nav.errorText) throw new Error(`${url}: ${nav.errorText}`);
      await loaded;
      return evaluate('location.href');
    };
    let timer;
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`${url}: navigation timed out after ${timeoutMs} ms`)), timeoutMs);
    });
    try { return await Promise.race([navigate(), deadline]); }
    finally { clearTimeout(timer); }
  },
  eval: ({ expr }) => evaluate(expr),
  waitFor: ({ expr, timeoutMs }) => waitFor(expr, timeoutMs),
  click: ({ selector }) => evaluate(`(async () => { for (let i = 0; i < 300 && (!document.querySelector(${JSON.stringify(selector)}) || document.querySelector('.htmx-added, .htmx-settling')); i++) await new Promise((r) => setTimeout(r, 10)); const e = document.querySelector(${JSON.stringify(selector)}); if (!e) throw new Error('no element ' + ${JSON.stringify(selector)}); e.click(); return true; })()`),
  async files({ selector, paths }) {
    const { root } = await send('DOM.getDocument', { depth: 0 });
    const { nodeId } = await send('DOM.querySelector', { nodeId: root.nodeId, selector });
    if (!nodeId) throw new Error(`no element ${selector}`);
    await send('DOM.setFileInputFiles', { files: paths, nodeId });
    return true;
  },
  async drag({ phase, paths, x = 400, y = 300 }) {
    await send('Input.dispatchDragEvent', { type: phase, x, y, data: { items: [], files: paths, dragOperationsMask: 1 } });
    return true;
  },
  async press({ key, shift = false }) {
    const codes = { ArrowDown: 40, ArrowUp: 38, Home: 36, End: 35, Escape: 27, Tab: 9, Enter: 13 };
    const code = codes[key];
    if (!code) throw new Error(`no key ${key}`);
    const event = { key, code: key, windowsVirtualKeyCode: code, nativeVirtualKeyCode: code, modifiers: shift ? 8 : 0 };
    await send('Input.dispatchKeyEvent', { type: key === 'Enter' ? 'keyDown' : 'rawKeyDown', ...event, ...(key === 'Enter' ? { text: '\r' } : {}) });
    await send('Input.dispatchKeyEvent', { type: 'keyUp', ...event });
    return true;
  },
  async permit({ origin, permissions }) {
    await send('Browser.grantPermissions', { origin, permissions });
    await send('Emulation.setFocusEmulationEnabled', { enabled: true });
    return true;
  },
  cookie: ({ name, value, url }) => send('Network.setCookie', { name, value, url }).then(() => true),
  viewport: ({ width, height, mobile, scale = 1 }) => send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: scale, mobile: Boolean(mobile) }).then(() => true),
  timeZone: ({ value }) => send('Emulation.setTimezoneOverride', { timezoneId: value }).then(() => true),
  scheme: ({ value }) => send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value }] }).then(() => true),
  async face({ value }) {
    await send('Page.setFontSizes', { fontSizes: { standard: value === 'large' ? 19 : 16 } });
    return evaluate(`document.documentElement.style.setProperty('--font', '${value === 'wide' ? 'monospace' : ''}'); true`);
  },
  throttle: ({ rate }) => send('Emulation.setCPUThrottlingRate', { rate }).then(() => true),
  async network({ mbits, ms }) {
    const throughput = (mbits * 1e6) / 8;
    await send('Network.emulateNetworkConditions', {
      offline: false,
      latency: ms,
      downloadThroughput: throughput,
      uploadThroughput: throughput,
    });
    return true;
  },
  offline: ({ on }) => send('Network.emulateNetworkConditions', { offline: on, latency: 0, downloadThroughput: -1, uploadThroughput: -1 }).then(() => true),
  async hold({ pattern, first = Infinity, answers = false }) {
    holds.set(pattern, { first, answers, kept: [] });
    await holdThese();
    return true;
  },
  held: async () => [...holds.values()].reduce((count, { kept }) => count + kept.length, 0),
  async release({ pattern }) {
    const kept = pattern ? holds.get(pattern).kept : [...holds.values()].flatMap((hold) => hold.kept);
    if (pattern) holds.delete(pattern);
    else holds.clear();
    // One that the page gave up meanwhile is gone.
    for (const requestId of kept) await send('Fetch.continueRequest', { requestId }).catch(() => {});
    await (holds.size > 0 ? holdThese() : send('Fetch.disable'));
    return true;
  },
  async refuse({ pattern }) {
    const { kept } = holds.get(pattern);
    holds.delete(pattern);
    for (const requestId of kept) await send('Fetch.fulfillRequest', { requestId, responseCode: 502 });
    await (holds.size > 0 ? holdThese() : send('Fetch.disable'));
    return true;
  },
  async trace() {
    const events = [];
    chrome.on('Tracing.dataCollected', (p) => events.push(...p.value));
    const done = new Promise((resolve) => chrome.on('Tracing.tracingComplete', resolve));
    await send('Tracing.start', {
      traceConfig: {
        recordMode: 'recordAsMuchAsPossible',
        includedCategories: [
          'devtools.timeline', 'disabled-by-default-devtools.timeline', 'disabled-by-default-devtools.timeline.frame',
          'blink.user_timing', 'loading', 'latencyInfo', 'v8.execute', 'toplevel', 'benchmark', 'rail', 'cc', 'viz',
        ],
      },
    });
    trace = { events, done };
    return true;
  },
  async traceEnd({ seconds, skip = 1 }) {
    if (!trace) throw new Error('no trace was started');
    await send('Tracing.end');
    await trace.done;
    const { events } = trace;
    trace = null;
    return analyze(events, { skipUs: skip * 1e6, windowUs: seconds * 1e6 });
  },
  clearCache: () => send('Network.clearBrowserCache').then(() => true),
  async metrics() {
    await send('Performance.enable');
    const { metrics } = await send('Performance.getMetrics');
    return Object.fromEntries(metrics.map(({ name, value }) => [name, value]));
  },
  screenshot: async ({ path }) => {
    const shot = await send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(path, Buffer.from(shot.data, 'base64'));
    return path;
  },
  async problems() {
    await harvest();
    const out = { csp: [...problems.csp], errors: [...problems.errors], console: [...problems.console], dialogs: [...problems.dialogs] };
    problems.csp.length = problems.errors.length = problems.console.length = problems.dialogs.length = 0;
    return out;
  },
};

const lines = createInterface({ input: process.stdin });
process.stdout.write(`${JSON.stringify({ ok: true, value: chrome.version })}\n`);
for await (const line of lines) {
  if (!line.trim()) continue;
  let reply;
  try {
    const command = JSON.parse(line);
    if (command.cmd === 'quit') break;
    const run = commands[command.cmd];
    if (!run) throw new Error(`no command ${command.cmd}`);
    reply = { ok: true, value: await run(command) };
  } catch (error) {
    reply = { ok: false, error: String(error?.message ?? error) };
  }
  process.stdout.write(`${JSON.stringify(reply)}\n`);
}
await chrome.close();
process.exit(0);
