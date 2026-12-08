// Registro del servicio en macOS (agente de sesión) y del inicio de sesión de
// la app, con SMAppService.

import AppKit
import ServiceManagement

@MainActor
final class ServiceController: ObservableObject {
    static let agentPlistName = "es.luisnietofoto.homesync.agent.plist"

    private let agent = SMAppService.agent(plistName: ServiceController.agentPlistName)

    @Published private(set) var agentStatus: SMAppService.Status = .notRegistered
    @Published private(set) var loginStatus: SMAppService.Status = .notRegistered
    @Published var lastError: String?

    init() { refresh() }

    func refresh() {
        let a = agent.status
        if a != agentStatus { agentStatus = a }
        let l = SMAppService.mainApp.status
        if l != loginStatus { loginStatus = l }
    }

    /// La app solo puede registrar el servicio desde Aplicaciones: macOS asocia
    /// el servicio a la ruta de la app y una copia en Descargas lo dejaría huérfano.
    var isInstalled: Bool {
        let path = Bundle.main.bundleURL.resolvingSymlinksInPath().path
        return path.hasPrefix("/Applications/")
    }

    /// El servicio funciona por su cuenta (registrado y aprobado).
    var backgroundActive: Bool { agentStatus == .enabled }
    var needsApproval: Bool { agentStatus == .requiresApproval || loginStatus == .requiresApproval }
    var openAtLogin: Bool { loginStatus == .enabled }

    var backgroundText: String {
        switch agentStatus {
        case .enabled: return "Activo: HomeSync sincroniza aunque la app esté cerrada."
        case .requiresApproval: return "Falta aprobarlo en Ajustes del Sistema › General › Ítems de inicio."
        case .notFound: return "Esta copia de la app no incluye el servicio. Instálala con build-app.sh --install."
        default: return "Desactivado: solo se sincroniza mientras la app está abierta."
        }
    }

    func setBackground(_ on: Bool) {
        lastError = nil
        do {
            if on {
                try agent.register()
            } else {
                try agent.unregister()
            }
        } catch {
            lastError = "No se pudo \(on ? "activar" : "desactivar") el servicio: \(error.localizedDescription)"
        }
        refresh()
    }

    func setOpenAtLogin(_ on: Bool) {
        lastError = nil
        do {
            if on {
                try SMAppService.mainApp.register()
            } else {
                try SMAppService.mainApp.unregister()
            }
        } catch {
            lastError = "No se pudo cambiar el inicio de sesión: \(error.localizedDescription)"
        }
        refresh()
    }

    func openLoginItemsSettings() {
        SMAppService.openSystemSettingsLoginItems()
    }
}
