// Pantalla de inicio: estado general, sincronizaciones y actividad reciente.

import HomeSyncKit
import SwiftUI

struct HomeView: View {
    @EnvironmentObject var model: AppModel
    @Binding var showWizard: Bool

    private var totalFiles: Int { model.tasks.reduce(0) { $0 + $1.files } }
    private var lastSync: String? {
        model.tasks.compactMap(\.lastCycleAt).max()
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                topBar
                // Titular en gris apagado y fecha en letra fina, como «Glass Morphism / mockup.».
                HStack(alignment: .center, spacing: 18) {
                    GlassRing(
                        value: model.tasks.isEmpty ? 0 : Double(model.tasks.filter { $0.state == "al-dia" }.count) / Double(model.tasks.count),
                        label: "\(model.tasks.filter { $0.state == "al-dia" }.count)/\(model.tasks.count)",
                        size: 54,
                        color: model.overallColor
                    )
                    VStack(alignment: .leading, spacing: 4) {
                        Text(model.overallTitle)
                            .font(Typo.largeTitle)
                            .foregroundStyle(Theme.titleText)
                        Text(model.overallSubtitle)
                            .font(Typo.callout)
                            .foregroundStyle(Theme.secondaryText)
                            .lineLimit(2)
                    }
                }
                .padding(.top, 34)
                HStack(spacing: 10) {
                    OutlineTag(model.tasks.count == 1 ? "1 tarea" : "\(model.tasks.count) tareas")
                    OutlineTag("\(HSFormat.number(totalFiles)) archivos")
                    if !model.conflicts.isEmpty {
                        OutlineTag(model.conflicts.count == 1 ? "1 conflicto" : "\(model.conflicts.count) conflictos")
                    }
                }
                .padding(.top, 20)
                (Text("Última sincronización  ").foregroundColor(Theme.tertiaryText)
                    + Text(lastSync.map { HSFormat.date($0) } ?? "todavía ninguna").foregroundColor(Theme.secondaryText))
                    .font(Typo.caption)
                    .padding(.top, 10)

                HStack(alignment: .top, spacing: 56) {
                    tasksColumn
                    activityColumn
                }
                .padding(.top, 44)
            }
            .padding(.horizontal, 44)
            .padding(.top, 22)
            .padding(.bottom, 40)
        }
    }

    private var topBar: some View {
        HStack {
            Text(Date.now.formatted(.dateTime.weekday(.wide).day().month(.wide).locale(Locale(identifier: "es_ES"))).capitalized)
                .font(Typo.callout)
                .foregroundStyle(Theme.secondaryText)
            Spacer()
            Button {
                Task { await model.runAll() }
            } label: {
                Label("Sincronizar todo", systemImage: "arrow.triangle.2.circlepath")
            }
            .disabled(model.tasks.isEmpty || model.allPaused)
            Button {
                showWizard = true
            } label: {
                Label("Nueva sincronización", systemImage: "plus")
            }
            .liquidButton(prominent: true)
        }
    }

    private var tasksColumn: some View {
        VStack(alignment: .leading, spacing: 0) {
            SectionTitle("Sincronizaciones").padding(.bottom, 8)
            if model.tasks.isEmpty {
                Text("Aún no hay ninguna. Eliges dos carpetas, revisas una simulación y la activas.")
                    .font(Typo.callout)
                    .foregroundStyle(Theme.secondaryText)
                    .hairlineRow()
            }
            ForEach(model.tasks) { t in
                TaskRow(task: t)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var activityColumn: some View {
        VStack(alignment: .leading, spacing: 0) {
            SectionTitle("Actividad reciente").padding(.bottom, 8)
            if model.recent.isEmpty {
                Text("Sin actividad todavía.")
                    .font(Typo.callout)
                    .foregroundStyle(Theme.secondaryText)
                    .hairlineRow()
            }
            ForEach(model.recent.prefix(6)) { row in
                VStack(alignment: .leading, spacing: 3) {
                    Text(activityText(row.item))
                        .font(Typo.callout)
                        .foregroundStyle(row.item.level == "error" ? Theme.bad : Theme.primaryText.opacity(0.85))
                        .lineLimit(2)
                    Text("\(HSFormat.date(row.item.ts)) · \(row.taskName)")
                        .font(Typo.caption)
                        .foregroundStyle(Theme.tertiaryText)
                }
                .hairlineRow()
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

func activityText(_ h: HistoryItem) -> String {
    if let p = h.path { return "\(p): \(h.message)" }
    return h.message
}

/// Fila de una sincronización: nombre, ruta y estado, sin caja.
struct TaskRow: View {
    @EnvironmentObject var model: AppModel
    let task: TaskStatus

    var body: some View {
        Button {
            model.selection = .task(task.id)
        } label: {
            HStack(spacing: 14) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(task.name)
                        .font(Typo.body.weight(.medium))
                        .foregroundStyle(.white)
                    Text(routeText(task))
                        .font(Typo.caption)
                        .foregroundStyle(Theme.secondaryText)
                        .lineLimit(1)
                }
                Spacer()
                if let f = task.fraction {
                    GlassRing(value: f, label: "\(Int(f * 100))", size: 34, color: Theme.busy)
                } else {
                    StateChip(task: task)
                }
            }
            .hairlineRow()
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}
