#!/usr/bin/env bash
# 移动端绑定：uniffi 生成 Swift/Kotlin + Swift 侧真实调用（连 daemon 列会话读输出）。
#
# 覆盖 ADR-0002/0010 的「移动壳无业务逻辑」前提：移动壳只调用内核导出的最小 API。
# Kotlin 侧本机无 JDK，仅验证生成成功（与 spikes/m0/s5-uniffi 的结论一致）。
set -euo pipefail

[ "$(uname)" = "Darwin" ] || { echo "e2e-mobile-bindings SKIP（需要 macOS + swiftc）"; exit 0; }
if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

command -v swiftc >/dev/null 2>&1 || { echo "e2e-mobile-bindings SKIP（无 swiftc）"; exit 0; }

cargo build --quiet -p chorus-mobile-core --bin chorus-uniffi-bindgen
cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-mobile.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; sleep 0.2; rm -rf "$tmp"; }
trap cleanup EXIT

lib="target/debug/libchorus_mobile_core.dylib"
[ -f "$lib" ] || { echo "缺少 cdylib: $lib"; exit 1; }

# 1) 生成 Swift 与 Kotlin 绑定
cargo run -q -p chorus-mobile-core --bin chorus-uniffi-bindgen -- \
  generate --library "$lib" --language swift --out-dir "$tmp/swift" >/dev/null
[ -s "$tmp/swift/chorus_mobile_core.swift" ] || { echo "Swift 绑定生成失败"; exit 1; }
swiftc -parse "$tmp/swift/chorus_mobile_core.swift" || { echo "Swift 绑定语法错误"; exit 1; }
echo "mobile-swift-bindings-ok: $(wc -l <"$tmp/swift/chorus_mobile_core.swift" | tr -d ' ') 行，语法通过"

cargo run -q -p chorus-mobile-core --bin chorus-uniffi-bindgen -- \
  generate --library "$lib" --language kotlin --out-dir "$tmp/kotlin" >/dev/null 2>&1 || true
kt=$(find "$tmp/kotlin" -name "*.kt" | head -1)
[ -n "$kt" ] && [ -s "$kt" ] || { echo "Kotlin 绑定生成失败"; exit 1; }
echo "mobile-kotlin-bindings-ok: $(wc -l <"$kt" | tr -d ' ') 行（本机无 JDK，仅验证生成）"

# 2) Swift 侧真实调用：连 daemon → 列会话 → 读输出
./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/d.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/d.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/d.log" || { echo "daemon 未就绪"; exit 1; }

$CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf '\\$ cargo test\\ntest result: ok. 150 passed\\n'; sleep 60" \
  --agent swift-test --workspace /tmp >/dev/null
sleep 1

cat >"$tmp/main.swift" <<SWIFT
import Foundation

func callMobile() throws {
    let handle = try connect(target: .socket(path: "$tmp/d.sock"))
    let sessions = try handle.sessions()
    guard let row = sessions.first(where: { \$0.agent == "swift-test" }) else {
        print("FAIL no-swift-test-session")
        exit(1)
    }
    print("swift-session-ok: \(row.agent) state=\(row.state) results=\(row.resultsCount)")
    let output = try handle.sessionOutput(session: row.id, tailBytes: 32768)
    guard output.contains("test result: ok") else {
        print("FAIL output-missing")
        exit(1)
    }
    print("swift-output-ok: \(output.count) chars")
}

@main
struct Runner {
    static func main() {
        do { try callMobile() } catch { print("FAIL \(error)"); exit(1) }
    }
}
SWIFT

swiftc -parse-as-library -o "$tmp/app" \
  -import-objc-header "$tmp/swift/chorus_mobile_coreFFI.h" \
  "$tmp/swift/chorus_mobile_core.swift" "$tmp/main.swift" \
  -L target/debug -lchorus_mobile_core || { echo "Swift 链接失败"; exit 1; }

DYLD_LIBRARY_PATH="$repo/target/debug" "$tmp/app" | tee "$tmp/run.out"
grep -q "swift-session-ok" "$tmp/run.out" || { echo "Swift 未取到会话"; exit 1; }
grep -q "swift-output-ok" "$tmp/run.out" || { echo "Swift 未取到输出"; exit 1; }

echo "e2e-mobile-bindings OK: Swift 绑定生成+真实调用（连 daemon 列会话读输出）/ Kotlin 仅生成"
