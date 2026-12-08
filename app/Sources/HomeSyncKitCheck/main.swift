// Pruebas de HomeSyncKit. Se ejecutan con:
//
//   swift run -c release HomeSyncKitCheck [ruta/a/homesyncd]
//
// Parte 1: decodifica respuestas reales guardadas (no necesita servicio).
// Parte 2: arranca un homesyncd propio, con base de datos y carpetas
// temporales en /tmp, y recorre toda la API que usa la app con el mismo
// cliente que la app. No toca la base de datos ni las carpetas del usuario.
//
// Es un ejecutable y no un target de XCTest para que funcione también con
// solo las Command Line Tools instaladas (sin Xcode).

import Foundation
import HomeSyncKit

var failures = 0

func check(_ condition: Bool, _ what: String, line: Int = #line) {
    if condition {
        print("  ok     \(what)")
    } else {
        failures += 1
        print("  FALLO  \(what)  (main.swift:\(line))")
    }
}

func decode<T: Decodable>(_ type: T.Type, _ json: String) -> T? {
    do {
        return try RPCClient.decode(T.self, from: Data(json.utf8))
    } catch {
        failures += 1
        print("  FALLO  no se decodifica \(T.self): \(error)")
        return nil
    }
}

// MARK: - Parte 1: respuestas guardadas

print("Parte 1: respuestas guardadas")

