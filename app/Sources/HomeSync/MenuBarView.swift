// Menú de la barra de menús.

import AppKit
import HomeSyncKit
import SwiftUI

struct MenuBarView: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject var services: ServiceController
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 10) {
                Image(systemName: model.overallSymbol)
                    .font(.title2)
                    .foregroundStyle(model.overallColor)
                VStack(alignment: .leading, spacing: 2) {
                    Text(model.overallTitle).font(.headline)
                    Text(model.overallSubtitle)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(3)
                }
            }
            .padding(.bottom, 8)
            Divider()
            ForEach(model.tasks) { t in
                row {
                    open(.task(t.id))
                } label: {
                    StateDot(task: t)
                    Text(t.name)
                    Spacer()
                    Text(StateStyle(t).text).foregroundStyle(.secondary)
                }
            }
            if !model.conflicts.isEmpty {
                row {
                    open(.conflicts)
                } label: {
                    Image(systemName: "exclamationmark.2").foregroundStyle(.red)
                    Text(model.conflicts.count == 1 ? "Revisar 1 conflicto" : "Revisar \(model.conflicts.count) conflictos")
                        .foregroundStyle(.red)
                }
            }
            Divider().padding(.vertical, 4)
            row { Task { await model.runAll() } } label: { Text("Sincronizar todo ahora") }
            row { Task { await model.setAllPaused(!model.allPaused) } } label: {
                Text(model.allPaused ? "Reanudar todo" : "Pausar todo")
            }
            row { open(.home) } label: { Text("Abrir HomeSync…") }
            row { open(.settings) } label: { Text("Ajustes…") }
            Divider().padding(.vertical, 4)
            row { NSApp.terminate(nil) } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Salir de HomeSync")
                    Text(services.backgroundActive ? "La sincronización sigue en segundo plano" : "La sincronización se detiene")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .padding(12)
        .frame(width: 320)
        
        .onAppear { model.openWindowAction = openWindow }
    }

    private func row<Content: View>(action: @escaping () -> Void, @ViewBuilder label: () -> Content) -> some View {
        Button(action: action) {
            HStack(spacing: 8) { label() }
                .padding(.vertical, 5)
                .padding(.horizontal, 6)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func open(_ item: SidebarItem) {
        model.openWindowAction = openWindow
        model.showMainWindow(item)
    }
}
