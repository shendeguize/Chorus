// 用 Chrome DevTools Protocol 驱动 Web 壳做真实交互（点击/输入/读取 DOM）。
//
// 用法：node cdp-drive.mjs <page-url> <peer-pubkey> <sealed-from-peer> <expected-vault-name>
// 输出：PASS 行（含 SAS 与导入结果），失败则非零退出。
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [pageUrl, peerPubkey, sealedFromPeer, expectedName] = process.argv.slice(2);
if (!pageUrl || !peerPubkey || !sealedFromPeer || !expectedName) {
  console.error("用法: node cdp-drive.mjs <page-url> <peer-pubkey> <sealed> <expected-name>");
  process.exit(2);
}

const CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const port = 9333 + Math.floor(Math.random() * 400);
const profile = mkdtempSync(join(tmpdir(), "chorus-cdp-"));
const chrome = spawn(
  CHROME,
  [
    "--headless=new",
    "--disable-gpu",
    "--no-first-run",
    "--no-default-browser-check",
    `--remote-debugging-port=${port}`,
    `--user-data-dir=${profile}`,
    pageUrl,
  ],
  { stdio: "ignore" }
);

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const cleanup = () => {
  try { chrome.kill("SIGKILL"); } catch {}
  try { rmSync(profile, { recursive: true, force: true }); } catch {}
};
process.on("exit", cleanup);

async function getJson(path) {
  const res = await fetch(`http://127.0.0.1:${port}${path}`);
  return await res.json();
}

let target = null;
for (let i = 0; i < 100; i++) {
  try {
    const list = await getJson("/json/list");
    target = list.find(
      (t) => t.type === "page" && t.webSocketDebuggerUrl && (t.url || "").includes("127.0.0.1")
    );
    if (target) break;
  } catch {}
  await sleep(100);
}
if (!target) { console.error("CDP: 未找到页面 target"); process.exit(1); }

const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  ws.onopen = resolve;
  ws.onerror = reject;
});
let nextId = 1;
const pending = new Map();
ws.onmessage = (event) => {
  const msg = JSON.parse(event.data);
  if (msg.id && pending.has(msg.id)) {
    const { resolve, reject } = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) reject(new Error(JSON.stringify(msg.error)));
    else resolve(msg.result);
  }
};
function send(method, params = {}) {
  const id = nextId++;
  ws.send(JSON.stringify({ id, method, params }));
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
}
async function evaluate(expression) {
  const result = await send("Runtime.evaluate", {
    expression,
    awaitPromise: true,
    returnByValue: true,
  });
  if (result.exceptionDetails) {
    throw new Error("JS 异常: " + JSON.stringify(result.exceptionDetails.exception?.description ?? result.exceptionDetails));
  }
  return result.result?.value;
}
async function waitFor(expression, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await evaluate(expression)) return true;
    await sleep(150);
  }
  return false;
}

await send("Runtime.enable");
await send("Page.enable");

// 1) 等页面连上 daemon 并渲染本机公钥
if (!(await waitFor(`(document.getElementById('device-pubkey')?.textContent || '').match(/[0-9a-f]{64}/) !== null`))) {
  console.error("CDP: 页面未显示设备公钥");
  process.exit(1);
}

// 2) 发起配对
await evaluate(`(() => {
  const input = document.getElementById('peer-pubkey');
  input.value = ${JSON.stringify(peerPubkey)};
  input.dispatchEvent(new Event('input'));
  document.getElementById('pair-init').click();
  return true;
})()`);
if (!(await waitFor(`(document.getElementById('pairing')?.textContent || '').includes('SAS=')`))) {
  console.error("CDP: 未显示配对 SAS");
  process.exit(1);
}
const pairingText = await evaluate(`document.getElementById('pairing').textContent`);
const sas = /SAS=(\d{6})/.exec(pairingText)?.[1];
if (!sas) { console.error("CDP: 未解析到 SAS: " + pairingText); process.exit(1); }

// 3) 确认 → 生成密文
await evaluate(`document.getElementById('pair-confirm').click()`);
if (!(await waitFor(`document.getElementById('pair-sealed').value.length > 20`))) {
  console.error("CDP: 确认后未生成密文");
  process.exit(1);
}
const sealedForPeer = await evaluate(`document.getElementById('pair-sealed').value`);

// 4) 导入对端密文并完成
await evaluate(`(() => {
  const area = document.getElementById('pair-sealed');
  area.value = ${JSON.stringify(sealedFromPeer)};
  area.dispatchEvent(new Event('input'));
  document.getElementById('pair-complete').click();
  return true;
})()`);
if (!(await waitFor(`(document.getElementById('vault-list')?.textContent || '').includes(${JSON.stringify(expectedName)})`))) {
  console.error("CDP: 导入后保险库未出现目标凭据");
  process.exit(1);
}

console.log(`CDP-PASS sas=${sas} sealed_for_peer_len=${sealedForPeer.length} imported=${expectedName}`);
cleanup();
process.exit(0);