if let s = decode(StatusResponse.self, Fixture.status) {
    check(s.protocol == 1 && s.tasks.count == 2, "estado: protocolo y tareas")
    let t = s.tasks[0]
    check(t.labelA == "Mac" && t.rootB == "/tmp/B" && t.isTwoWay, "estado: etiquetas, rutas y modo")
    check(t.pending == 90 && t.fraction == 0.25, "estado: progreso (pendientes y fracción)")
    check(t.blocked.first == ["Fotos/a.lrcat-wal", "en uso"], "estado: rutas bloqueadas")
    check(t.lastCounts?.copied == 2, "estado: recuento del último ciclo")
    let n = s.tasks[1]
    check(n.paused && n.lastCycleAt == nil && n.lastCounts == nil && n.fraction == nil && n.pending == 0,
          "estado: tarea nueva sin ciclos")
}
if let l = decode([TaskConfigDTO].self, Fixture.taskList) {
    check(l.first?.deletePolicy == "versions" && l.first?.retentionDays == 30, "lista de tareas")
}
if let p = decode(PlanResponse.self, Fixture.plan) {
    check(p.alreadyEqual == 3 && p.actions.count == 3, "simulación: acciones")
    check(p.actions[1].size == nil && p.actions[2].to == nil, "simulación: campos opcionales")
    check(p.blocked.first?.reason == "en uso", "simulación: bloqueados")
}
if let c = decode([ConflictItem].self, Fixture.conflicts)?.first {
    check(c.winnerLabel == "NAS" && c.loserLabel == "Mac", "conflictos: quién gana")
    check(c.copyA.hasSuffix(".txt") && c.pathA == "/tmp/A/b.txt", "conflictos: rutas")
}
if let v = decode([VersionItem].self, Fixture.versions)?.first {
    check(v.side == "A" && v.original == "a.txt", "versiones")
}
if let h = decode([HistoryItem].self, Fixture.history) {
    check(h.count == 2 && h[1].path == nil && h[0].id != h[1].id, "historial")
}
if let s = decode(StatusResponse.self, Fixture.status) {
    check(s.exe?.hasSuffix("homesyncd") == true && s.exeMtimeMs == 1_796_680_000_123 && s.pid == 812,
          "estado: ejecutable del servicio")
    check(s.tasks[0].guardDeletes == nil && s.tasks[1].guardDeletes == 25 && s.tasks[1].guardTotal == 30,
          "estado: borrado retenido")
    let path = "/Applications/HomeSync.app/Contents/MacOS/homesyncd"
    check(!ServiceVersion.isOutdated(status: s, bundledPath: path, bundledMtimeMs: 1_796_680_000_123), "versión: el mismo servicio")
    check(!ServiceVersion.isOutdated(status: s, bundledPath: path, bundledMtimeMs: 1_796_680_000_124), "versión: tolera 1 ms")
    check(ServiceVersion.isOutdated(status: s, bundledPath: path, bundledMtimeMs: 1_796_690_000_000), "versión: otra compilación")
    check(ServiceVersion.isOutdated(status: s, bundledPath: "/Users/ana/dist/HomeSync.app/Contents/MacOS/homesyncd",
                                    bundledMtimeMs: 1_796_680_000_123), "versión: otra copia de la app")
}
if let e = decode(EventsResponse.self, Fixture.events) {
    check(e.lastSeq == 6 && e.events.count == 5, "avisos: decodificar")
    let all = NoticeBuilder.build(e.events, enabled: Set(NoticeKind.allCases))
    check(all.count == 3, "avisos: se agrupan por tarea y tipo, y se ignora lo desconocido")
    check(all.first?.kind == .conflict && all.first?.body.hasPrefix("3 archivos") == true, "avisos: conflictos sumados")
    check(all.first?.title == "Conflicto en «Fotos»", "avisos: título")
    check(all.dropFirst().first?.kind == .guardHeld && all.dropFirst().first?.body.hasPrefix("Se eliminarían 25") == true,
          "avisos: borrado retenido")
    check(all.first?.identifier == "conflict-t1", "avisos: identificador estable")
    let some = NoticeBuilder.build(e.events, enabled: [.guardHeld])
    check(some.map(\.kind) == [.guardHeld], "avisos: tipos desactivados")
}
// Equipos remotos
if let v = decode([VolumeEntry].self, #"[{"name":"Disco del sistema","path":"/","protected":false,"total":250000000000,"free":90000000000},{"name":"TimeMachine_MACMINI","path":"/Volumes/TimeMachine_MACMINI","protected":true}]"#) {
    check(v.count == 2 && v[0].free == 90_000_000_000 && v[1].protected && v[1].total == nil, "equipos: discos")
}
if let l = decode(DirListing.self, #"{"path":"/Volumes","parent":"/","protected":true,"truncated":false,"entries":[{"name":"Backup_1TB","path":"/Volumes/Backup_1TB","protected":false}]}"#) {
    check(l.protected && l.parent == "/" && l.entries.first?.name == "Backup_1TB", "equipos: carpetas")
}
if let c = decode(SystemConfig.self, #"{"hostname":"MacMini","home":"/Users/ana","protected":["/Volumes/Backup_LR"]}"#) {
    check(c.hostname == "MacMini" && c.protected.count == 1, "equipos: datos del equipo")
}
do {
    let d = RemoteDevice(name: "Mac mini", host: "mac-mini.local", user: "ana")
    check(d.id.count == 8 && d.remoteSocket == "/Users/ana/Library/Application Support/HomeSync/homesyncd.sock",
          "equipos: socket remoto")
    check(d.localSocket.utf8.count < 104, "equipos: el socket local cabe en sun_path (\(d.localSocket.utf8.count))")
    let args = SSHTunnel.arguments(for: d, key: "/k k/id", knownHosts: "/k k/kh")
    check(args.contains("BatchMode=yes") && args.contains("ExitOnForwardFailure=yes") && args.contains("-N"),
          "equipos: ssh sin terminal ni preguntas")
    if let i = args.firstIndex(of: "-i") { check(args[i + 1] == "/k k/id", "equipos: clave propia (ruta con espacios)") }
    check(args.contains("UserKnownHostsFile=\"/k k/kh\""), "equipos: equipos conocidos propios")
    check(args.last == "ana@mac-mini.local" && args.contains("\(d.localSocket):\(d.remoteSocket)"), "equipos: reenvío del socket")
    check(SSHTunnel.explain("ana@x: Permission denied (publickey).", device: d).contains("Autorízala"), "equipos: clave sin autorizar")
    check(SSHTunnel.explain("ssh: Could not resolve hostname x: nodename nor servname provided", device: d).contains("No se encuentra"),
          "equipos: nombre desconocido")
    check(SSHTunnel.explain("ssh: connect to host x port 22: Connection refused", device: d).contains("Sesión remota"),
          "equipos: sesión remota desactivada")
    check(SSHTunnel.explain("ssh: connect to host x port 22: Operation timed out", device: d).contains("no responde"),
          "equipos: sin respuesta")
    if let suite = UserDefaults(suiteName: "homesync.kitcheck.\(getpid())") {
        DeviceStore.save([d], suite)
        check(DeviceStore.load(suite) == [d], "equipos: se guardan")
        suite.removePersistentDomain(forName: "homesync.kitcheck.\(getpid())")
    }
    if let e = decode(EventsResponse.self, Fixture.events), let first = NoticeBuilder.build(e.events, enabled: Set(NoticeKind.allCases)).first {
        let n = first.on(device: "Mac mini")
        check(n.title == "Mac mini · Conflicto en «Fotos»" && n.identifier == first.identifier && first.on(device: nil) == first,
              "equipos: avisos con el nombre del equipo")
    }
}
check(HSFormat.parse("2026-12-07T21:43:55.732Z") != nil, "fechas con milisegundos")
check(HSFormat.parse("2026-12-07T21:43:55Z") != nil, "fechas sin milisegundos")
check(HSFormat.date(nil as String?) == "Nunca", "fecha ausente")

// MARK: - Parte 2: servicio real

