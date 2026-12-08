// Equipos remotos: otro Mac con homesyncd (p. ej. el Mac mini) al que la app
// se conecta con un túnel SSH que reenvía un socket local al socket remoto.
// La clave SSH es propia de la app y el equipo remoto la limita a ese túnel
// (ver docs/operations/mac-mini.md).

import Foundation

public struct RemoteDevice: Codable, Identifiable, Hashable, Sendable {
    /// Identificador corto (la ruta del socket local tiene un límite de longitud).
    public var id: String
    public var name: String
    public var host: String
    public var user: String

    public init(id: String = String(UUID().uuidString.prefix(8)).lowercased(), name: String, host: String, user: String) {
        self.id = id
        self.name = name
        self.host = host
        self.user = user
    }

    /// Socket del servicio en el equipo remoto (macOS: /Users/<usuario>).
    public var remoteSocket: String {
        "/Users/\(user)/Library/Application Support/HomeSync/homesyncd.sock"
    }

    /// Socket local por el que la app habla con ese servicio.
    public var localSocket: String {
        RPCClient.appSupportDirectory.appendingPathComponent("remotos/\(id).sock").path
    }
}

public enum DeviceStore {
    static let key = "devices.remote"

    public static func load(_ defaults: UserDefaults = .standard) -> [RemoteDevice] {
        guard let data = defaults.data(forKey: key),
              let list = try? JSONDecoder().decode([RemoteDevice].self, from: data) else { return [] }
        return list
    }

    public static func save(_ list: [RemoteDevice], _ defaults: UserDefaults = .standard) {
        if let data = try? JSONEncoder().encode(list) { defaults.set(data, forKey: key) }
    }
}

public enum SSHKeys {
    public static var directory: URL { RPCClient.appSupportDirectory.appendingPathComponent("ssh", isDirectory: true) }
    public static var privateKey: URL { directory.appendingPathComponent("id_ed25519") }
    public static var knownHosts: URL { directory.appendingPathComponent("known_hosts") }

    /// Comentario de la clave: «HomeSync@<nombre del Mac>», sin caracteres raros.
    static var comment: String {
        let name = Host.current().localizedName ?? "Mac"
        let safe = name.unicodeScalars.map { CharacterSet.alphanumerics.contains($0) && $0.isASCII ? Character($0) : "-" }
        return "HomeSync@" + String(safe)
    }

