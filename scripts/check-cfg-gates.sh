#!/usr/bin/env bash
# 平台专属 API 必须有 cfg 保护。
#
# 动机（v0.9.120）：`std::os::unix::net::UnixStream` 用在了一个没有
# `#[cfg(unix)]` 的函数里 —— macOS 上编译正常，**Windows 上 `cargo clippy` 直接失败**。
# 本地交叉检查 `chorus-desktop` 又因 ring 的构建脚本依赖 Windows 工具链跑不了，
# 所以这类错误只能靠「CI 上真的编一次」或这条静态检查拦住。
set -uo pipefail
cd "$(dirname "$0")/.."

python3 - <<'PY'
import pathlib, re, sys

# 只在特定平台存在的路径前缀
PLATFORM_APIS = [
    ("std::os::unix", "unix"),
    ("std::os::windows", "windows"),
]

# 整个文件被 cfg 排除的模块：从 lib.rs / main.rs 里找 `#[cfg(x)] mod foo;`
def gated_modules():
    gated = {}
    for anchor in pathlib.Path('crates').rglob('src/lib.rs'):
        gated.update(_scan_mods(anchor))
    for anchor in pathlib.Path('crates').rglob('src/main.rs'):
        gated.update(_scan_mods(anchor))
    return gated

def _scan_mods(anchor):
    out = {}
    lines = anchor.read_text(errors='replace').split('\n')
    for i, line in enumerate(lines):
        m = re.match(r'^\s*(?:pub )?mod ([a-z_]+);', line)
        if not m:
            continue
        # 看上一行（或上两行）是否有 cfg
        for back in range(i - 1, max(i - 4, -1), -1):
            c = re.search(r'#\[cfg\(([^)]*)\)\]', lines[back])
            if c:
                out[m.group(1)] = c.group(1)
                break
            stripped = lines[back].strip()
            # 空行与其他属性（#[allow(..)] 等）可以跳过；
            # 实测 win_job 就是 `#[cfg(windows)]` + `#[allow(unsafe_code)]` + `mod win_job;`
            if stripped.startswith('#[') or stripped.startswith('//') or not stripped:
                continue
            break
    return out

GATED = gated_modules()

issues = []
for f in pathlib.Path('crates').rglob('*.rs'):
    if '/target/' in str(f):
        continue
    # 若该文件所属模块整体被 cfg 排除，跳过
    mod_name = f.stem
    if mod_name in GATED:
        cond = GATED[mod_name]
        if 'unix' in cond or 'windows' in cond:
            continue
    lines = f.read_text(errors='replace').split('\n')
    for no, line in enumerate(lines, 1):
        for api, plat in PLATFORM_APIS:
            if api not in line or line.lstrip().startswith('//'):
                continue
            # 向上找 8 行内的 #[cfg(...)] 或先遇到 fn 定义就停
            guarded = False
            seen_fn = False
            for back in range(no - 2, max(no - 20, -1), -1):
                prev = lines[back]
                if re.search(r'#\[cfg\([^)]*\b(not\()?' + plat + r'\b', prev):
                    guarded = True
                    break
                # 遇到 fn 定义时：如果这一行就是**包含该用法的那一层的函数头**
                # （即它在我们所在行的上方、且中间没有别的 fn），继续往上找它的 cfg；
                # 但如果已经翻越过一个 fn 头（说明我们在函数体内），就停 —— 否则会把
                # 上一个函数的 cfg 误当成本函数的保护。
                if re.match(r'^\s*(pub )?(fn|impl|struct|mod) ', prev):
                    if seen_fn:
                        break
                    seen_fn = True
                    continue
            if not guarded:
                issues.append(f"{f}:{no}: 用了 {api} 但没有 #[cfg({plat})] 保护")

# 反向检查：`#[cfg(not(<平台>))]` 的桩函数在目标平台上不会被调用，
# 缺 `allow(dead_code)` 会让 `clippy -D warnings` 在那平台上失败。
# 实测（v0.9.121）：socket_alive / find_running_daemons 的 not(unix) 桩
# 让 Windows 的 clippy 报 `function is never used` —— 本地 macOS 完全看不到。
for f in pathlib.Path('crates').rglob('*.rs'):
    if '/target/' in str(f):
        continue
    # examples/ 不参与 `clippy --all-targets -- -D warnings` 的 dead_code 检查
    if '/examples/' in str(f):
        continue
    # 整个模块被 cfg 排除时（如 Windows 上的 `mod server`），里面的桩函数根本不参与编译
    if f.stem in GATED:
        cond = GATED[f.stem]
        if 'unix' in cond or 'windows' in cond:
            continue
    lines = f.read_text(errors='replace').split('\n')
    for no, line in enumerate(lines):
        if not re.search(r'#\[cfg\(not\((unix|windows)\)\)\]', line):
            continue
        # 看紧随的几行里有没有 allow(dead_code)
        window = '\n'.join(lines[no:no + 4])
        # 只有**非 pub** 的桩才会触发 dead_code：`pub fn` 属于对外 API，不报。
        # examples/ 不参与 `clippy --all-targets -- -D warnings` 的同类检查。
        is_private_fn = re.search(r'\n\s*\s*fn (?!main\b)[a-z_]', window) is not None
        if 'allow(dead_code)' not in window and is_private_fn:
            issues.append(
                f"{f}:{no + 1}: `#[cfg(not(...))]` 的桩函数缺 allow(dead_code)，"
                "那个平台上 clippy -D warnings 会失败"
            )

if issues:
    print("FAIL 平台专属 API 缺少 cfg 保护（其他平台会编译失败）：")
    for i in issues[:15]:
        print("  " + i)
    sys.exit(1)
print("ok   平台专属 API 均有 cfg 保护")
PY
