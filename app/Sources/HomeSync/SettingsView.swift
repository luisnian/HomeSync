// Ajustes: segundo plano, inicio de sesión, avisos y el servicio.

import AppKit
import HomeSyncKit
import SwiftUI

struct SettingsView: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject var services: ServiceController
    @EnvironmentObject var notifier: Notifier
    @State private var confirmDisable = false
    @AppStorage(Theme.tintKey) private var glassTint = Theme.defaultTint
    @State private var newDeviceName = "Mac mini"
    @State private var newDeviceHost = ""
    @State private var newDeviceUser = NSUserName()
    @State private var publicKey: String? = (try? String(contentsOf: SSHKeys.privateKey.appendingPathExtension("pub"), encoding: .utf8))?
        .trimmingCharacters(in: .whitespacesAndNewlines)
    @State private var keyError: String?
    @State private var deviceToRemove: RemoteDevice?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                Text("Ajustes").font(Typo.largeTitle).foregroundStyle(Theme.titleText)

                section("Segundo plano") {
                    Toggle("Sincronizar en segundo plano", isOn: Binding(
                        get: { services.agentStatus == .enabled || services.agentStatus == .requiresApproval },
                        set: { on in
                            services.setBackground(on)
                            model.ensureDaemon()
                        }
                    ))
                    .disabled(!services.isInstalled)
                    Text(services.isInstalled ? services.backgroundText
                         : "Esta copia no está en Aplicaciones. Instálala con «build-app.sh --install» para usar el segundo plano.")
                        .font(Typo.callout).foregroundStyle(Theme.secondaryText)
                    Toggle("Mostrar HomeSync en la barra de menús al iniciar sesión", isOn: Binding(
                        get: { services.loginStatus == .enabled || services.loginStatus == .requiresApproval },
                        set: { services.setOpenAtLogin($0) }
                    ))
                    .disabled(!services.isInstalled)
                    if services.needsApproval {
                        Button("Abrir Ítems de inicio") { services.openLoginItemsSettings() }
                    }
                    if let e = services.lastError {
                        Text(e).foregroundStyle(.red)
                    }
                }

                section("Equipos") {
                    Text("Otros Mac con el servicio de HomeSync, como el Mac mini. Se configuran desde aquí; la app se conecta por SSH con una clave propia que solo sirve para hablar con el servicio.")
                        .font(Typo.callout).foregroundStyle(Theme.secondaryText)
                        .fixedSize(horizontal: false, vertical: true)
                    ForEach(model.devices) { d in
                        HStack(spacing: 10) {
                            Image(systemName: "server.rack").frame(width: 18)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(d.name)
                                Text("\(d.user)@\(d.host) · \(model.connectionText(d))")
                                    .font(Typo.caption)
                                    .foregroundStyle(Theme.secondaryText)
                                    .lineLimit(2)
                            }
                            Spacer()
                            Button("Quitar", role: .destructive) { deviceToRemove = d }
                        }
                        .padding(.vertical, 4)
                    }
                    HStack(spacing: 8) {
                        TextField("Nombre", text: $newDeviceName)
                            .frame(width: 120)
                        TextField("Equipo en la red (p. ej. mac-mini.local)", text: $newDeviceHost)
                        TextField("Usuario", text: $newDeviceUser)
                            .frame(width: 100)
                        Button("Añadir") {
                            model.addDevice(name: newDeviceName.trimmingCharacters(in: .whitespaces),
                                            host: newDeviceHost.trimmingCharacters(in: .whitespaces),
                                            user: newDeviceUser.trimmingCharacters(in: .whitespaces))
                            newDeviceHost = ""
                            if publicKey == nil { createKey() }
                        }
                        .disabled([newDeviceName, newDeviceHost, newDeviceUser].contains { $0.trimmingCharacters(in: .whitespaces).isEmpty }
                                  || newDeviceHost.contains(" ") || newDeviceUser.contains(" "))
                    }
                    .textFieldStyle(.roundedBorder)
                    if let key = publicKey {
                        Text("Autoriza la app en cada equipo, una sola vez, en su Terminal:")
                            .font(Typo.callout)
                        Text(SSHKeys.authorizeCommand(key))
                            .font(.system(size: 11, design: .monospaced))
                            .textSelection(.enabled)
                            .lineLimit(4)
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(RoundedRectangle(cornerRadius: 8).fill(Color.black.opacity(0.25)))
                        Button("Copiar la orden") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(SSHKeys.authorizeCommand(key), forType: .string)
                        }
                    } else if !model.devices.isEmpty {
                        Button("Crear la clave de la app") { createKey() }
                    }
                    if let keyError {
                        Text(keyError).foregroundStyle(.red)
                    }
                }

                section("Avisos") {
                    switch notifier.authorization {
                    case .denied:
                        HStack {
                            Text("macOS tiene desactivadas las notificaciones de HomeSync.")
                            Button("Abrir Notificaciones") { openNotificationSettings() }
                        }
                    case .notDetermined:
                        Button("Permitir notificaciones") { Task { await notifier.requestAuthorization() } }
                    default:
                        EmptyView()
                    }
                    ForEach(NoticeKind.allCases, id: \.self) { kind in
                        NoticeToggle(kind: kind)
                    }
                    Text("Nunca se avisa de copias normales ni de desconexiones breves. Un volumen avisa tras 30 minutos sin acceso.")
                        .font(Typo.callout).foregroundStyle(Theme.secondaryText)
                }

                section("Cristal") {
                    HStack(spacing: 12) {
                        Text("Transparente").font(Typo.caption).foregroundStyle(Theme.secondaryText)
                        Slider(value: $glassTint, in: 0.1...0.85)
                        Text("Oscuro").font(Typo.caption).foregroundStyle(Theme.secondaryText)
                    }
                    .frame(maxWidth: 420)
                    Text("Cuánto se ve lo que hay detrás de la ventana.")
                        .font(Typo.callout).foregroundStyle(Theme.secondaryText)
                }

                section(model.isRemote ? "Servicio de \(model.deviceName)" : "Servicio") {
                    if let s = model.serviceInfo {
                        LabeledContent("Versión", value: s.version)
                        LabeledContent("Proceso", value: s.pid.map { "\($0)" } ?? "—")
                        LabeledContent("Ejecutable", value: s.exe ?? "—")
                    } else {
                        Text("El servicio no responde.").foregroundStyle(Theme.secondaryText)
                    }
                    HStack {
                        Button("Reiniciar el servicio") { Task { await model.restartService() } }
                        if !model.isRemote {
                            Button("Ver el registro") { showLog() }
                        }
                    }
                }

                section("Retirar HomeSync") {
                    Text("Desactivar el servicio lo da de baja en macOS: deja de sincronizar y desaparece de Ítems de inicio. No se borra ningún archivo, ni tus tareas, ni las versiones guardadas. Después puedes llevar la app a la Papelera.")
                        .font(Typo.callout).foregroundStyle(Theme.secondaryText)
                        .fixedSize(horizontal: false, vertical: true)
                    Button("Desactivar el servicio…", role: .destructive) { confirmDisable = true }
                        .disabled(!services.isInstalled || (services.agentStatus == .notRegistered && services.loginStatus == .notRegistered))
                }
            }
            .padding(28)
            .frame(maxWidth: 720, alignment: .leading)
        }
        .onAppear {
            services.refresh()
            Task { await notifier.refreshAuthorization() }
        }
        .confirmationDialog("¿Quitar \(deviceToRemove?.name ?? "")?", isPresented: Binding(
            get: { deviceToRemove != nil }, set: { if !$0 { deviceToRemove = nil } }
        )) {
            Button("Quitar", role: .destructive) {
                if let d = deviceToRemove { model.removeDevice(d.id) }
                deviceToRemove = nil
            }
        } message: {
            Text("La app deja de conectarse a ese equipo. Su servicio y sus tareas siguen funcionando allí.")
        }
        .confirmationDialog("¿Desactivar el servicio de HomeSync?", isPresented: $confirmDisable) {
            Button("Desactivar", role: .destructive) {
                services.setBackground(false)
                services.setOpenAtLogin(false)
            }
        } message: {
            Text("La sincronización se detendrá al cerrar la app.")
        }
    }

    private func section<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title).font(Typo.headline)
            content()
        }
        .toggleStyle(.switch)
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .glassCard(radius: Theme.rowRadius)
    }

    private func createKey() {
        do {
            publicKey = try SSHKeys.ensure()
            keyError = nil
        } catch {
            keyError = error.localizedDescription
        }
    }

    private func showLog() {
        let log = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/HomeSync/homesyncd.log")
        if FileManager.default.fileExists(atPath: log.path) {
            NSWorkspace.shared.open(log)
        } else {
            showInFinder([log.deletingLastPathComponent().path])
        }
    }

    private func openNotificationSettings() {
        let id = Bundle.main.bundleIdentifier ?? ""
        if let url = URL(string: "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=\(id)") {
            NSWorkspace.shared.open(url)
        }
    }
}

struct NoticeToggle: View {
    let kind: NoticeKind
    @AppStorage private var on: Bool

    init(kind: NoticeKind) {
        self.kind = kind
        _on = AppStorage(wrappedValue: true, Notifier.key(kind))
    }

    var body: some View {
        Toggle(kind.settingsLabel, isOn: $on)
    }
}
