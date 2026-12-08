// Comportamiento de app de barra de menús: icono en el Dock solo con una
// ventana abierta, y sin ventana cuando macOS la abre al iniciar sesión.

import AppKit

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        let center = NotificationCenter.default
        center.addObserver(forName: NSWindow.didBecomeKeyNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { Self.updateActivationPolicy() }
        }
        center.addObserver(forName: NSWindow.willCloseNotification, object: nil, queue: .main) { _ in
            // La ventana aún está visible durante este aviso: se mira justo después.
            DispatchQueue.main.async {
                MainActor.assumeIsolated { Self.updateActivationPolicy() }
            }
        }
        if Self.launchedAtLogin() {
            // Al iniciar sesión solo hace falta el icono de la barra de menús.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) {
                MainActor.assumeIsolated {
                    for w in NSApp.windows where Self.isDocumentWindow(w) { w.close() }
                    Self.updateActivationPolicy()
                }
            }
        } else {
            NSApp.setActivationPolicy(.regular)
            NSApp.activate(ignoringOtherApps: true)
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    /// Al volver a abrir la app desde el Finder o el Dock sin ventanas, se muestra la principal.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            MainActor.assumeIsolated { AppModel.shared?.showMainWindow(.home) }
        }
        return true
    }

    @MainActor
    static func isDocumentWindow(_ w: NSWindow) -> Bool {
        w.styleMask.contains(.titled) && !(w is NSPanel)
    }

    @MainActor
    static func updateActivationPolicy() {
        let visible = NSApp.windows.contains { $0.isVisible && isDocumentWindow($0) }
        let wanted: NSApplication.ActivationPolicy = visible ? .regular : .accessory
        if NSApp.activationPolicy() != wanted {
            NSApp.setActivationPolicy(wanted)
        }
    }

    private static func launchedAtLogin() -> Bool {
        guard let event = NSAppleEventManager.shared().currentAppleEvent,
              event.eventID == AEEventID(kAEOpenApplication) else { return false }
        return event.paramDescriptor(forKeyword: AEKeyword(keyAEPropData))?.enumCodeValue == OSType(keyAELaunchedAsLogInItem)
    }
}
