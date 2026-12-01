import SwiftUI

/// 网页打开之前盖着的那一层，和启动画面一样，晚一点才转圈，开得快就看不到。
struct LaunchCoverView: View {
    @State private var showsProgress = false

    var body: some View {
        ZStack {
            Color("LaunchBackground").ignoresSafeArea()
            VStack(spacing: 20) {
                Image("LaunchMark")
                    .resizable()
                    .frame(width: 80, height: 80)
                    .accessibilityHidden(true)
                ProgressView()
                    .opacity(showsProgress ? 1 : 0)
                    .accessibilityLabel(Text("Opening Agent Room"))
            }
        }
        .task {
            try? await Task.sleep(for: .milliseconds(1_200))
            withAnimation(.easeIn(duration: 0.2)) { showsProgress = true }
        }
    }
}

enum ConnectionFailure: Equatable {
    /// 网页打不开；带着系统给的原因，收在“详情”里。
    case unreachable(String)
    /// 设置里填的服务器认不出来。
    case invalidServer(String)
}

struct ConnectionErrorView: View {
    let failure: ConnectionFailure
    let retry: () -> Void
    let changeServer: () -> Void

    var body: some View {
        ZStack {
            Color("LaunchBackground").ignoresSafeArea()
            VStack(spacing: 16) {
                Image("LaunchMark")
                    .resizable()
                    .frame(width: 56, height: 56)
                    .accessibilityHidden(true)
                Text("Can't open Agent Room")
                    .font(.title3.weight(.semibold))
                    .multilineTextAlignment(.center)
                Text(message)
                    .font(.body)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                if case let .unreachable(detail) = failure, !detail.isEmpty {
                    DisclosureGroup("Details") {
                        Text(detail)
                            .font(.footnote.monospaced())
                            .foregroundStyle(.secondary)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .textSelection(.enabled)
                    }
                    .font(.footnote)
                    .frame(maxWidth: 320)
                }
                VStack(spacing: 10) {
                    if case .unreachable = failure {
                        Button(action: retry) {
                            Text("Try again").frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                    }
                    Button(action: changeServer) {
                        Text("Change server").frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.bordered)
                }
                .controlSize(.large)
                .frame(maxWidth: 320)
                .padding(.top, 8)
            }
            .padding(24)
        }
    }

    private var message: LocalizedStringKey {
        switch failure {
        case .unreachable: "Check your network and try again."
        case .invalidServer: "The server address isn't valid. Change it and try again."
        }
    }
}

/// 换服务器：只填基础域名，应用打开 `app.<域名>`。
struct ServerSettingsView: View {
    @State private var value: String
    @State private var showsError = false
    let onSave: (ServerConfiguration) -> Void
    let onCancel: () -> Void

    init(initialValue: String, onSave: @escaping (ServerConfiguration) -> Void, onCancel: @escaping () -> Void) {
        _value = State(initialValue: initialValue)
        self.onSave = onSave
        self.onCancel = onCancel
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField(ServerConfiguration.defaultDomain, text: $value)
                        .keyboardType(.URL)
                        .textContentType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .submitLabel(.go)
                        .onSubmit(save)
                        .accessibilityLabel(Text("Server address"))
                        .onChange(of: value) { showsError = false }
                } header: {
                    Text("Server address")
                } footer: {
                    VStack(alignment: .leading, spacing: 8) {
                        if showsError {
                            Text("Enter a domain like room.example.com.")
                                .foregroundStyle(.red)
                        }
                        Text("Use agentroom.chat, or the domain of your own Agent Room, like room.example.com. The app opens app.<domain>.")
                    }
                }
                Section {
                    Button("Use agentroom.chat") {
                        onSave(.standard)
                    }
                }
            }
            .navigationTitle(Text("Server"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", action: onCancel)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Open", action: save)
                }
            }
        }
    }

    private func save() {
        guard let server = ServerConfiguration(validating: value) else {
            showsError = true
            return
        }
        onSave(server)
    }
}
