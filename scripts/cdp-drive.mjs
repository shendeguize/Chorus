// 用 Chrome DevTools Protocol 驱动 Web 壳做真实交互（点击/输入/读取 DOM）。
//
// 用法：
//   node cdp-drive.mjs pairing <page-url> <peer-pubkey> <sealed-from-peer> <expected-vault-name>
//   node cdp-drive.mjs session <page-url>
// 输出：PASS 行，失败则非零退出。
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [mode, pageUrl, arg2, arg3, arg4] = process.argv.slice(2);
// `--self-test` 不需要 page-url（无 Chrome 的自测，见下方 judgeScriptResult）。
if (mode !== "--self-test" && (!mode || !pageUrl)) {
  console.error("用法: node cdp-drive.mjs <pairing|session> <page-url> [args...]");
  process.exit(2);
}

// 判定 script 模式的结果：**纯函数**，便于无 Chrome 自测（`--self-test`）。
// 返回 { ok, reason }。
export function judgeScriptResult(text, mustContainArg) {
  if (/^FAIL\b/.test(String(text).trim())) {
    return { ok: false, reason: "脚本报告失败 " + String(text).slice(0, 300) };
  }
  const mustContain = (mustContainArg || "").split("|").filter(Boolean);
  const missing = mustContain.filter((needle) => !String(text).includes(needle));
  if (missing.length > 0) {
    return { ok: false, reason: "结果缺少 " + missing.join(", ") + "；实际: " + String(text).slice(0, 300) };
  }
  return { ok: true, reason: "" };
}

// 无 Chrome 自测：确认真 FAIL 字符串会被判失败（v0.9.163 修的那个洞）。
if (mode === "--self-test") {
  const cases = [
    ["FAIL no-share-url: ", "", false],
    ["FAIL something", "step-x", false],
    ["step-a,step-b", "step-a|step-b", true],
    ["step-a,step-b", "", true],
    ["step-a", "step-b", false],
    ["", "", true],
  ];
  let bad = 0;
  for (const [text, must, want] of cases) {
    const got = judgeScriptResult(text, must).ok;
    if (got !== want) {
      console.error("cdp-drive self-test: " + JSON.stringify(text) + " must=" + JSON.stringify(must) + " → got " + got + " want " + want);
      bad++;
    }
  }
  if (bad > 0) process.exit(1);
  console.log("cdp-drive self-test OK (" + cases.length + " cases)");
  process.exit(0);
}

// 多平台查找 Chrome/Chromium：CI（Linux）与其它机器上路径不同。
// 找不到时给出清晰错误，让调用方决定跳过而不是报「Web 一致性失败」。
function findChrome() {
  const candidates = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/snap/bin/chromium",
  ];
  for (const p of candidates) {
    try { if (existsSync(p)) return p; } catch {}
  }
  return process.env.CHROME_PATH || null;
}
// CHORUS_NO_CHROME=1 可强制模拟「没有浏览器」，
// 用于验证调用方在 CI（无 Chrome）时的跳过逻辑是否正确。
const CHROME = process.env.CHORUS_NO_CHROME === "1" ? null : findChrome();
if (!CHROME) {
  console.error("找不到 Chrome/Chromium（可用 CHROME_PATH 指定）。需要浏览器交互的检查请跳过。");
  process.exit(3);   // 专用退出码：表示「环境缺浏览器」，调用方据此跳过
}
const port = 9333 + Math.floor(Math.random() * 400);
const profile = mkdtempSync(join(tmpdir(), "chorus-cdp-"));
// 下载一律落到临时 profile，绝不污染系统 ~/Downloads
const downloadDir = join(profile, "downloads");
const launchArgs = () => [
  "--headless=new",
  "--disable-gpu",
  "--no-first-run",
  "--no-default-browser-check",
  `--user-data-dir=${profile}`,
  `--disk-cache-dir=${join(profile, "cache")}`,
  `--remote-debugging-port=${port}`,
  pageUrl,
];
const chromeStdio = process.env.CDP_DEBUG ? "inherit" : "ignore";
if (process.env.CDP_DEBUG) {
  console.error("CDP debug argv:", JSON.stringify(process.argv.slice(2)));
  console.error("CDP debug launchArgs:", JSON.stringify(launchArgs()));
}
let chrome = spawn(CHROME, launchArgs(), { stdio: chromeStdio });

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
for (let attempt = 0; attempt < 2 && !target; attempt++) {
  for (let i = 0; i < 80; i++) {
    try {
      const list = await getJson("/json/list");
      target = list.find(
        (t) => t.type === "page" && t.webSocketDebuggerUrl && (t.url || "").includes("127.0.0.1")
      );
      if (target) break;
    } catch {}
    await sleep(125);
  }
  if (!target && attempt === 0) {
    // headless 启动偶发失败：重启一次
    try { chrome.kill("SIGKILL"); } catch {}
    await sleep(300);
    chrome = spawn(CHROME, launchArgs(), { stdio: chromeStdio });
  }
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
  if (process.env.CDP_LOG_EVENTS && (msg.method === "Runtime.exceptionThrown" || msg.method === "Runtime.consoleAPICalled")) {
    console.error("CDP-EVENT:", JSON.stringify(msg.params).slice(0, 600));
  }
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
    try {
      if (await evaluate(expression)) return true;
    } catch {
      // 页面尚未就绪/元素缺失：继续等待
    }
    await sleep(150);
  }
  return false;
}

