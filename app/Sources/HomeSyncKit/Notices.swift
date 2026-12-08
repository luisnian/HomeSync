// Lógica pura de los avisos y de la actualización del servicio, separada de
// AppKit para poder probarla (HomeSyncKitCheck).

import Foundation

/// Tipos de aviso que emite el servicio (`events.since`).
public enum NoticeKind: String, CaseIterable, Sendable {
    case conflict, guardHeld = "guard", error, unavailable, recovered

    /// Texto para los ajustes.
    public var settingsLabel: String {
        switch self {
        case .conflict: return "Conflictos"
        case .guardHeld: return "Borrados masivos retenidos"
        case .error: return "Errores y permisos"
        case .unavailable: return "Carpeta o volumen desconectado mucho rato"
        case .recovered: return "Vuelve a estar al día (tras un aviso)"
        }
    }
}

/// Una notificación lista para mostrar.
public struct NoticeSpec: Equatable, Sendable {
    public let kind: NoticeKind
    public let taskId: String
    public let title: String
    public let body: String
    /// Identificador estable: una notificación nueva del mismo tipo y tarea sustituye a la anterior.
    public var identifier: String { "\(kind.rawValue)-\(taskId)" }
}

public enum NoticeBuilder {
    /// Primera letra en mayúscula.
    static func sentence(_ s: String) -> String {
        guard let first = s.first else { return s }
        return String(first).uppercased() + String(s.dropFirst())
    }

    /// Agrupa los avisos por tarea y tipo (diez conflictos en un ciclo son una
    /// notificación) y descarta los tipos desactivados. Mantiene el orden de llegada.
    public static func build(_ events: [EventItem], enabled: Set<NoticeKind>) -> [NoticeSpec] {
        var order: [String] = []
        var groups: [String: [EventItem]] = [:]
        for e in events {
            guard let kind = NoticeKind(rawValue: e.kind), enabled.contains(kind) else { continue }
            let key = "\(kind.rawValue)-\(e.taskId)"
            if groups[key] == nil { order.append(key) }
            groups[key, default: []].append(e)
        }
        return order.compactMap { key in
            guard let list = groups[key], let last = list.last, let kind = NoticeKind(rawValue: last.kind) else { return nil }
            let name = last.taskName
            switch kind {
            case .conflict:
                let n = list.reduce(0) { $0 + max($1.count, 1) }
                return NoticeSpec(
                    kind: kind, taskId: last.taskId,
                    title: "Conflicto en «\(name)»",
                    body: n == 1
                        ? "Un archivo cambió en los dos lados. Se han guardado las dos versiones; elige cuál te quedas."
                        : "\(n) archivos cambiaron en los dos lados. Se han guardado las dos versiones de cada uno."
                )
            case .guardHeld:
                return NoticeSpec(kind: kind, taskId: last.taskId,
                                  title: "Borrado retenido en «\(name)»",
                                  body: sentence(last.message) + ".")
            case .error:
                return NoticeSpec(kind: kind, taskId: last.taskId,
                                  title: "«\(name)» necesita atención",
                                  body: sentence(last.message))
            case .unavailable:
                return NoticeSpec(kind: kind, taskId: last.taskId,
                                  title: "«\(name)» no puede sincronizar",
                                  body: sentence(last.message))
            case .recovered:
                return NoticeSpec(kind: kind, taskId: last.taskId,
                                  title: "«\(name)» vuelve a estar al día", body: "Ya no hace falta hacer nada.")
            }
        }
    }
}

extension NoticeSpec {
    /// El mismo aviso con el nombre del equipo delante (avisos de otro Mac).
    public func on(device: String?) -> NoticeSpec {
        guard let device, !device.isEmpty else { return self }
        return NoticeSpec(kind: kind, taskId: taskId, title: "\(device) · \(title)", body: body)
    }
}

public enum ServiceVersion {
    /// `true` si el servicio en marcha no es el ejecutable que lleva esta app
    /// (otra ruta u otra compilación): hay que pedirle que salga para que
    /// macOS lance el nuevo.
    public static func isOutdated(status: StatusResponse, bundledPath: String, bundledMtimeMs: Int64?) -> Bool {
        guard let exe = status.exe, !exe.isEmpty else { return true }
        let running = URL(fileURLWithPath: exe).resolvingSymlinksInPath().standardizedFileURL.path
        let bundled = URL(fileURLWithPath: bundledPath).resolvingSymlinksInPath().standardizedFileURL.path
        if running != bundled { return true }
        guard let a = status.exeMtimeMs, let b = bundledMtimeMs else { return false }
        return abs(a - b) > 1
    }

    /// Fecha de modificación de un archivo en milisegundos desde 1970.
    public static func mtimeMs(of path: String) -> Int64? {
        guard let d = (try? FileManager.default.attributesOfItem(atPath: path))?[.modificationDate] as? Date else { return nil }
        return Int64((d.timeIntervalSince1970 * 1000).rounded(.down))
    }
}
