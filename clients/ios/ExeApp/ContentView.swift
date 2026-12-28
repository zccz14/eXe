import SwiftUI

struct ContentView: View {
    @StateObject private var model = ExeModel()
    @Environment(\.scenePhase) private var scenePhase
    @State private var showResetConfirm = false
    @State private var showActivity = false

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Toggle(String(localized: "enable_device"), isOn: Binding(
                        get: { model.enabled },
                        set: { model.setEnabled($0) }
                    ))
                    Text(model.statusText)
                        .font(.subheadline)
                        .foregroundStyle(model.phaseName == "online" ? .green : .secondary)
                    if model.canRetry {
                        Button(String(localized: "retry")) { model.retry() }
                    }
                } footer: {
                    Text(String(localized: "enable_footer"))
                }

                Section {
                    if !model.address.isEmpty {
                        Text(model.address)
                            .font(.system(.footnote, design: .monospaced))
                            .textSelection(.enabled)
                        HStack {
                            Button(String(localized: "copy")) { model.copyAddress() }
                            Spacer()
                            ShareLink(item: model.address) {
                                Text(String(localized: "share"))
                            }
                        }
                    } else {
                        Text(String(localized: "address_loading"))
                            .foregroundStyle(.secondary)
                    }
                } header: {
                    Text(String(localized: "section_address"))
                } footer: {
                    Text(String(localized: "address_hint"))
                }

                Section {
                    TextField(String(localized: "trust_placeholder"), text: $model.callerInput)
                        .font(.system(.footnote, design: .monospaced))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    HStack {
                        Button(String(localized: "paste")) { model.pasteCaller() }
                        Spacer()
                        Button(String(localized: "allow")) { model.addCaller() }
                            .disabled(model.callerInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    if let feedback = model.feedback {
                        Text(feedback)
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                    if model.trust.isEmpty {
                        Text(String(localized: "trust_empty"))
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(model.trust, id: \.self) { caller in
                            HStack(alignment: .center, spacing: 12) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(caller)
                                        .font(.system(.caption, design: .monospaced))
                                        .textSelection(.enabled)
                                    if let summary = model.callerStats[caller] {
                                        Text(summary)
                                            .font(.caption2)
                                            .foregroundStyle(.secondary)
                                    }
                                }
                                Spacer()
                                Button(String(localized: "revoke"), role: .destructive) {
                                    model.removeCaller(caller)
                                }
                                .buttonStyle(.borderless)
                            }
                        }
                    }
                } header: {
                    Text(String(localized: "section_trust"))
                }

                Section(String(localized: "section_stats")) {
                    Text(model.statsSummary)
                        .font(.footnote)
                    Button(String(localized: "view_activity")) { showActivity = true }
                }

                Section(String(localized: "section_limits")) {
                    LabeledContent(
                        String(localized: "keep_alive"),
                        value: model.keepAliveActive
                            ? String(localized: "keep_alive_on")
                            : String(localized: "keep_alive_off")
                    )
                    Text(String(localized: "limits_footer"))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }

                if model.canReset {
                    Section {
                        Button(String(localized: "reset_identity"), role: .destructive) {
                            showResetConfirm = true
                        }
                    } footer: {
                        Text(String(localized: "reset_hint"))
                    }
                }

                Section {
                    Text(String(format: String(localized: "footer_version"), model.version))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, alignment: .center)
                        .listRowBackground(Color.clear)
                }
            }
            .navigationTitle(String(localized: "app_title"))
        }
        .onAppear { model.begin() }
        .onDisappear { model.end() }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { model.tick() }
        }
        .alert(String(localized: "reset_identity"), isPresented: $showResetConfirm) {
            Button(String(localized: "reset_identity"), role: .destructive) {
                model.resetIdentity()
            }
            Button(String(localized: "cancel"), role: .cancel) {}
        } message: {
            Text(String(localized: "reset_confirm"))
        }
        .sheet(isPresented: $showActivity) {
            NavigationStack {
                List {
                    if model.recentActivity.isEmpty {
                        Text(String(localized: "activity_empty"))
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(model.recentActivity) { row in
                            Text(row.line)
                                .font(.system(.caption, design: .monospaced))
                        }
                    }
                }
                .navigationTitle(String(localized: "activity_title"))
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button(String(localized: "done")) { showActivity = false }
                    }
                }
            }
        }
    }
}
