// S6：在 JS 引擎里加载 wasm，验证协议编码/解码往返。
import { readFileSync } from "node:fs";
import assert from "node:assert";

const path = new URL("./target/wasm32-unknown-unknown/release/chorus_spike_s6_wasm_client.wasm", import.meta.url);
const bytes = readFileSync(path);
const { instance } = await WebAssembly.instantiate(bytes, {});
const e = instance.exports;

assert.strictEqual(e.proto_major(), 1, "proto major 应为 1");
const len = Number(e.encode_sample(7n));
assert.ok(len > 0, "encode_sample 应返回帧长度");
assert.strictEqual(e.decode_ok(len), 1, "帧应能解码且 payload 一致");
assert.strictEqual(e.decode_ok(len - 1), 0, "截断帧应被拒绝");

const memory = new Uint8Array(e.memory.buffer, Number(e.buffer_ptr()), len);
console.log(
  `PASS proto=${e.proto_major()} frame_len=${len} head=${Array.from(memory.slice(0, 8)).map((b) => b.toString(16).padStart(2, "0")).join(" ")}`
);
