// Detalle de una sincronización.

import AppKit
import HomeSyncKit
import SwiftUI

struct TaskDetailView: View {
    @EnvironmentObject var model: AppModel
    let task: TaskStatus

    @State private var tab = 0
    @State private var history: [HistoryItem] = []
    @State private var versions: [VersionItem] = []
    @State private var showEdit = false
    @State private var toRestore: VersionItem?
    @State private var guardPlan: PlanResponse?
    @State private var confirmGuard = false

    private var config: TaskConfigDTO? { model.configs[task.id] }

    /// Nota según la política de eliminaciones de la tarea.
    private var policyNote: String {
        switch config?.deletePolicy {
        case "permanent":
            return "Las eliminaciones son definitivas: no se guardan versiones de lo eliminado o sustituido."
        case "keep":
            return "Lo que se elimine en \(task.labelA) se conserva en \(task.labelB)."
        default:
            return "Una sincronización no es una copia de seguridad: lo eliminado o sustituido se guarda en versiones durante \(config?.retentionDays ?? 30) días."
        }
    }
    private var taskConflicts: [ConflictItem] { model.conflicts.filter { $0.task == task.name } }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                header
                if let deletes = task.guardDeletes {
                    guardSection(deletes: deletes, total: task.guardTotal ?? 0)
                } else if let m = task.message, task.state != "al-dia" {
                    HStack(alignment: .firstTextBaseline) {
                        Text(m).foregroundStyle(Theme.secondaryText)
                        if m.contains("permiso") {
                            Button("Abrir Privacidad y seguridad") { openPrivacySettings() }
                        }
                    }
                }
                folders
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 170), spacing: 12)], spacing: 12) {
                    StatBox(title: "Archivos", value: HSFormat.number(task.files))
                    StatBox(title: "Pendientes", value: HSFormat.number(task.pending))
                    StatBox(title: "Última sincronización", value: HSFormat.date(task.lastCycleAt))
                    StatBox(title: "Eliminaciones", value: policyText(config?.deletePolicy, config?.retentionDays))
                }
                if !task.blocked.isEmpty {
                    blockedSection
                }
                PillSegmented(selection: $tab, items: [
                    (0, "Actividad"),
                    (1, "Conflictos (\(taskConflicts.count))"),
                    (2, "Versiones"),
                ])
                Group {
                    switch tab {
                    case 0: activity
                    case 1: conflictsList
                    default: versionsList
                    }
                }
                .padding(18)
                .frame(maxWidth: .infinity, alignment: .leading)
                .glassCard(radius: Theme.rowRadius)
                Text(policyNote)
                    .font(Typo.callout)
                    .foregroundStyle(Theme.secondaryText)
            }
            .padding(28)
        }
        .task(id: task.id) { await load() }
        .onChange(of: task.lastCycleAt) { _, _ in
            Task { await load() }
        }
        .sheet(isPresented: $showEdit) {
            EditTaskView(taskID: task.id)
                .environmentObject(model)
        }
        .confirmationDialog(
            "¿Restaurar esta versión?",
            isPresented: Binding(get: { toRestore != nil }, set: { if !$0 { toRestore = nil } }),
            presenting: toRestore
        ) { v in
            Button("Restaurar") {
                Task {
                    await model.perform("version.restore", ["task": task.id, "id": v.id])
                    await load()
                }
            }
        } message: { v in
            Text("«\(v.original)» volverá a su sitio. Si ahora hay otro archivo con ese nombre, pasará a versiones; no se pierde nada.")
        }
    }

    private var header: some View {
        HStack(spacing: 12) {
            Text(task.name).font(Typo.largeTitle).foregroundStyle(Theme.titleText)
            StateChip(task: task)
            Spacer()
            Button(task.paused ? "Reanudar" : "Pausar") {
                Task { await model.perform(task.paused ? "task.resume" : "task.pause", ["task": task.id]) }
            }
            Button("Editar") { showEdit = true }
            Button("Sincronizar ahora") {
                Task { await model.perform("task.runNow", ["task": task.id]) }
            }
            .liquidButton(prominent: true)
            .disabled(task.paused)
        }
    }

    private var folders: some View {
        HStack(spacing: 16) {
            folderBox(task.labelA, task.rootA)
            Image(systemName: task.isTwoWay ? "arrow.left.arrow.right" : "arrow.right")
                .font(Typo.title)
                .accessibilityLabel(task.isTwoWay ? "En ambos sentidos" : "Solo en un sentido")
            folderBox(task.labelB, task.rootB)
        }
        .padding(18)
        .glassCard(radius: Theme.rowRadius)
    }

    private func folderBox(_ label: String, _ path: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label).font(Typo.headline)
            Text(path).foregroundStyle(Theme.secondaryText).textSelection(.enabled).lineLimit(2)
            if !model.isRemote {
                Button("Mostrar en el Finder") { showInFinder([path]) }
                    .buttonStyle(.link)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func guardSection(deletes: Int, total: Int) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Borrado retenido", systemImage: "hand.raised.fill")
                .font(Typo.headline)
                .foregroundStyle(Theme.warn)
            Text("Esta sincronización eliminaría \(HSFormat.number(deletes)) de \(HSFormat.number(total)) archivos. HomeSync no ha borrado nada y espera tu decisión.")
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 8) {
                Button("Ver qué se eliminaría") {
                    Task {
                        guardPlan = try? await model.client.call("task.plan", ["task": task.id], as: PlanResponse.self, timeout: 1800)
                    }
                }
                Button(task.isTwoWay ? "Descartar y recuperar" : "Descartar y conservarlos en \(task.labelB)") {
                    Task { await model.perform("guard.discard", ["task": task.id]) }
                }
                Button("Confirmar el borrado…", role: .destructive) { confirmGuard = true }
            }
            Text(task.isTwoWay
                 ? "Descartar vuelve a copiar lo borrado al lado donde se borró. Confirmar lo elimina en el otro lado; lo eliminado se guarda en versiones si así está configurado."
                 : "Descartar deja esos archivos en \(task.labelB) y HomeSync deja de seguirlos. Confirmar los elimina en \(task.labelB); se guardan en versiones si así está configurado.")
                .font(Typo.callout)
                .foregroundStyle(Theme.secondaryText)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .glassCard(radius: Theme.rowRadius)
        .confirmationDialog("¿Eliminar \(HSFormat.number(deletes)) archivos?", isPresented: $confirmGuard) {
            Button("Eliminar", role: .destructive) {
                Task { await model.perform("guard.confirm", ["task": task.id]) }
            }
        } message: {
            Text("Si mientras tanto hay más eliminaciones, HomeSync volverá a retenerlas.")
        }
        .sheet(isPresented: Binding(get: { guardPlan != nil }, set: { if !$0 { guardPlan = nil } })) {
            GuardPlanSheet(plan: guardPlan, task: task)
        }
    }

    private func openPrivacySettings() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders") {
            NSWorkspace.shared.open(url)
        }
    }

    private var blockedSection: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Necesitan atención").font(Typo.headline)
            ForEach(task.blocked, id: \.self) { pair in
                HStack(alignment: .firstTextBaseline) {
                    Text(pair.first ?? "")
                    Text(pair.count > 1 ? pair[1] : "").foregroundStyle(Theme.secondaryText)
                }
            }
        }
        .padding(14)
        .glassCard(radius: Theme.rowRadius)
    }

    private var activity: some View {
        VStack(alignment: .leading, spacing: 0) {
            if history.isEmpty {
                Text("Sin actividad todavía.").foregroundStyle(Theme.secondaryText)
            }
            ForEach(history) { h in
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(HSFormat.date(h.ts)).foregroundStyle(Theme.secondaryText).frame(width: 150, alignment: .leading)
                    Text(activityText(h))
                        .foregroundStyle(h.level == "error" ? Color.red : Color.primary)
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 8)
                Rectangle().fill(Theme.hairline).frame(height: 1)
            }
        }
    }

    private var conflictsList: some View {
        VStack(alignment: .leading, spacing: 8) {
            if taskConflicts.isEmpty {
                Text("No hay conflictos abiertos.").foregroundStyle(Theme.secondaryText)
            }
            ForEach(taskConflicts) { c in
                HStack {
                    Text(c.path)
                    Text(HSFormat.date(c.detectedAt)).foregroundStyle(Theme.secondaryText)
                    Spacer()
                    Button("Revisar") { model.selection = .conflicts }
                }
            }
        }
    }

    private var versionsList: some View {
        VStack(alignment: .leading, spacing: 0) {
            if versions.isEmpty {
                Text("No hay versiones guardadas.").foregroundStyle(Theme.secondaryText)
            }
            ForEach(versions) { v in
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(HSFormat.date(v.createdAt)).foregroundStyle(Theme.secondaryText).frame(width: 150, alignment: .leading)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(v.original)
                        Text("\(v.reason) · en \(v.side == "A" ? task.labelA : task.labelB) · caduca \(HSFormat.date(v.expiresAt))")
                            .font(Typo.caption)
                            .foregroundStyle(Theme.secondaryText)
                    }
                    Spacer()
                    if !model.isRemote {
                        Button("Mostrar") { showInFinder([v.stored]) }
                    }
                    Button("Restaurar") { toRestore = v }
                }
                .padding(.vertical, 8)
                Rectangle().fill(Theme.hairline).frame(height: 1)
            }
        }
    }

    private func load() async {
        history = (try? await model.client.call("history.list", ["task": task.id, "limit": 100], as: [HistoryItem].self)) ?? []
        versions = (try? await model.client.call("version.list", ["task": task.id], as: [VersionItem].self)) ?? []
    }
}

/// Lista de lo que eliminaría un borrado retenido.
struct GuardPlanSheet: View {
    let plan: PlanResponse?
    let task: TaskStatus
    @Environment(\.dismiss) private var dismiss

    private var deletes: [PlanAction] {
        (plan?.actions ?? []).filter { $0.kind == "delete" || $0.kind == "rmdir" }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Se eliminaría").font(Typo.title)
            List(Array(deletes.prefix(1000).enumerated()), id: \.offset) { pair in
                HStack {
                    Text(pair.element.path).lineLimit(1)
                    Spacer()
                    Text("en \(pair.element.to == "A" ? task.labelA : task.labelB)").foregroundStyle(Theme.secondaryText)
                }
            }
            .scrollContentBackground(.hidden)
            .glassCard(radius: Theme.rowRadius)
            .frame(minHeight: 300)
            if deletes.count > 1000 {
                Text("y \(HSFormat.number(deletes.count - 1000)) más").foregroundStyle(Theme.secondaryText)
            }
            HStack {
                Spacer()
                Button("Cerrar") { dismiss() }.keyboardShortcut(.defaultAction)
            }
        }
        .padding(24)
        .frame(width: 620, height: 480)
        .skyScreen()
    }
}
