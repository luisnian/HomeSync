// Centro de conflictos: comparar las dos versiones y elegir.
//
// Sin List anidada: dentro del panel de detalle de NavigationSplitView una
// segunda List con selección dejaba la ventana en blanco (macOS 27). Los datos
// de archivo se leen fuera del hilo principal.

import AppKit
import HomeSyncKit
import SwiftUI

struct ConflictsView: View {
    @EnvironmentObject var model: AppModel
    @State private var selectedID: Int?

    private var selected: ConflictItem? {
        model.conflicts.first { $0.id == selectedID } ?? model.conflicts.first
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text("Conflictos").font(Typo.largeTitle).foregroundStyle(Theme.titleText)
                Text("Un archivo cambió en los dos lados antes de sincronizar. No se ha perdido nada: las dos versiones están en ambos lados. Elige con cuál te quedas.")
                    .foregroundStyle(Theme.secondaryText)
                if model.conflicts.isEmpty {
                    Label("No hay conflictos abiertos.", systemImage: "checkmark.circle")
                        .foregroundStyle(Theme.secondaryText)
                        .padding(.top, 40)
                        .frame(maxWidth: .infinity)
                } else {
                    HStack(alignment: .top, spacing: 20) {
                        VStack(alignment: .leading, spacing: 4) {
                            ForEach(model.conflicts) { c in
                                conflictRow(c, isSelected: c.id == selected?.id)
                            }
                        }
                        .frame(width: 260, alignment: .topLeading)
                        if let c = selected {
                            ConflictDetail(conflict: c)
                                .id(c.id)
                        }
                    }
                }
            }
            .padding(28)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func conflictRow(_ c: ConflictItem, isSelected: Bool) -> some View {
        Button {
            selectedID = c.id
        } label: {
            VStack(alignment: .leading, spacing: 2) {
                Text(c.path).lineLimit(2)
                Text("\(c.task) · \(HSFormat.date(c.detectedAt))")
                    .font(Typo.caption)
                    .foregroundStyle(Theme.secondaryText)
            }
            .padding(8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: 8)
                    .fill(isSelected ? Color.white.opacity(0.10) : Color.clear)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

struct ConflictDetail: View {
    @EnvironmentObject var model: AppModel
    let conflict: ConflictItem
    @State private var busy = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(alignment: .top, spacing: 16) {
                VersionCard(
                    title: "Versión de \(conflict.loserLabel)",
                    note: "Copia de conflicto",
                    path: conflict.copyA,
                    highlighted: false
                )
                VersionCard(
                    title: "Versión de \(conflict.winnerLabel)",
                    note: "Más reciente · conserva el nombre",
                    path: conflict.pathA,
                    highlighted: true
                )
            }
            HStack(spacing: 8) {
                Button("Quedarme con la de \(conflict.winnerLabel)") { resolve("original") }
                    .liquidButton(prominent: true)
                Button("Quedarme con la de \(conflict.loserLabel)") { resolve("copy") }
                Button("Conservar las dos") { resolve("both") }
                if !model.isRemote {
                    Button("Mostrar en el Finder") { showInFinder([conflict.pathA, conflict.copyA]) }
                        .buttonStyle(.link)
                }
            }
            .disabled(busy)
            Text("La versión que descartes no se borra: pasa a versiones.")
                .foregroundStyle(Theme.secondaryText)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func resolve(_ keep: String) {
        busy = true
        Task {
            let params: [String: Any] = ["task": conflict.task, "id": conflict.id, "keep": keep]
            await model.perform("conflict.resolve", params)
            busy = false
        }
    }
}

struct VersionCard: View {
    let title: String
    let note: String
    let path: String
    let highlighted: Bool

    @State private var modified: Date?
    @State private var size: Int?
    @State private var icon: NSImage?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(title).font(Typo.headline)
                Spacer()
                Text(note)
                    .font(Typo.label)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(.white.opacity(highlighted ? 0.6 : 0.3), lineWidth: 1))
            }
            HStack {
                Spacer()
                if let icon {
                    Image(nsImage: icon)
                        .resizable()
                        .frame(width: 96, height: 96)
                        .accessibilityHidden(true)
                } else {
                    Color.clear.frame(width: 96, height: 96)
                }
                Spacer()
            }
            Text("Modificado: \(HSFormat.date(modified))").foregroundStyle(Theme.secondaryText)
            Text("Tamaño: \(size.map { HSFormat.bytes($0) } ?? "—")").foregroundStyle(Theme.secondaryText)
            Text((path as NSString).lastPathComponent)
                .foregroundStyle(Theme.secondaryText)
                .lineLimit(2)
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .glassCard(radius: Theme.rowRadius, tint: highlighted ? .white : nil)
        .task(id: path) { await load() }
    }

    private func load() async {
        let p = path
        let info: (Date?, Int?) = await Task.detached {
            let a = (try? FileManager.default.attributesOfItem(atPath: p)) ?? [:]
            return (a[.modificationDate] as? Date, (a[.size] as? NSNumber)?.intValue)
        }.value
        modified = info.0
        size = info.1
        icon = NSWorkspace.shared.icon(forFile: p)
    }
}
