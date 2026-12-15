#!/usr/bin/env bash
# 本地构建缓存清理：控制 target/ 体积，避免磁盘被吃满。
#
# 背景：target/debug/build 会为每个依赖的每个构建脚本保留**历史哈希目录**，
# 反复 cargo build / 切分支后会累积到几十 GB（本项目曾到 77 GB 并写满磁盘，
# 导致 daemon 静默失败、E2E 报出各种无关错误）。
#
# 用法：
#   ./scripts/clean-cache.sh            # 保守：只删过期哈希目录 + incremental，保留可直接运行的产物
#   ./scripts/clean-cache.sh --aggressive   # 彻底：cargo clean（下次全量重编）
#   ./scripts/clean-cache.sh --dry-run      # 只看会删什么
set -euo pipefail
cd "$(dirname "$0")/.."

mode=${1:-conservative}
[ "$mode" = "--aggressive" ] && mode=aggressive
[ "$mode" = "--dry-run" ] && mode=dryrun

before=$(df -k . | awk 'NR==2{print $4}')
target_kb=$(du -sk target 2>/dev/null | awk '{print $1}' || echo 0)
printf '清理前：target 占 %s，磁盘可用 %s GB\n' \
  "$(numfmt --to=iec-i --suffix=B $((target_kb * 1024)) 2>/dev/null || echo "${target_kb}K")" \
  "$((before / 1024 / 1024))"

if [ "$mode" = "aggressive" ]; then
  echo "==> cargo clean（下次构建需全量重编）"
  cargo clean
else
  # 每个 crate 的 build/<hash> 目录：只保留最新的一个哈希，其余删掉。
  # 旧哈希是历史构建留下的，当前产物不依赖它们。
  removed=0
  if [ -d target/debug/build ]; then
    for crate_dir in target/debug/build/*/; do
      [ -d "$crate_dir" ] || continue
      # 该 crate 下的哈希目录，按修改时间排序，保留最新。
      # 注意：macOS 自带 bash 3.2 没有 mapfile，必须用命令替换（已验证踩过）。
      for h in $(ls -1dt "$crate_dir"*/ 2>/dev/null | tail -n +2); do
        if [ "$mode" = "dryrun" ]; then
          echo "  将删除 $h"
        else
          rm -rf "$h"
        fi
        removed=$((removed + 1))
      done
    done
  fi

  # 跨平台 target 目录（<target-triple>/debug/build）也是同样的历史哈希累积。
  # 本项目加入 wasm / iOS / Windows 交叉构建后，这些目录会吃到大头 ——
  # 实测 aarch64-apple-ios-sim 1540 M，其中 1254 M 是 build 历史哈希。
  # 之前 clean-cache 只处理 target/debug/build，完全没覆盖它们。
  for tdir in target/*/debug/build; do
    [ -d "$tdir" ] || continue
    case "$tdir" in target/debug/*) continue ;; esac
    for crate_dir in "$tdir"/*/; do
      [ -d "$crate_dir" ] || continue
      for h in $(ls -1dt "$crate_dir"*/ 2>/dev/null | tail -n +2); do
        if [ "$mode" = "dryrun" ]; then
          echo "  将删除 $h"
        else
          rm -rf "$h"
        fi
        removed=$((removed + 1))
      done
    done
  done

  # 跨平台 target 的 incremental 同理
  for inc in target/*/debug/incremental; do
    [ -d "$inc" ] || continue
    case "$inc" in target/debug/*) continue ;; esac
    if [ "$mode" = "dryrun" ]; then
      echo "  将删除 ${inc}（$(du -sh "${inc}" 2>/dev/null | cut -f1)）"
    else
      rm -rf "$inc"
    fi
  done

  # incremental 编译缓存：删掉不影响下次正确构建，只是重编稍慢
  if [ -d target/debug/incremental ]; then
    if [ "$mode" = "dryrun" ]; then
      echo "  将删除 target/debug/incremental（$(du -sh target/debug/incremental 2>/dev/null | cut -f1)）"
    else
      rm -rf target/debug/incremental
    fi
  fi
  echo "==> 删除 $removed 个过期哈希目录 + incremental"
fi

after=$(df -k . | awk 'NR==2{print $4}')
after_kb=$(du -sk target 2>/dev/null | awk '{print $1}' || echo 0)
printf '清理后：target 占 %s，磁盘可用 %s GB（释放 %s GB）\n' \
  "$(numfmt --to=iec-i --suffix=B $((after_kb * 1024)) 2>/dev/null || echo "${after_kb}K")" \
  "$((after / 1024 / 1024))" \
  "$(( (after - before) / 1024 / 1024 ))"
