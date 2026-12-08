// Estado de la app. Todo lo que muestra viene del servicio homesyncd.

import AppKit
import Foundation
import HomeSyncKit
import SwiftUI

enum SidebarItem: Hashable {
    case home
    case task(String)
    case conflicts
    case settings
}

struct ActivityRow: Identifiable, Hashable {
    let taskName: String
    let item: HistoryItem
    var id: String { taskName + item.id }
}

@MainActor
final class AppModel: ObservableObject {
    @Published var tasks: [TaskStatus] = []
    @Published var configs: [String: TaskConfigDTO] = [:]
    @Published var conflicts: [ConflictItem] = []
    @Published var recent: [ActivityRow] = []
    @Published var serviceOK = false
    @Published var serviceMessage: String?
    @Published var lastError: String?
    @Published var selection: SidebarItem? = .home

    /// Cliente del equipo que se está viendo (este Mac o uno remoto).
    private(set) var client: RPCClient
    /// Cliente del servicio de este Mac, que sigue sincronizando aunque se vea otro equipo.
    let localClient = RPCClient(socketPath: RPCClient.defaultSocketPath)
    /// Otros Mac con HomeSync (p. ej. el Mac mini), por SSH.
    @Published var devices: [RemoteDevice] = DeviceStore.load()
    @Published private(set) var activeDeviceID: String? = nil
    /// Estado de la conexión con cada equipo, para los ajustes.
    @Published var deviceStatus: [String: String] = [:]
    /// Datos del equipo remoto que se está viendo.
    @Published var remoteConfig: SystemConfig?
    private var tunnels: [String: SSHTunnel] = [:]
    /// Equipo de cada tarea que ha avisado, para abrirla desde la notificación.
    private var noticeDevice: [String: String] = [:]
    let services = ServiceController()
    let notifier = Notifier()
    /// Datos del servicio en marcha (versión, proceso), para los ajustes.
    @Published var serviceInfo: StatusResponse?
    /// Abre la ventana principal (lo fija la primera vista que la tiene a mano).
    var openWindowAction: OpenWindowAction?
    /// Instancia en uso, para el delegado de la app.
    static weak var shared: AppModel?
    private var versionChecked = false
    private var daemon: Process?
    private var timer: Timer?
    private var ticks = 0
    private var refreshing = false

