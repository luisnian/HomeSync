// Cliente de la API local de homesyncd: JSON-RPC 2.0, un mensaje por línea,
// sobre un socket Unix (ver docs/protocol.md).

import Foundation
import Darwin

public struct RPCError: Error, LocalizedError {
    public let code: Int
    public let message: String
    public var errorDescription: String? { message }
}

public enum ClientError: Error, LocalizedError {
    case notRunning(String)
    case io(String)
    case badResponse(String)

    public var errorDescription: String? {
        switch self {
        case .notRunning(let m): return "El servicio HomeSync no responde (\(m))."
        case .io(let m): return "Error de comunicación con el servicio: \(m)"
        case .badResponse(let m): return "Respuesta no válida del servicio: \(m)"
        }
    }
}

public final class RPCClient: @unchecked Sendable {
    public let socketPath: String
    private let queue = DispatchQueue(label: "homesync.rpc", attributes: .concurrent)

    public init(socketPath: String) {
        self.socketPath = socketPath
    }

    /// Carpeta de datos de la aplicación (la misma que usa el servicio).
    public static var appSupportDirectory: URL {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/HomeSync", isDirectory: true)
    }

    public static var defaultSocketPath: String {
        appSupportDirectory.appendingPathComponent("homesyncd.sock").path
    }

    private static func errnoText() -> String {
        String(cString: strerror(errno))
    }

    /// Llamada bloqueante: no usar en el hilo principal salvo para comprobaciones rápidas.
    public func callSync(_ method: String, _ params: [String: Any] = [:], timeout seconds: Int = 60) throws -> Any {
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw ClientError.io(Self.errnoText()) }
        defer { Darwin.close(fd) }

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let pathBytes = Array(socketPath.utf8) + [0]
        let capacity = MemoryLayout.size(ofValue: addr.sun_path)
        guard pathBytes.count <= capacity else { throw ClientError.io("la ruta del socket es demasiado larga") }
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            raw.copyBytes(from: pathBytes)
        }
        let connected = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                Darwin.connect(fd, sa, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard connected == 0 else { throw ClientError.notRunning(Self.errnoText()) }

        var timeout = timeval(tv_sec: seconds, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))

        let request: [String: Any] = ["jsonrpc": "2.0", "id": 1, "method": method, "params": params]
        var data = try JSONSerialization.data(withJSONObject: request)
        data.append(0x0A)
        try data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) in
            var offset = 0
            while offset < raw.count {
                let n = Darwin.write(fd, raw.baseAddress! + offset, raw.count - offset)
                if n <= 0 { throw ClientError.io(Self.errnoText()) }
                offset += n
            }
        }

        var response = Data()
        var buffer = [UInt8](repeating: 0, count: 65536)
        while true {
            let n = Darwin.read(fd, &buffer, buffer.count)
            if n < 0 { throw ClientError.io(Self.errnoText()) }
            if n == 0 { break }
            response.append(contentsOf: buffer[0..<n])
            if buffer[n - 1] == 0x0A { break }
        }
        guard let object = try JSONSerialization.jsonObject(with: response) as? [String: Any] else {
            throw ClientError.badResponse("no es un objeto JSON")
        }
        if let error = object["error"] as? [String: Any] {
            throw RPCError(code: error["code"] as? Int ?? -32000, message: error["message"] as? String ?? "error desconocido")
        }
        return object["result"] ?? NSNull()
    }

    /// Decodifica un resultado de la API (claves en snake_case).
    public static func decode<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(T.self, from: data)
    }

    /// Llamada asíncrona que decodifica el resultado.
    public func call<T: Decodable>(_ method: String, _ params: [String: Any] = [:], as type: T.Type, timeout: Int = 60) async throws -> T {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<T, Error>) in
            queue.async {
                do {
                    let any = try self.callSync(method, params, timeout: timeout)
                    let data = try JSONSerialization.data(withJSONObject: any, options: [.fragmentsAllowed])
                    continuation.resume(returning: try Self.decode(T.self, from: data))
                } catch {
                    continuation.resume(throwing: error)
                }
            }
        }
    }

    /// Llamada asíncrona sin resultado que interese.
    public func send(_ method: String, _ params: [String: Any] = [:]) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            queue.async {
                do {
                    _ = try self.callSync(method, params)
                    continuation.resume()
                } catch {
                    continuation.resume(throwing: error)
                }
            }
        }
    }
}
