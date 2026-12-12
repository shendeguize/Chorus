// Chorus VSCode 薄扩展（ADR-0010）：只做面板与命令，全部状态来自 daemon。
// 连接方式与 CLI 一致：Unix socket（本地）或 TCP + token（远程）。
import * as vscode from "vscode";
import * as net from "net";

/** 与 daemon 的一条 NDJSON 连接。 */
class DaemonLink {
  private socket: net.Socket | null = null;
  private buffer = "";
  private token: string;
  // daemon 按「一请求一响应」顺序回复，不回显 id → 用 FIFO 队列匹配
  private pending: Array<(value: any) => void> = [];

  constructor(
    private target: { kind: "unix"; path: string } | { kind: "tcp"; host: string; port: number },
    token: string,
  ) {
    this.token = token;
  }

  connect(): Promise<void> {
    return new Promise((resolve, reject) => {
      const socket =
        this.target.kind === "unix"
          ? net.createConnection(this.target.path)
          : net.createConnection(this.target.port, this.target.host);
      socket.setEncoding("utf8");
      socket.once("error", reject);
      socket.on("data", (chunk: string) => this.onData(chunk));
      socket.once("connect", () => {
        this.socket = socket;
        resolve();
      });
    });
  }

  close(): void {
    this.socket?.end();
    this.socket = null;
  }

  private onData(chunk: string): void {
    this.buffer += chunk;
    for (;;) {
      const index = this.buffer.indexOf("\n");
      if (index < 0) {
        return;
      }
      const line = this.buffer.slice(0, index);
      this.buffer = this.buffer.slice(index + 1);
      if (!line.trim()) {
        continue;
      }
      let value: any;
      try {
        value = JSON.parse(line);
      } catch {
        continue; // 非 JSON 行忽略
      }
      const resolver = this.pending.shift();
      resolver?.(value);
    }
  }

  call(payload: Record<string, unknown>): Promise<any> {
    const socket = this.socket;
    if (!socket || socket.destroyed) {
      return Promise.reject(new Error("未连接 daemon"));
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const index = this.pending.indexOf(settle);
        if (index >= 0) {
          this.pending.splice(index, 1);
        }
        reject(new Error("daemon 响应超时"));
      }, 8000);
      const settle = (value: any): void => {
        clearTimeout(timer);
        resolve(value);
      };
      this.pending.push(settle);
      socket.write(JSON.stringify(payload) + "\n");
    });
  }

  async hello(): Promise<void> {
    if (this.token) {
      await this.call({ cmd: "hello", token: this.token });
    }
  }
}

interface SessionRow {
  id: string;
  agent: string;
  workspace: string;
  exit_code: number | null;
  interrupted: boolean;
  results_count?: number;
  approval_pending?: boolean;
}

class SessionTree implements vscode.TreeDataProvider<vscode.TreeItem> {
  private rows: SessionRow[] = [];
  private readonly changed = new vscode.EventEmitter<void>();
  readonly onDidChangeTreeData = this.changed.event;

  setRows(rows: SessionRow[]): void {
    this.rows = rows;
    this.changed.fire();
  }

  getChildren(): vscode.TreeItem[] {
    return this.rows.map((row) => {
      const state = row.interrupted
        ? "interrupted"
        : row.exit_code === null
          ? "running"
          : `exit=${row.exit_code}`;
      const badges: string[] = [];
      if (row.approval_pending) {
        badges.push("需审批");
      }
      if ((row.results_count ?? 0) > 0) {
        badges.push(`✓${row.results_count}`);
      }
      const item = new vscode.TreeItem(
        `${row.agent || "shell"} · ${state}${badges.length ? " · " + badges.join(" ") : ""}`,
        vscode.TreeItemCollapsibleState.None,
      );
      item.description = row.workspace;
      item.tooltip = `${row.id}\n${row.workspace}`;
      item.command = {
        command: "chorus.openOutput",
        title: "查看输出",
        arguments: [row.id],
      };
      item.contextValue = "session";
      return item;
    });
  }

  getTreeItem(item: vscode.TreeItem): vscode.TreeItem {
    return item;
  }
}

let link: DaemonLink | undefined;
let tree: SessionTree | undefined;
let output: vscode.OutputChannel | undefined;
let timer: NodeJS.Timeout | undefined;

