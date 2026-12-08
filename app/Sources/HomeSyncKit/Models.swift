// Tipos de la API local (docs/protocol.md). Las claves llegan en snake_case.

import Foundation

public struct StatusResponse: Decodable {
    public let `protocol`: Int
    public let version: String
    /// Ejecutable del servicio en marcha y su fecha (ms desde 1970).
    public let exe: String?
    public let exeMtimeMs: Int64?
    public let pid: Int?
    public let tasks: [TaskStatus]
}

public struct LastCounts: Decodable, Hashable {
    public let copied: Int
    public let renamed: Int
    public let deleted: Int
    public let conflicts: Int
    public let adopted: Int
}

public struct TaskStatus: Decodable, Identifiable, Hashable {
    public let id: String
    public let name: String
    public let mode: String
    public let rootA: String
    public let rootB: String
    public let labelA: String
    public let labelB: String
    public let paused: Bool
    public let state: String
    public let message: String?
    public let lastCycleAt: String?
    public let lastCounts: LastCounts?
    public let blocked: [[String]]
    public let errors: [[String]]
    public let files: Int
    public let progressDone: Int?
    public let progressTotal: Int?
    /// Borrado masivo retenido a la espera de confirmar o descartar.
    public let guardDeletes: Int?
    public let guardTotal: Int?

    public var isTwoWay: Bool { mode == "two-way" }

    /// Acciones que faltan del ciclo en curso.
    public var pending: Int {
        guard let total = progressTotal, let done = progressDone else { return 0 }
        return max(total - done, 0)
    }

    public var fraction: Double? {
        guard let total = progressTotal, total > 0, let done = progressDone else { return nil }
        return min(Double(done) / Double(total), 1)
    }
}

public struct TaskConfigDTO: Decodable, Identifiable, Hashable {
    public let id: String
    public let name: String
    public let mode: String
    public let rootA: String
    public let rootB: String
    public let labelA: String
    public let labelB: String
    public let deletePolicy: String
    public let retentionDays: Int
    public let exclusions: [String]
    /// Copia coherente: segundos sin cambios en el origen antes de copiar (0 = no).
    public let quietSecs: Int?
    public let guardPercent: Int?
    public let guardMax: Int?
}

/// Un disco montado de un equipo (`fs.volumes`).
public struct VolumeEntry: Decodable, Identifiable, Hashable {
    public let name: String
    public let path: String
    public let protected: Bool
    public let total: Int64?
    public let free: Int64?
    public var id: String { path }
}

/// Una subcarpeta (`fs.list`, `fs.mkdir`).
public struct DirEntry: Decodable, Identifiable, Hashable {
    public let name: String
    public let path: String
    public let protected: Bool
    public var id: String { path }
}

public struct DirListing: Decodable {
    public let path: String
    public let parent: String?
    public let protected: Bool
    public let truncated: Bool
    public let entries: [DirEntry]
}

/// Datos del equipo donde corre el servicio (`system.config`).
public struct SystemConfig: Decodable, Hashable {
    public let hostname: String
    public let home: String?
    public let protected: [String]
}

public struct PlanAction: Decodable, Hashable {
    public let path: String
    public let action: String
    public let kind: String
    public let to: String?
    public let size: Int?
}

public struct BlockedItem: Decodable, Hashable {
    public let path: String
    public let reason: String
}

public struct PlanResponse: Decodable {
    public let outcome: String
    public let alreadyEqual: Int
    public let actions: [PlanAction]
    public let blocked: [BlockedItem]
}

public struct HistoryItem: Decodable, Identifiable, Hashable {
    public let ts: String
    public let level: String
    public let kind: String
    public let path: String?
    public let message: String
    public var id: String { ts + kind + (path ?? "") + message }
}

public struct ConflictItem: Decodable, Identifiable, Hashable {
    public let id: Int
    public let task: String
    public let path: String
    public let conflictPath: String
    public let winner: String
    public let detectedAt: String
    public let labelA: String
    public let labelB: String
    public let pathA: String
    public let copyA: String

    public var winnerLabel: String { winner == "A" ? labelA : labelB }
    public var loserLabel: String { winner == "A" ? labelB : labelA }
}

public struct EventItem: Decodable, Hashable {
    public let seq: Int
    public let ts: String
    public let taskId: String
    public let taskName: String
    public let kind: String
    public let message: String
    public let count: Int
}

public struct EventsResponse: Decodable {
    public let lastSeq: Int
    public let events: [EventItem]
}

public struct VersionItem: Decodable, Identifiable, Hashable {
    public let id: Int
    public let side: String
    public let original: String
    public let reason: String
    public let stored: String
    public let createdAt: String
    public let expiresAt: String
}

public enum HSFormat {
    private static let isoFractional: ISO8601DateFormatter = {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f
    }()
    private static let isoPlain = ISO8601DateFormatter()
    private static let human: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: "es_ES")
        f.dateStyle = .medium
        f.timeStyle = .short
        f.doesRelativeDateFormatting = true
        return f
    }()

    public static func parse(_ s: String) -> Date? {
        isoFractional.date(from: s) ?? isoPlain.date(from: s)
    }

    public static func date(_ s: String?) -> String {
        guard let s else { return "Nunca" }
        guard let d = parse(s) else { return s }
        return human.string(from: d)
    }

    public static func date(_ d: Date?) -> String {
        guard let d else { return "—" }
        return human.string(from: d)
    }

    public static func bytes(_ n: Int) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(n), countStyle: .file)
    }

    public static func number(_ n: Int) -> String {
        let f = NumberFormatter()
        f.locale = Locale(identifier: "es_ES")
        f.numberStyle = .decimal
        return f.string(from: NSNumber(value: n)) ?? "\(n)"
    }
}
