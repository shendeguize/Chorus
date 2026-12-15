#!/usr/bin/env bash
# 发布产物体检：解包后**实际运行**，而不只是看文件在不在。
#
# 动机：v0.9.65–v0.9.69 五轮里发现的问题全在「打包与分发」层，
# 代码本身没问题、CI 全绿、门禁全绿，但用户拿到的包用不了：
#   - Windows：daemon 未实现，一运行就退出
#   - Linux：产物要求 GLIBC_2.39，老发行版跑不了
#   - macOS：.app 里没有 chorus-daemon，双击后后端起不来
# 这些**只有解包后真的跑一次才能发现**，所以做成脚本，在构建 job 里就地跑。
#
# 用法：scripts/verify-artifact.sh <tar.gz 路径>
set -uo pipefail
cd "$(dirname "$0")/.."

archive=${1:?用法: scripts/verify-artifact.sh <tar.gz>}
[ -f "$archive" ] || { echo "找不到产物: $archive"; exit 1; }

work=$(mktemp -d "${TMPDIR:-/tmp}/chorus-verify.XXXXXX")
trap 'chmod -R u+rwx "$work" 2>/dev/null; rm -rf "$work" 2>/dev/null' EXIT

tar -xzf "$archive" -C "$work" || { echo "解包失败: $archive"; exit 1; }
root=$(find "$work" -mindepth 1 -maxdepth 1 -type d | head -1)
[ -n "$root" ] || { echo "包内没有顶层目录"; exit 1; }
name=$(basename "$root")
echo "==> 体检 $name"

fail=0
ok() { echo "  ok   $1"; }
bad() { echo "  FAIL $1"; fail=1; }

# 1) 三个可执行文件必须在（Windows 带 .exe）
for bin in chorus-daemon chorus-cli chorus-tui; do
  if [ -x "$root/$bin" ] || [ -x "$root/$bin.exe" ]; then ok "包含 $bin"
  else bad "缺少 $bin"; fi
done

# 2) 文档必须在
# **README 里每一个相对链接**都必须在包内能打开。
# 不硬编码清单：清单会长歪 —— v0.9.108 补了 5 份 docs，实测仍有 7 个 404
# （CONTRIBUTING/SECURITY/TRADEMARKS、两张产品截图、ADR、status-snapshot、verification-log）。
if [ -f "$root/README.md" ]; then
  missing=""
  while IFS= read -r rel; do
    [ -n "$rel" ] || continue
    [ -f "$root/$rel" ] || missing="$missing $rel"
  done <<EOF
$(grep -oE '\]\([a-zA-Z0-9_./-]+\)' "$root/README.md" | sed 's/](//;s/)//' | grep -vE '^https?://' | sort -u)
EOF
  if [ -n "$missing" ]; then
    echo "FAIL README 里这些链接在包内不存在（用户点开是 404）:${missing}"
    fail=1
  else
    ok "README 的全部相对链接在包内均可打开"
  fi
fi

for doc in README.md CHANGELOG.md LICENSE-MIT LICENSE-APACHE; do
  [ -f "$root/$doc" ] && ok "包含 $doc" || bad "缺少 $doc"
done

# 3) 平台专属说明文件
case "$name" in
  *windows*) [ -f "$root/先读我-WINDOWS-NOT-READY.txt" ] && ok "含 Windows 说明" || bad "缺少 Windows 说明" ;;
  *linux*)   [ -f "$root/LINUX-先读我-无桌面壳.txt" ] && ok "含 Linux 说明" || bad "缺少 Linux 说明" ;;
esac

# 4) Linux：glibc 下限不能高于 2.35（Ubuntu 22.04 / Debian 12 的上限）
#    用 strings 查符号版本，这是实测出来的手段（v0.9.69 靠它发现 2.39 的问题）。
case "$name" in
  *linux*)
    for bin in chorus-daemon chorus-cli chorus-tui; do
      [ -f "$root/$bin" ] || continue
      top=$(strings "$root/$bin" 2>/dev/null | grep -oE "GLIBC_2\.[0-9]+" | sort -u -V | tail -1)
      if [ -z "$top" ]; then
        ok "$bin 无 glibc 符号要求（静态链接或非 glibc）"
      else
        ver=${top#GLIBC_}
        # 若 2.35 比 ver 小，则 ver > 2.35 → 超限。
        # （最初写成 sort -V | head -1 == ver，逻辑反了，把 2.39 判成 ok —— 实测发现。）
        lower=$(printf '%s\n2.35\n' "$ver" | sort -V | head -1)
        if [ "$lower" = "2.35" ] && [ "$ver" != "2.35" ]; then
          bad "$bin 要求 ${top}，高于 2.35（Ubuntu 22.04 / Debian 12 将无法运行）"
        else
          ok "$bin glibc 下限 $top"
        fi
      fi
    done
    ;;
esac

# 5) 真的跑一次：daemon 能起、CLI 能连、能建会话拿到输出。
#    这一步只有在本机能执行该平台二进制时才有意义。
runnable=0
case "$(uname -s)" in
  Darwin) case "$name" in *apple-darwin*) 
            # 只跑与当前架构匹配的包（x86_64 包在无 Rosetta 的机器上跑不了）
            arch=$(uname -m)
            # 包名里的架构前缀 vs 本机架构
            # 注意：name 形如 chorus-aarch64-apple-darwin，所以模式要带前导 *
            case "$name" in
              *aarch64-*) [ "$arch" = "arm64" ] && runnable=1 ;;
              *x86_64-*)  [ "$arch" = "x86_64" ] && runnable=1 ;;
            esac
          ;; esac ;;
  Linux)  case "$name" in *linux*) runnable=1 ;; esac ;;
esac

if [ "$runnable" = "1" ]; then
  port=$(python3 -c "import socket;s=socket.socket();s.bind(('127.0.0.1',0));print(s.getsockname()[1]);s.close()")
  "$root/chorus-daemon" --tcp "127.0.0.1:$port" --token vt --data-dir "$work/data" >"$work/d.log" 2>&1 &
  dpid=$!
  up=0
  for _ in $(seq 1 60); do
    grep -q READY "$work/d.log" 2>/dev/null && { up=1; break; }
    sleep 0.2
  done
  if [ "$up" = "1" ]; then
    ok "daemon 可启动（TCP ${port}）"
    sid=$("$root/chorus-cli" --tcp "127.0.0.1:$port" --token vt create --program sh \
      --arg -c --arg "printf 'ARTIFACT_OK\n'; sleep 10" --agent va --workspace "$work" 2>/dev/null)
    if [ -n "$sid" ]; then
      got=0
      for _ in $(seq 1 40); do
        if "$root/chorus-cli" --tcp "127.0.0.1:$port" --token vt snapshot "$sid" 2>/dev/null | grep -q ARTIFACT_OK; then
          got=1; break
        fi
        sleep 0.2
      done
      [ "$got" = "1" ] && ok "建会话并收到输出" || bad "会话未产生输出"
    else
      bad "无法创建会话"
    fi
  else
    bad "daemon 未能启动：$(head -2 "$work/d.log" | tr '\n' ' ')"
  fi
  kill "$dpid" 2>/dev/null || true
else
  echo "  --   跳过实际运行（本机不能执行该平台二进制）"
fi

if [ "$fail" -ne 0 ]; then
  echo "体检未通过: $name"
  exit 1
fi
echo "体检通过: $name"