function config(): { target: any; token: string } {
  const cfg = vscode.workspace.getConfiguration("chorus");
  const socket = cfg.get<string>("socket") || "/tmp/chorus.sock";
  const host = cfg.get<string>("host") || "";
  const port = cfg.get<number>("port") || 0;
  const token = cfg.get<string>("token") || "";
  const target =
    host && port > 0
      ? { kind: "tcp" as const, host, port }
      : { kind: "unix" as const, path: socket };
  return { target, token };
}

async function ensureLink(): Promise<DaemonLink> {
  if (link) {
    return link;
  }
  const { target, token } = config();
  const created = new DaemonLink(target, token);
  await created.connect();
  try {
    await created.hello();
  } catch (err) {
    created.close();
    throw err;
  }
  link = created;
  return created;
}

async function refresh(): Promise<SessionRow[]> {
  const current = await ensureLink();
  const reply = await current.call({ cmd: "list", health: true });
  const rows: SessionRow[] = Array.isArray(reply.sessions) ? reply.sessions : [];
  tree?.setRows(rows);
  return rows;
}

export function activate(context: vscode.ExtensionContext): void {
  tree = new SessionTree();
  output = vscode.window.createOutputChannel("Chorus");
  context.subscriptions.push(
    vscode.window.registerTreeDataProvider("chorus.sessions", tree),
    output,
  );

  context.subscriptions.push(
    vscode.commands.registerCommand("chorus.openPanel", async () => {
      try {
        const rows = await refresh();
        void vscode.window.showInformationMessage(`Chorus: ${rows.length} 个会话`);
      } catch (err) {
        void vscode.window.showErrorMessage(`Chorus 连接失败: ${err}`);
      }
    }),
    vscode.commands.registerCommand("chorus.refresh", async () => {
      try {
        await refresh();
      } catch (err) {
        void vscode.window.showErrorMessage(`Chorus 刷新失败: ${err}`);
      }
    }),
    vscode.commands.registerCommand("chorus.openOutput", async (session: string) => {
      try {
        const current = await ensureLink();
        const reply = await current.call({ cmd: "snapshot", session, tail_bytes: 32768 });
        output?.clear();
        output?.appendLine(`=== ${session} ===`);
        output?.appendLine(String(reply.snapshot?.tail ?? ""));
        output?.show(true);
      } catch (err) {
        void vscode.window.showErrorMessage(`Chorus 读取输出失败: ${err}`);
      }
    }),
    vscode.commands.registerCommand("chorus.approve", async () => {
      const rows = await refresh();
      const pending = rows.find((row) => row.approval_pending);
      if (!pending) {
        void vscode.window.showInformationMessage("没有待审批会话");
        return;
      }
      const current = await ensureLink();
      await current.call({ cmd: "approve", session: pending.id });
      void vscode.window.showInformationMessage(`已批准 ${pending.id}`);
      await refresh();
    }),
    vscode.commands.registerCommand("chorus.deny", async () => {
      const rows = await refresh();
      const pending = rows.find((row) => row.approval_pending);
      if (!pending) {
        void vscode.window.showInformationMessage("没有待审批会话");
        return;
      }
      const current = await ensureLink();
      await current.call({ cmd: "deny", session: pending.id });
      void vscode.window.showInformationMessage(`已拒绝 ${pending.id}`);
      await refresh();
    }),
    vscode.commands.registerCommand("chorus.switchHost", async () => {
      const picked = await vscode.window.showQuickPick(
        ["本地 socket", "远程 TCP"],
        { placeHolder: "选择 Chorus Host 连接方式" },
      );
      if (picked) {
        await vscode.workspace
          .getConfiguration("chorus")
          .update(
            "host",
            picked === "远程 TCP" ? "127.0.0.1" : "",
            vscode.ConfigurationTarget.Global,
          );
        link?.close();
        link = undefined;
        void vscode.window.showInformationMessage(`Chorus: 已切换为 ${picked}，请刷新`);
      }
    }),
  );

  // 定时刷新会话列表（10s，避免频繁 spawn 子进程）
  timer = setInterval(() => {
    void refresh().catch(() => undefined);
  }, 10000);
  context.subscriptions.push({ dispose: () => timer && clearInterval(timer) });
  void refresh().catch(() => undefined);
}

export function deactivate(): void {
  if (timer) {
    clearInterval(timer);
  }
  link?.close();
  link = undefined;
}
