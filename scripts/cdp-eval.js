// Evaluates a JS expression inside the Tauri WebView2 page via the Chrome DevTools Protocol.
// Requires the app to be launched with WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9223
// Usage: node scripts/cdp-eval.js "<js expression>"
const expression = process.argv[2] || '1+1';
const port = process.env.CDP_PORT || '9223';

async function main() {
  const targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
  const page = targets.find(t => t.type === 'page') || targets[0];
  if (!page) throw new Error('no page target: ' + JSON.stringify(targets));
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  let id = 0;
  const pending = new Map();
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) {
      pending.get(msg.id)(msg);
      pending.delete(msg.id);
    }
  };
  await new Promise((resolve, reject) => {
    ws.onopen = resolve;
    ws.onerror = (e) => reject(new Error('ws error: ' + (e.message || 'unknown')));
  });
  const send = (method, params) => new Promise((resolve) => {
    const msgId = ++id;
    pending.set(msgId, resolve);
    ws.send(JSON.stringify({ id: msgId, method, params }));
  });
  const res = await send('Runtime.evaluate', {
    expression,
    awaitPromise: true,
    returnByValue: true,
  });
  console.log(JSON.stringify(res.result, null, 2));
  ws.close();
  process.exit(0);
}
main().catch((e) => { console.error('CDP ERROR:', e.message); process.exit(1); });