func locateDaemon() -> String? {
    var candidates: [String] = []
    if CommandLine.arguments.count > 1 { candidates.append(CommandLine.arguments[1]) }
    if let env = ProcessInfo.processInfo.environment["HOMESYNCD_PATH"] { candidates.append(env) }
    candidates.append("../engine/target/release/homesyncd")
    candidates.append("engine/target/release/homesyncd")
    return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
}

/// Repite `probe` hasta que devuelva true o pase el tiempo.
func waitFor(_ what: String, seconds: Double = 30, _ probe: () async -> Bool) async -> Bool {
    let deadline = Date().addingTimeInterval(seconds)
    while Date() < deadline {
        if await probe() { return true }
        try? await Task.sleep(nanoseconds: 300_000_000)
    }
    print("  (esperando «\(what)» se agotó el tiempo)")
    return false
}

func write(_ text: String, _ url: URL) {
    try? text.write(to: url, atomically: false, encoding: .utf8)
}

func read(_ url: URL) -> String? {
    try? String(contentsOf: url, encoding: .utf8)
}

print("Parte 2: servicio real")

guard let daemonPath = locateDaemon() else {
    print("  FALLO  no encuentro homesyncd (compila el motor o pasa su ruta)")
    exit(1)
}

// /tmp y nombre corto: la ruta de un socket Unix no puede pasar de 104 bytes.
let root = URL(fileURLWithPath: "/tmp/hskit-\(Int.random(in: 100_000...999_999))")
let dirA = root.appendingPathComponent("A")
let dirB = root.appendingPathComponent("B")
try FileManager.default.createDirectory(at: dirA, withIntermediateDirectories: true)
try FileManager.default.createDirectory(at: dirB, withIntermediateDirectories: true)
write("uno", dirA.appendingPathComponent("a.txt"))
write("dos", dirA.appendingPathComponent("b.txt"))

let socketPath = root.appendingPathComponent("s.sock").path
let daemon = Process()
daemon.executableURL = URL(fileURLWithPath: daemonPath)
daemon.arguments = ["--db", root.appendingPathComponent("db.sqlite").path, "--socket", socketPath]
let logURL = root.appendingPathComponent("homesyncd.log")
FileManager.default.createFile(atPath: logURL.path, contents: nil)
let logHandle = try FileHandle(forWritingTo: logURL)
daemon.standardOutput = logHandle
daemon.standardError = logHandle
try daemon.run()

let client = RPCClient(socketPath: socketPath)

func status() async -> TaskStatus? {
    try? await client.call("system.status", as: StatusResponse.self).tasks.first
}

check(await waitFor("arranque del servicio", seconds: 10) { (try? client.callSync("system.status")) != nil },
      "el servicio arranca y responde")
if let s = try? await client.call("system.status", as: StatusResponse.self) {
    let mtime = ServiceVersion.mtimeMs(of: daemonPath)
    check(!ServiceVersion.isOutdated(status: s, bundledPath: daemonPath, bundledMtimeMs: mtime),
          "versión: el servicio se reconoce como el mismo ejecutable")
}