await send("Runtime.enable");
await send("Page.enable");
// 下载重定向到临时目录（page 级），防止落到 ~/Downloads
try {
  await send("Page.setDownloadBehavior", { behavior: "allow", downloadPath: downloadDir });
} catch {
  try {
    await send("Browser.setDownloadBehavior", { behavior: "allow", downloadPath: downloadDir });
  } catch (e) {
    if (process.env.CDP_DEBUG) console.error("setDownloadBehavior failed:", e.message);
  }
}
mkdirSync(downloadDir, { recursive: true });
if (process.env.CDP_RELOAD_ONCE) {
  await send("Page.navigate", { url: pageUrl });
  await sleep(1500);
}

if (mode === "pairing") {
const peerPubkey = arg2;
const sealedFromPeer = arg3;
const expectedName = arg4;
if (!peerPubkey || !sealedFromPeer || !expectedName) {
  console.error("pairing 模式需要: <peer-pubkey> <sealed> <expected-name>");
  process.exit(2);
}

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

console.log(`CDP-PASS pairing sas=${sas} sealed_for_peer_len=${sealedForPeer.length} imported=${expectedName}`);
cleanup();
process.exit(0);
}

if (mode === "dom") {
  // 通用：等待条件 → 可选执行动作 → 可选等待最终条件（用于 WASM/复杂页面）
  // 用法: dom <url> <waitExpr> [actionExpr] [finalExpr]
  const expression = arg2;
  const action = arg3;
  const finalExpression = arg4;
  if (!expression) {
    console.error("dom 模式需要 <expression>");
    process.exit(2);
  }
  if (!(await waitFor(expression, 25000))) {
    console.error("CDP: 条件超时: " + expression);
    process.exit(1);
  }
  if (action) await evaluate(action);
  let value = true;
  if (finalExpression) {
    if (!(await waitFor(finalExpression, 25000))) {
      console.error("CDP: 最终条件超时: " + finalExpression);
      process.exit(1);
    }
    value = await evaluate(finalExpression);
  } else {
    value = await evaluate(expression);
  }
  console.log("CDP-PASS dom value=" + JSON.stringify(value));
  cleanup();
  process.exit(0);
}

if (mode === "script") {
  // 通用脚本模式：等基础就绪 → 执行用户脚本（可 await）→ 返回/断言结果
  const readyExpression = arg4 && arg4.length > 0
    ? arg4
    : "(document.getElementById('out')?.textContent || '').includes('sessions=')";
  if (!(await waitFor(readyExpression, 25000))) {
    console.error("CDP: 页面未就绪");
    process.exit(1);
  }
  const script = arg2;
  if (!script) {
    console.error("script 模式需要 <script>");
    process.exit(2);
  }
  const result = await evaluate(script);
  const text = typeof result === "string" ? result : JSON.stringify(result);
  // **脚本返回的 FAIL 字符串必须让整个检查失败**（v0.9.163 修）。
  // 此前只检查 mustContain：当调用方传空 mustContain（`""`，79 处里 44 处这样）
  // 时，脚本里 `return 'FAIL ...'` 会被原样打印成 `CDP-PASS script result="FAIL ..."`
  // 并且 **exit 0** —— 那些 E2E 的失败分支从来没有让 CI 红过。
  const verdict = judgeScriptResult(text, arg3);
  if (!verdict.ok) {
    console.error("CDP: " + verdict.reason);
    cleanup();
    process.exit(1);
  }
  console.log("CDP-PASS script result=" + JSON.stringify(text.slice(0, 300)));
  cleanup();
  process.exit(0);
}

if (mode === "session") {
  // 1) 等待设备公钥（说明已连上）
  if (!(await waitFor(`(document.getElementById('device-pubkey')?.textContent || '').match(/[0-9a-f]{64}/) !== null`))) {
    console.error("CDP: 页面未连接 daemon");
    process.exit(1);
  }
  // 2) 新建演示会话并等待输出
  await evaluate(`document.getElementById('demo').click()`);
  if (!(await waitFor(`(document.getElementById('sessions')?.textContent || '').includes('demo-agent')`, 20000))) {
    console.error("CDP: 会话列表未出现 demo-agent");
    process.exit(1);
  }
  if (!(await waitFor(`(document.getElementById('output')?.textContent || '').includes('hello from web')`, 20000))) {
    console.error("CDP: 输出未出现 hello from web");
    process.exit(1);
  }
  // 3) 在页面输入并等待回显（真实 PTY 往返）
  await evaluate(`(() => {
    const input = document.getElementById('input');
    input.value = 'ping-web';
    input.dispatchEvent(new Event('input'));
    document.getElementById('send').click();
    return true;
  })()`);
  if (!(await waitFor(`(document.getElementById('output')?.textContent || '').includes('echo:ping-web')`, 20000))) {
    console.error("CDP: 未看到 PTY 回显");
    process.exit(1);
  }
  // 4) 凭据保存 + 值脱敏
  await evaluate(`(() => {
    document.getElementById('vault-name').value = 'web.key';
    document.getElementById('vault-value').value = 'sk-hidden-123';
    document.getElementById('vault-save').click();
    return true;
  })()`);
  if (!(await waitFor(`(document.getElementById('vault-list')?.textContent || '').includes('web.key')`))) {
    console.error("CDP: 凭据列表未出现 web.key");
    process.exit(1);
  }
  const leaked = await evaluate(`document.body.innerHTML.includes('sk-hidden-123')`);
  if (leaked) {
    console.error("CDP: 页面泄露了凭据明文");
    process.exit(1);
  }
  console.log("CDP-PASS session echo_ok=true vault_masked=true");
  cleanup();
  process.exit(0);
}

console.error("未知模式: " + mode);
process.exit(2);