    /// Crea la clave de la app si falta y devuelve la pública (una línea).
    public static func ensure() throws -> String {
        let fm = FileManager.default
        try fm.createDirectory(at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        if !fm.fileExists(atPath: privateKey.path) {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/usr/bin/ssh-keygen")
            p.arguments = ["-q", "-t", "ed25519", "-N", "", "-C", comment, "-f", privateKey.path]
            p.standardOutput = FileHandle.nullDevice
            p.standardError = FileHandle.nullDevice
            try p.run()
            p.waitUntilExit()
            guard p.terminationStatus == 0 else {
                throw ClientError.io("no se pudo crear la clave SSH (ssh-keygen terminó con \(p.terminationStatus))")
            }
        }
        let pub = try String(contentsOf: privateKey.appendingPathExtension("pub"), encoding: .utf8)
        return pub.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Orden para el equipo remoto, desde la carpeta del paquete instalado.
    public static func authorizeCommand(_ publicKey: String) -> String {
        "cd ~/HomeSync-mini && ./install.sh --autorizar '\(publicKey)'"
    }
}

/// Túnel SSH hacia un equipo. Se relanza solo si se cae (con espera creciente).
public final class SSHTunnel: @unchecked Sendable {
    public let device: RemoteDevice
    private let lock = NSLock()
    private var process: Process?
    private var errText = ""
    private var lastStart: Date?
    private var backoff: TimeInterval = 5
    private var lastFailure: String?

    public init(device: RemoteDevice) {
        self.device = device
    }

    /// Argumentos de ssh: sin terminal, solo el reenvío, con la clave y los
    /// equipos conocidos propios de la app. El primer contacto acepta la
    /// identidad del equipo; si después cambia, se rechaza.
    public static func arguments(for d: RemoteDevice, key: String, knownHosts: String) -> [String] {
        // Rutas con espacios («Application Support»): -i va en su propio argumento
        // y UserKnownHostsFile entre comillas (ssh lo lee como una línea de configuración).
        [
            "-N", "-T",
            "-F", "/dev/null",
            "-i", key,
            "-o", "BatchMode=yes",
            "-o", "ExitOnForwardFailure=yes",
            "-o", "ServerAliveInterval=15",
            "-o", "ServerAliveCountMax=3",
            "-o", "ConnectTimeout=10",
            "-o", "StreamLocalBindUnlink=yes",
            "-o", "IdentitiesOnly=yes",
            "-o", "UserKnownHostsFile=\"\(knownHosts)\"",
            "-o", "StrictHostKeyChecking=accept-new",
            "-o", "ControlMaster=no",
            "-L", "\(d.localSocket):\(d.remoteSocket)",
            "\(d.user)@\(d.host)",
        ]
    }

    /// Explica en español por qué no se pudo conectar, a partir de lo que dijo ssh.
    public static func explain(_ stderr: String, device d: RemoteDevice) -> String {
        let s = stderr.lowercased()
        if s.contains("permission denied") {
            return "\(d.name) no reconoce la clave de la app. Autorízala en Ajustes › Equipos."
        }
        if s.contains("could not resolve hostname") || s.contains("nodename nor servname") {
            return "No se encuentra «\(d.host)» en la red."
        }
        if s.contains("connection refused") {
            return "\(d.name) rechaza la conexión: activa Sesión remota en Compartir."
        }
        if s.contains("timed out") || s.contains("no route to host") || s.contains("host is down") || s.contains("network is unreachable") {
            return "\(d.name) no responde: ¿está encendido y en la misma red?"
        }
        if s.contains("host identification has changed") || s.contains("host key verification failed") {
            return "La identidad de \(d.name) ha cambiado. Por seguridad no se conecta; revisa el equipo antes de volver a añadirlo."
        }
        let line = stderr.split(separator: "\n").last.map(String.init)?.trimmingCharacters(in: .whitespaces) ?? ""
        return line.isEmpty ? "No se pudo conectar con \(d.name)." : "No se pudo conectar con \(d.name): \(line)"
    }

    public var isRunning: Bool {
        lock.lock(); defer { lock.unlock() }
        return process?.isRunning == true
    }

    /// Motivo de la última caída, si la hubo.
    public var failure: String? {
        lock.lock(); defer { lock.unlock() }
        return lastFailure
    }

    /// Arranca el túnel si no está en marcha y ya ha pasado la espera tras la última caída.
    public func startIfNeeded() {
        lock.lock()
        defer { lock.unlock() }
        if process?.isRunning == true { return }
        if let last = lastStart, Date().timeIntervalSince(last) < backoff { return }
        lastStart = Date()
        let fm = FileManager.default
        try? fm.createDirectory(atPath: (device.localSocket as NSString).deletingLastPathComponent,
                                withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        try? fm.removeItem(atPath: device.localSocket)
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/ssh")
        p.arguments = Self.arguments(for: device, key: SSHKeys.privateKey.path, knownHosts: SSHKeys.knownHosts.path)
        let pipe = Pipe()
        p.standardError = pipe
        p.standardOutput = FileHandle.nullDevice
        p.standardInput = FileHandle.nullDevice
        errText = ""
        pipe.fileHandleForReading.readabilityHandler = { [weak self] h in
            let data = h.availableData
            guard !data.isEmpty, let self else { return }
            self.lock.lock()
            self.errText += String(decoding: data, as: UTF8.self)
            if self.errText.count > 4000 { self.errText = String(self.errText.suffix(4000)) }
            self.lock.unlock()
        }
        let started = Date()
        p.terminationHandler = { [weak self] _ in
            pipe.fileHandleForReading.readabilityHandler = nil
            guard let self else { return }
            self.lock.lock()
            self.lastFailure = SSHTunnel.explain(self.errText, device: self.device)
            // Si estuvo un rato en marcha, se reintenta pronto; si falla al momento, cada vez más despacio.
            self.backoff = Date().timeIntervalSince(started) > 60 ? 5 : min(self.backoff * 2, 120)
            self.lock.unlock()
        }
        do {
            try p.run()
            process = p
        } catch {
            lastFailure = "No se pudo lanzar ssh: \(error.localizedDescription)"
        }
    }

    /// Se llama cuando el servicio remoto responde: la conexión está sana.
    public func markHealthy() {
        lock.lock(); defer { lock.unlock() }
        lastFailure = nil
        backoff = 5
    }

    public func stop() {
        lock.lock()
        let p = process
        process = nil
        lock.unlock()
        p?.terminate()
        try? FileManager.default.removeItem(atPath: device.localSocket)
    }
}
