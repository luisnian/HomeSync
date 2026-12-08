// Punto de entrada: ventana principal y menú en la barra de menús.

import AppKit
import SwiftUI

@main
struct HomeSyncApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var model = AppModel()

    var body: some Scene {
        Window("HomeSync", id: "main") {
            ContentView()
                .environmentObject(model)
                .environmentObject(model.services)
                .environmentObject(model.notifier)
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 1180, height: 780)

        MenuBarExtra {
            MenuBarView()
                .environmentObject(model)
                .environmentObject(model.services)
        } label: {
            Image(systemName: model.overallSymbol)
        }
        .menuBarExtraStyle(.window)
    }
}
