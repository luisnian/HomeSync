// Notificaciones del sistema a partir de los avisos del servicio.

import AppKit
import HomeSyncKit
import UserNotifications

@MainActor
final class Notifier: NSObject, ObservableObject, UNUserNotificationCenterDelegate {
    @Published private(set) var authorization: UNAuthorizationStatus = .notDetermined

    /// Qué hacer al pulsar una notificación (lo fija AppModel).
    var onOpen: ((NoticeKind, String) -> Void)?

    private var center: UNUserNotificationCenter { UNUserNotificationCenter.current() }

    override init() {
        super.init()
        center.delegate = self
        Task { await refreshAuthorization() }
    }

    func refreshAuthorization() async {
        let s = await center.notificationSettings().authorizationStatus
        if s != authorization { authorization = s }
    }

    func requestAuthorization() async {
        _ = try? await center.requestAuthorization(options: [.alert, .sound, .badge])
        await refreshAuthorization()
    }

    /// Tipos activados en los ajustes (todos, por defecto).
    nonisolated static func enabledKinds() -> Set<NoticeKind> {
        let d = UserDefaults.standard
        return Set(NoticeKind.allCases.filter { d.object(forKey: key($0)) as? Bool ?? true })
    }

    nonisolated static func key(_ k: NoticeKind) -> String { "notify.\(k.rawValue)" }

    func post(_ specs: [NoticeSpec]) {
        guard authorization == .authorized || authorization == .provisional else { return }
        for spec in specs {
            let content = UNMutableNotificationContent()
            content.title = spec.title
            content.body = spec.body
            content.sound = spec.kind == .recovered ? nil : .default
            content.userInfo = ["kind": spec.kind.rawValue, "task": spec.taskId]
            content.threadIdentifier = spec.taskId
            // «Vuelve a estar al día» sustituye al aviso que lo provocó.
            if spec.kind == .recovered {
                center.removeDeliveredNotifications(withIdentifiers: NoticeKind.allCases.map { "\($0.rawValue)-\(spec.taskId)" })
            }
            center.add(UNNotificationRequest(identifier: spec.identifier, content: content, trigger: nil))
        }
    }

    // Se muestran también con la app en primer plano.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .list, .sound])
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let info = response.notification.request.content.userInfo
        let kind = NoticeKind(rawValue: info["kind"] as? String ?? "") ?? .error
        let task = info["task"] as? String ?? ""
        Task { @MainActor in
            self.onOpen?(kind, task)
            completionHandler()
        }
    }
}