do {
    let created = try await client.call("task.create", [
        "name": "prueba", "mode": "two-way",
        "a": dirA.path, "b": dirB.path, "label_a": "Mac", "label_b": "NAS",
        "delete_policy": "versions", "retention_days": 30, "exclusions": ["*.tmp", "*.psb"],
    ], as: TaskConfigDTO.self)
    check(created.name == "prueba" && created.labelB == "NAS", "alta de tarea")
    check(created.exclusions.filter { $0 == "*.tmp" }.count == 1 && created.exclusions.contains("*.psb"),
          "exclusiones sin duplicados")
    check(await waitFor("tarea en pausa") { await status()?.paused == true }, "la tarea nueva empieza en pausa")

    let plan = try await client.call("task.plan", ["task": created.id], as: PlanResponse.self, timeout: 120)
    check(plan.actions.filter { $0.kind == "copy" && $0.to == "B" }.count == 2, "simulación: 2 copias hacia NAS")
    check(!FileManager.default.fileExists(atPath: dirB.appendingPathComponent("a.txt").path),
          "la simulación no escribe nada")

    try await client.send("task.resume", ["task": created.id])
    check(await waitFor("primera sincronización") {
        let s = await status()
        return read(dirB.appendingPathComponent("b.txt")) == "dos" && s?.state == "al-dia"
    }, "activar: copia y queda «al día»")
    if let s = await status() {
        check(s.files == 2 && s.lastCycleAt != nil, "estado tras sincronizar")
    }

    // Conflicto (mismo archivo cambiado en los dos lados) y un borrado.
    try await client.send("task.pause", ["task": created.id])
    check(await waitFor("pausa") { await status()?.paused == true }, "pausar")
    write("versión Mac", dirA.appendingPathComponent("b.txt"))
    try await Task.sleep(nanoseconds: 1_200_000_000)
    write("versión NAS", dirB.appendingPathComponent("b.txt"))
    try FileManager.default.removeItem(at: dirB.appendingPathComponent("a.txt"))
    try await client.send("task.resume", ["task": created.id])

    var conflicts: [ConflictItem] = []
    check(await waitFor("conflicto") {
        conflicts = (try? await client.call("conflict.list", ["task": created.id], as: [ConflictItem].self)) ?? []
        return conflicts.count == 1
    }, "se detecta el conflicto")
    if let c = conflicts.first {
        check(c.path == "b.txt" && FileManager.default.fileExists(atPath: c.copyA), "la copia de conflicto existe")
        check(await waitFor("copia de conflicto en NAS") {
            FileManager.default.fileExists(atPath: dirB.appendingPathComponent(c.conflictPath).path)
        }, "la copia de conflicto llega al otro lado")

        try await client.send("conflict.resolve", ["task": created.id, "id": c.id, "keep": "both"])
        let left = try await client.call("conflict.list", ["task": created.id], as: [ConflictItem].self)
        check(left.isEmpty, "resolver «conservar las dos»")
        let ev = try await client.call("events.since", ["seq": 0], as: EventsResponse.self)
        let notices = NoticeBuilder.build(ev.events, enabled: Set(NoticeKind.allCases))
        check(notices.contains { $0.kind == .conflict && $0.title == "Conflicto en «prueba»" }, "aviso de conflicto")
    }

    check(await waitFor("borrado propagado") {
        !FileManager.default.fileExists(atPath: dirA.appendingPathComponent("a.txt").path)
    }, "el borrado se propaga")
    let versions = try await client.call("version.list", ["task": created.id], as: [VersionItem].self)
    if let v = versions.first(where: { $0.original == "a.txt" }) {
        check(FileManager.default.fileExists(atPath: v.stored), "lo borrado está en versiones")
        try await client.send("version.restore", ["task": created.id, "id": v.id])
        check(read(dirA.appendingPathComponent("a.txt")) == "uno", "restaurar una versión")
    } else {
        check(false, "lo borrado está en versiones")
    }

    let history = try await client.call("history.list", ["task": created.id, "limit": 50], as: [HistoryItem].self)
    check(history.contains { $0.kind == "conflict" }, "historial con el conflicto")

    _ = try await client.call("task.update", ["task": created.id, "name": "renombrada", "retention_days": 10],
                              as: TaskConfigDTO.self)
    let list = try await client.call("task.list", as: [TaskConfigDTO].self)
    check(list.first?.name == "renombrada" && list.first?.retentionDays == 10, "editar tarea")

    do {
        try await client.send("conflict.resolve", ["task": created.id, "id": 999, "keep": "both"])
        check(false, "un error del servicio llega como RPCError")
    } catch let e as RPCError {
        check(!e.message.isEmpty, "un error del servicio llega como RPCError")
    }

    // Explorar el equipo (lo que usa el selector de carpetas remoto).
    let cfg = try await client.call("system.config", as: SystemConfig.self)
    check(!cfg.hostname.isEmpty, "system.config")
    let vols = try await client.call("fs.volumes", as: [VolumeEntry].self)
    check(vols.first?.path == "/" && (vols.first?.total ?? 0) > 0, "fs.volumes")
    let listing = try await client.call("fs.list", ["path": root.path], as: DirListing.self)
    check(listing.entries.contains { $0.path == dirA.path } && !listing.protected, "fs.list")
    let made = try await client.call("fs.mkdir", ["path": root.appendingPathComponent("Nueva").path], as: DirEntry.self)
    check(made.name == "Nueva" && FileManager.default.fileExists(atPath: made.path), "fs.mkdir")

    try await client.send("task.remove", ["task": created.id])
    let after = try await client.call("task.list", as: [TaskConfigDTO].self)
    check(after.isEmpty, "retirar tarea")
    check(read(dirA.appendingPathComponent("b.txt")) != nil && read(dirB.appendingPathComponent("b.txt")) != nil,
          "retirar no borra archivos")
} catch {
    failures += 1
    print("  FALLO  error inesperado: \(error.localizedDescription)")
}

// Salida ordenada (así se actualiza el servicio).
try? await client.send("system.shutdown")
check(await waitFor("salida del servicio", seconds: 20) { !daemon.isRunning }, "system.shutdown cierra el servicio")
if daemon.isRunning { daemon.terminate() }
daemon.waitUntilExit()
check(daemon.terminationStatus == 0 && !FileManager.default.fileExists(atPath: socketPath), "sale bien y retira el socket")
if failures == 0 {
    try? FileManager.default.removeItem(at: root)
    print("\nHomeSyncKit: todo correcto.")
    exit(0)
} else {
    print("\nHomeSyncKit: \(failures) fallos. Registro del servicio: \(logURL.path)")
    exit(1)
}
