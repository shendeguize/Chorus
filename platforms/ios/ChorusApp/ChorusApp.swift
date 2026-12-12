import SwiftUI

@main
struct ChorusApp: App {
    var body: some Scene {
        WindowGroup { SessionList() }
    }
}

struct SessionSummaryView: Identifiable {
    let id: String
    let agent: String
    let workspace: String
    let state: String
    let results: UInt32
    let pending: Bool
}

/// 把状态写入沙盒 Documents/chorus-status.json，供自动化测试从宿主机读取。
enum StatusFile {
    static func write(_ payload: [String: Any]) {
        guard let dir = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first else { return }
        let url = dir.appendingPathComponent("chorus-status.json")
        if let data = try? JSONSerialization.data(withJSONObject: payload, options: [.prettyPrinted]) {
            try? data.write(to: url)
        }
    }
}

@MainActor
final class ChorusModel: ObservableObject {
    @Published var sessions: [SessionSummaryView] = []
    @Published var status = "未连接"
    @Published var output = ""
    private var handle: ChorusHandle?

    /// 连接并刷新。uniffi 调用是同步阻塞的（网络 I/O），必须放到后台队列，
    /// 否则会阻塞 MainActor → 界面白屏不绘制。
    func connectAndRefresh(path: String) {
        status = "连接中…"
        let target = target(path)
        Task.detached { [weak self] in
            let result: Result<([SessionSummaryView], ChorusHandle), Error>
            do {
                let handle = try connect(target: target)
                let rows = try handle.sessions()
                let mapped = rows.map {
                    SessionSummaryView(id: $0.id, agent: $0.agent, workspace: $0.workspace,
                                       state: $0.state, results: $0.resultsCount,
                                       pending: $0.approvalPending)
                }
                result = .success((mapped, handle))
            } catch {
                result = .failure(error)
            }
            await MainActor.run {
                guard let self else { return }
                switch result {
                case .success(let (rows, handle)):
                    self.handle = handle
                    self.sessions = rows
                    self.status = "已连接 · \(rows.count) 个会话"
                    StatusFile.write([
                        "connected": true,
                        "count": rows.count,
                        "sessions": rows.map {
                            ["id": $0.id, "agent": $0.agent, "workspace": $0.workspace,
                             "state": $0.state, "results": Int($0.results),
                             "pending": $0.pending]
                        },
                    ])
                case .failure(let error):
                    self.status = "连接失败: \(error)"
                    StatusFile.write(["connected": false, "error": String(describing: error)])
                }
            }
        }
    }

    func loadOutput(session: String) {
        guard let handle else { return }
        Task.detached { [weak self] in
            let text: String
            do { text = try handle.sessionOutput(session: session, tailBytes: 32768) }
            catch { text = "读取失败: \(error)" }
            await MainActor.run {
                self?.output = text
                StatusFile.write(["connected": true, "output_len": text.count,
                                  "output_has_test_result": text.contains("test result: ok")])
            }
        }
    }

    func approve(session: String) {
        guard let handle else { return }
        Task.detached { [weak self] in
            var failure: String?
            do { try handle.approve(session: session) } catch { failure = "\(error)" }
            await MainActor.run {
                guard let self else { return }
                if let failure {
                    self.status = "批准失败: \(failure)"
                } else {
                    self.connectAndRefresh(path: self.socketPath)
                }
            }
        }
    }

    func deny(session: String) {
        guard let handle else { return }
        Task.detached { [weak self] in
            var failure: String?
            do { try handle.deny(session: session) } catch { failure = "\(error)" }
            await MainActor.run {
                guard let self else { return }
                if let failure {
                    self.status = "拒绝失败: \(failure)"
                } else {
                    self.connectAndRefresh(path: self.socketPath)
                }
            }
        }
    }

    private var socketPath = "/tmp/chorus.sock"

    /// 连接目标：`host:port` 走 TCP（真机/模拟器），否则走本地 socket。
    private func target(_ raw: String) -> ChorusTarget {
        let parts = raw.split(separator: ":")
        if parts.count == 2, UInt16(parts[1]) != nil {
            return .tcp(addr: raw, token: "web-token")
        }
        return .socket(path: raw)
    }

    func configure(path: String) { socketPath = path }
}

struct SessionList: View {
    @StateObject private var model = ChorusModel()
    /// 连接地址：优先取启动环境变量 `CHORUS_IOS_ADDR`（自动化测试注入），否则用默认。
    @State private var path = ProcessInfo.processInfo.environment["CHORUS_IOS_ADDR"]
        ?? "127.0.0.1:7071"
    @State private var selected: String?

    var body: some View {
        NavigationStack {
            List(model.sessions) { row in
                VStack(alignment: .leading, spacing: 2) {
                    HStack {
                        Text(row.agent).font(.headline)
                        Spacer()
                        Text(row.state).font(.caption).foregroundStyle(.secondary)
                    }
                    Text(row.workspace).font(.caption2).foregroundStyle(.secondary)
                    HStack(spacing: 8) {
                        if row.pending { Text("需审批").font(.caption2).foregroundStyle(.red) }
                        if row.results > 0 { Text("✓\(row.results)").font(.caption2).foregroundStyle(.green) }
                    }
                }
                .contentShape(Rectangle())
                .onTapGesture {
                    selected = row.id
                    model.loadOutput(session: row.id)
                }
                .swipeActions {
                    Button("批准") { model.approve(session: row.id) }.tint(.green)
                    Button("拒绝") { model.deny(session: row.id) }.tint(.red)
                }
            }
            .navigationTitle("Chorus")
            .safeAreaInset(edge: .top) {
                HStack {
                    TextField("host:port 或 socket 路径", text: $path).textFieldStyle(.roundedBorder)
                    Button("连接") { model.configure(path: path); model.connectAndRefresh(path: path) }
                }.padding(8)
            }
            .safeAreaInset(edge: .bottom) {
                VStack(alignment: .leading) {
                    Text(model.status).font(.caption2).foregroundStyle(.secondary)
                    ScrollView {
                        Text(model.output).font(.system(.caption2, design: .monospaced))
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }.frame(height: 140)
                }.padding(8).background(.thinMaterial)
            }
            .task { model.configure(path: path); model.connectAndRefresh(path: path) }
        }
    }
}