    init() {
        let list = DeviceStore.load()
        let saved = UserDefaults.standard.string(forKey: "devices.active")
        let active = list.first(where: { $0.id == saved })
        client = RPCClient(socketPath: active?.localSocket ?? RPCClient.defaultSocketPath)
        devices = list
        activeDeviceID = active?.id
        AppModel.shared = self
        notifier.onOpen = { [weak self] kind, task in
            guard let self else { return }
            if let device = self.noticeDevice[task] {
                self.selectDevice(device == "" ? nil : device)
            }
            self.showMainWindow(kind == .conflict ? .conflicts : .task(task))
        }
        ensureDaemon()
        timer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
            Task { @MainActor in await self?.refresh() }
        }
        NotificationCenter.default.addObserver(
            forName: NSApplication.willTerminateNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.stopDaemon()
                self?.tunnels.values.forEach { $0.stop() }
            }
        }
        Task { await refresh() }
    }

    // MARK: Servicio

    /// Se asegura de que haya un servicio. Con el servicio en segundo plano
    /// activado lo gestiona macOS; si no, la app lanza el suyo mientras esté
    /// abierta (como en la Fase 3).
    func ensureDaemon() {
        maintainTunnels()
        services.refresh()
        if services.backgroundActive {
            // Si quedaba uno lanzado por la app, se detiene: macOS lanza el suyo.
            if daemon?.isRunning == true { stopDaemon() }
            return
        }
        if (try? localClient.callSync("system.status", timeout: 3)) != nil { return }
        if let d = daemon, d.isRunning { return }
        guard let url = daemonURL() else {
            serviceMessage = "No se encuentra el servicio homesyncd junto a la app."
            return
        }
        let process = Process()
        process.executableURL = url
        process.arguments = []
        // El servicio escribe su propio registro en ~/Library/Logs/HomeSync.
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        do {
            try process.run()
            daemon = process
        } catch {
            serviceMessage = "No se pudo arrancar el servicio: \(error.localizedDescription)"
        }
    }

    /// Ruta del servicio que lleva esta app.
    var bundledDaemonPath: String? { daemonURL()?.path }

    /// Si el servicio en marcha es de otra compilación o de otra copia de la
    /// app, se le pide salir: macOS (o ensureDaemon) lanza el de esta.
    private func checkServiceVersion(_ status: StatusResponse) async {
        guard !versionChecked, !isRemote else { return }
        versionChecked = true
        // Una copia fuera de Aplicaciones (p. ej. la de dist/) no sustituye al servicio instalado.
        guard services.isInstalled || !services.backgroundActive,
              let path = bundledDaemonPath else { return }
        if ServiceVersion.isOutdated(status: status, bundledPath: path, bundledMtimeMs: ServiceVersion.mtimeMs(of: path)) {
            try? await client.send("system.shutdown")
        }
    }

    // MARK: Equipos

    var activeDevice: RemoteDevice? { devices.first { $0.id == activeDeviceID } }
    var isRemote: Bool { activeDevice != nil }
    /// Nombre del equipo que se está viendo.
    var deviceName: String { activeDevice?.name ?? "Este Mac" }

    /// Cambia el equipo que muestra la app. La sincronización de los demás sigue igual.
    func selectDevice(_ id: String?) {
        let target = devices.first { $0.id == id }
        guard target?.id != activeDeviceID else { return }
        activeDeviceID = target?.id
        UserDefaults.standard.set(target?.id, forKey: "devices.active")
        client = target.map { RPCClient(socketPath: $0.localSocket) } ?? localClient
        tasks = []
        configs = [:]
        conflicts = []
        recent = []
        serviceInfo = nil
        remoteConfig = nil
        serviceOK = false
        serviceMessage = target.map { "Conectando con \($0.name)…" }
        selection = .home
        maintainTunnels()
        Task { await refresh() }
    }

    func addDevice(name: String, host: String, user: String) {
        let d = RemoteDevice(name: name, host: host, user: user)
        devices.append(d)
        DeviceStore.save(devices)
        maintainTunnels()
    }

    func removeDevice(_ id: String) {
        if activeDeviceID == id { selectDevice(nil) }
        tunnels[id]?.stop()
        tunnels[id] = nil
        devices.removeAll { $0.id == id }
        DeviceStore.save(devices)
        UserDefaults.standard.removeObject(forKey: "lastEventSeq.\(id)")
    }

    func connectionText(_ d: RemoteDevice) -> String {
        deviceStatus[d.id] ?? tunnels[d.id]?.failure ?? "Conectando…"
    }

    /// Mantiene un túnel por equipo (también para recibir sus avisos).
    private func maintainTunnels() {
        for (id, t) in tunnels where !devices.contains(where: { $0.id == id }) {
            t.stop()
            tunnels[id] = nil
        }
        for d in devices {
            let t = tunnels[d.id] ?? SSHTunnel(device: d)
            tunnels[d.id] = t
            t.startIfNeeded()
        }
    }

    func showMainWindow(_ item: SidebarItem) {
        selection = item
        openWindowAction?.callAsFunction(id: "main")
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
    }

    func restartService() async {
        try? await client.send("system.shutdown")
        try? await Task.sleep(nanoseconds: 1_500_000_000)
        ensureDaemon()
        await refresh()
    }

    // MARK: Avisos

    /// Avisos de este Mac y, cada pocos segundos, de los demás equipos.
    private func pollAllEvents() async {
        await pollEvents(localClient, key: "lastEventSeq", device: nil)
        guard ticks % 3 == 0 else { return }
        var status: [String: String] = [:]
        for d in devices {
            var ok = false
            if tunnels[d.id]?.isRunning == true {
                ok = await pollEvents(RPCClient(socketPath: d.localSocket), key: "lastEventSeq.\(d.id)", device: d)
            }
            if ok { tunnels[d.id]?.markHealthy() }
            status[d.id] = ok ? "Conectado" : (tunnels[d.id]?.failure ?? "Conectando…")
        }
        update(\.deviceStatus, status)
    }

    /// Devuelve si el servicio respondió.
    @discardableResult
    private func pollEvents(_ source: RPCClient, key: String, device: RemoteDevice?) async -> Bool {
        let defaults = UserDefaults.standard
        guard let r = try? await source.call("events.since", ["seq": defaults.integer(forKey: key), "limit": 200],
                                             as: EventsResponse.self, timeout: 10) else { return false }
        // Primera vez (o base de datos nueva): no se avisa de lo anterior.
        if defaults.object(forKey: key) == nil || r.lastSeq < defaults.integer(forKey: key) {
            defaults.set(r.lastSeq, forKey: key)
            return true
        }
        guard let last = r.events.last else { return true }
        let notices = NoticeBuilder.build(r.events, enabled: Notifier.enabledKinds()).map { $0.on(device: device?.name) }
        for n in notices { noticeDevice[n.taskId] = device?.id ?? "" }
        notifier.post(notices)
        defaults.set(last.seq, forKey: key)
        return true
    }

    func stopDaemon() {
        daemon?.terminate()
        daemon = nil
    }

    private func daemonURL() -> URL? {
        if let path = ProcessInfo.processInfo.environment["HOMESYNCD_PATH"] {
            return URL(fileURLWithPath: path)
        }
        if let dir = Bundle.main.executableURL?.deletingLastPathComponent() {
            let candidate = dir.appendingPathComponent("homesyncd")
            if FileManager.default.isExecutableFile(atPath: candidate.path) { return candidate }
        }
        return nil
    }

    // MARK: Datos

    /// Solo publica si el valor cambia, para no redibujar cada 2 s sin motivo.
    private func update<T: Equatable>(_ path: ReferenceWritableKeyPath<AppModel, T>, _ value: T) {
        if self[keyPath: path] != value { self[keyPath: path] = value }
    }

    func refresh() async {
        // El temporizador no acumula consultas si el servicio tarda en responder.
        if refreshing { return }
        refreshing = true
        defer { refreshing = false }
        ticks += 1
        maintainTunnels()
        // Si se cambia de equipo a mitad de la consulta, el resultado se descarta.
        let remote = activeDevice
        let viewing = activeDeviceID
        let client = self.client
        do {
            let status = try await client.call("system.status", as: StatusResponse.self, timeout: remote == nil ? 60 : 10)
            if let remote {
                tunnels[remote.id]?.markHealthy()
                if remoteConfig == nil {
                    remoteConfig = try? await client.call("system.config", as: SystemConfig.self, timeout: 10)
                }
            }
            guard viewing == activeDeviceID else { return }
            await checkServiceVersion(status)
            if serviceInfo?.pid != status.pid || serviceInfo?.exe != status.exe { serviceInfo = status }
            let sorted = status.tasks.sorted { $0.name.localizedCompare($1.name) == .orderedAscending }
            update(\.tasks, sorted)
            update(\.serviceOK, true)
            update(\.serviceMessage, nil)
            let list = try await client.call("task.list", as: [TaskConfigDTO].self)
            guard viewing == activeDeviceID else { return }
            update(\.configs, Dictionary(uniqueKeysWithValues: list.map { ($0.id, $0) }))
            var all: [ConflictItem] = []
            for t in sorted {
                if let c = try? await client.call("conflict.list", ["task": t.id], as: [ConflictItem].self) {
                    all += c
                }
            }
            guard viewing == activeDeviceID else { return }
            update(\.conflicts, all)
            if ticks % 3 == 1 { await loadRecent() }
            await pollAllEvents()
        } catch {
            guard viewing == activeDeviceID else { return }
            update(\.serviceOK, false)
            if let remote {
                update(\.serviceMessage, tunnels[remote.id]?.failure ?? "Conectando con \(remote.name)…")
            } else {
                update(\.serviceMessage, error.localizedDescription)
            }
            await pollAllEvents()
            // Sin servicio: se vuelve a intentar (macOS puede estar relanzándolo).
            if ticks % 5 == 0 { ensureDaemon() }
        }
        if ticks % 5 == 0 { services.refresh() }
    }

    private func loadRecent() async {
        let viewing = activeDeviceID
        let client = self.client
        var rows: [ActivityRow] = []
        for t in tasks {
            if let h = try? await client.call("history.list", ["task": t.id, "limit": 8], as: [HistoryItem].self) {
                rows += h.map { ActivityRow(taskName: t.name, item: $0) }
            }
        }
        guard viewing == activeDeviceID else { return }
        update(\.recent, Array(rows.sorted { $0.item.ts > $1.item.ts }.prefix(8)))
    }

    /// Ejecuta una orden; si falla, la muestra al usuario.
    @discardableResult
    func perform(_ method: String, _ params: [String: Any] = [:]) async -> Bool {
        do {
            try await client.send(method, params)
            await refresh()
            return true
        } catch {
            lastError = error.localizedDescription
            return false
        }
    }

    func runAll() async {
        for t in tasks where !t.paused {
            await perform("task.runNow", ["task": t.id])
        }
    }

    var allPaused: Bool { !tasks.isEmpty && tasks.allSatisfy(\.paused) }

    func setAllPaused(_ paused: Bool) async {
        for t in tasks where t.paused != paused {
            await perform(paused ? "task.pause" : "task.resume", ["task": t.id])
        }
    }

    // MARK: Resumen general

    var overallTitle: String {
        if !serviceOK { return "Servicio detenido" }
        if tasks.isEmpty { return "Sin sincronizaciones" }
        if tasks.contains(where: { $0.state == "error" }) { return "Hay errores" }
        if !conflicts.isEmpty || tasks.contains(where: { $0.state == "requiere-accion" || $0.state == "bloqueado" }) {
            return "Necesita tu atención"
        }
        if tasks.contains(where: { $0.state == "sincronizando" }) { return "Sincronizando…" }
        if tasks.contains(where: { $0.state == "en-espera" || $0.state == "esperando" }) { return "Casi todo al día" }
        if allPaused { return "En pausa" }
        return "Todo al día"
    }

    var overallSubtitle: String {
        if !serviceOK { return serviceMessage ?? "El servicio no responde." }
        var parts: [String] = []
        if !conflicts.isEmpty {
            parts.append(conflicts.count == 1 ? "1 conflicto por revisar" : "\(conflicts.count) conflictos por revisar")
        }
        for t in tasks where t.state == "en-espera" || t.state == "esperando" {
            parts.append("\(t.name): \(t.message ?? "en espera")")
        }
        for t in tasks where t.state == "requiere-accion" {
            parts.append("\(t.name): \(t.message ?? "requiere acción")")
        }
        if parts.isEmpty {
            let latest = tasks.compactMap { $0.lastCycleAt }.max()
            return latest.map { "Última sincronización: \(HSFormat.date($0))" } ?? "Aún no se ha sincronizado nada."
        }
        return parts.joined(separator: " · ")
    }

    var overallSymbol: String {
        switch overallTitle {
        case "Todo al día": return "checkmark.circle"
        case "Sincronizando…": return "arrow.triangle.2.circlepath"
        case "En pausa": return "pause.circle"
        case "Servicio detenido": return "xmark.octagon"
        case "Sin sincronizaciones": return "circle.dashed"
        default: return "exclamationmark.triangle"
        }
    }

    var overallColor: Color {
        switch overallTitle {
        case "Todo al día": return Theme.ok
        case "Sincronizando…": return Theme.busy
        case "En pausa", "Sin sincronizaciones": return .secondary
        case "Servicio detenido", "Hay errores": return Theme.bad
        default: return Theme.warn
        }
    }
}
