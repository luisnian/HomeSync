// Asistente de 7 pasos para crear una sincronización. La tarea se crea en
// pausa al llegar a la simulación y solo se activa si el usuario lo pide.

import AppKit
import HomeSyncKit
import SwiftUI

struct WizardView: View {
    @EnvironmentObject var model: AppModel
    @Environment(\.dismiss) private var dismiss

    @State private var step = 1
    @State private var name = ""
    @State private var folderA: URL?
    @State private var folderB: URL?
    @State private var labelA = ""
    @State private var labelB = ""
    @State private var twoWay = true
    @State private var policy = "versions"
    @State private var retention = 30
    @State private var extraExclusions = ""
    @State private var createdID: String?
    @State private var plan: PlanResponse?
    @State private var working = false
    @State private var error: String?
    @State private var cancelled = false
    @State private var pickingA = false
    @State private var pickingB = false
    /// Copia coherente (para copias de seguridad, p. ej. de Time Machine).
    @State private var coherent = false

    private let titles = ["Nombre", "Origen", "Destino", "Dirección", "Protección", "Revisar simulación", "Activar"]

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                ForEach(1...7, id: \.self) { i in
                    HStack(spacing: 10) {
                        Image(systemName: i < step ? "checkmark.circle.fill" : (i == step ? "\(i).circle.fill" : "\(i).circle"))
                            .foregroundStyle(i < step ? Theme.ok : (i == step ? Color.white : Theme.tertiaryText))
                        Text(titles[i - 1]).fontWeight(i == step ? .semibold : .regular)
                    }
                    .padding(.vertical, 6)
                }
                Spacer()
            }
            .padding(20)
            .frame(width: 220, alignment: .leading)
            .background(.ultraThinMaterial)

            VStack(alignment: .leading, spacing: 16) {
                content
                    .disabled(working)
                Spacer(minLength: 0)
                if let error {
                    Text(error).foregroundStyle(.red)
                }
                footer
            }
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(width: 860, height: 600)
        .skyScreen()
        .sheet(isPresented: $pickingA) {
            RemoteFolderPicker(forDestination: false) { path in
                folderA = URL(fileURLWithPath: path)
                labelA = defaultLabel(for: folderA!)
            }
            .environmentObject(model)
        }
        .sheet(isPresented: $pickingB) {
            RemoteFolderPicker(forDestination: true) { path in
                folderB = URL(fileURLWithPath: path)
                labelB = defaultLabel(for: folderB!)
            }
            .environmentObject(model)
        }
    }

    // MARK: Pasos

    @ViewBuilder
    private var content: some View {
        switch step {
        case 1:
            Text("¿Cómo se llama esta sincronización?").font(Typo.title)
            TextField("Por ejemplo, Fotos", text: $name)
                .textFieldStyle(.roundedBorder)
                .frame(maxWidth: 360)
        case 2:
            folderStep(
                title: "Carpeta de origen",
                help: model.isRemote ? "Una carpeta o disco de \(model.deviceName)." : "La carpeta principal, normalmente en este Mac.",
                url: $folderA,
                label: $labelA,
                destination: false
            )
        case 3:
            folderStep(
                title: "Carpeta de destino",
                help: model.isRemote
                    ? "Una carpeta de \(model.deviceName). Los discos con candado están protegidos y no pueden ser destino."
                    : "Por ejemplo, una carpeta del NAS. Monta antes el volumen en el Finder.",
                url: $folderB,
                label: $labelB,
                destination: true
            )
        case 4:
            Text("¿En qué dirección?").font(Typo.title)
            Picker("Dirección", selection: $twoWay) {
                Text("En ambos sentidos: los cambios de cualquiera de los dos lados llegan al otro").tag(true)
                Text("Solo de \(labelA) a \(labelB): \(labelA) nunca se modifica").tag(false)
            }
            .pickerStyle(.radioGroup)
            .labelsHidden()
        case 5:
            Text("Protección").font(Typo.title)
            Picker("Cuando se elimina un archivo", selection: $policy) {
                Text("Guardarlo en versiones (recomendado)").tag("versions")
                if !twoWay {
                    Text("No eliminarlo en \(labelB)").tag("keep")
                }
                Text("Eliminarlo definitivamente").tag("permanent")
            }
            .frame(maxWidth: 520)
            if policy == "versions" {
                Stepper("Guardar versiones durante \(retention) días", value: $retention, in: 1...365)
            }
            if !twoWay {
                Toggle(isOn: $coherent) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Copia coherente (copias de seguridad, Time Machine)")
                        Text("Solo copia cuando \(labelA) lleva 15 minutos sin cambios y repite si cambia mientras copia. Admite más eliminaciones por ciclo, porque Time Machine borra mucho al limpiar, y las hace definitivas: guardar versiones de una copia de seguridad ocuparía demasiado.")
                            .font(Typo.caption)
                            .foregroundStyle(Theme.secondaryText)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .toggleStyle(.switch)
                .frame(maxWidth: 520, alignment: .leading)
                .onChange(of: coherent) { _, on in
                    if on { policy = "permanent" }
                }
            }
            TextField("Excluir además (separados por comas, p. ej. *.psb, Cache)", text: $extraExclusions)
                .textFieldStyle(.roundedBorder)
                .frame(maxWidth: 520)
            Text("Ya se excluyen siempre .DS_Store, temporales y los archivos auxiliares de Lightroom.")
                .foregroundStyle(Theme.secondaryText)
        case 6:
            review
        default:
            Label("Sincronización activada", systemImage: "checkmark.circle.fill")
                .font(Typo.title)
                .foregroundStyle(.green)
            Text("«\(name)» ya está en marcha. Puedes seguir su progreso en Inicio.")
        }
    }

    private func folderStep(title: String, help: String, url: Binding<URL?>, label: Binding<String>, destination: Bool) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(title).font(Typo.title)
            Text(help).foregroundStyle(Theme.secondaryText)
            HStack {
                Button("Elegir carpeta…") {
                    if model.isRemote {
                        if destination { pickingB = true } else { pickingA = true }
                    } else if let picked = pickFolder() {
                        url.wrappedValue = picked
                        label.wrappedValue = defaultLabel(for: picked)
                    }
                }
                Text(url.wrappedValue?.path ?? "Ninguna carpeta elegida")
                    .foregroundStyle(url.wrappedValue == nil ? Color.secondary : Color.primary)
                    .lineLimit(2)
            }
            if url.wrappedValue != nil {
                TextField("Nombre de este lado", text: label)
                    .textFieldStyle(.roundedBorder)
                    .frame(maxWidth: 300)
                Text("Es el nombre que verás en la app, por ejemplo «MacBook» o «NAS».")
                    .font(Typo.caption)
                    .foregroundStyle(Theme.secondaryText)
            }
        }
    }

    @ViewBuilder
    private var review: some View {
        Text("Esto es lo que haría la primera sincronización").font(Typo.title)
        Text("Es una simulación: todavía no se ha copiado ni cambiado nada.").foregroundStyle(Theme.secondaryText)
        if let p = plan {
            let toB = p.actions.filter { $0.kind == "copy" && $0.to == "B" }
            let toA = p.actions.filter { $0.kind == "copy" && $0.to == "A" }
            let deletes = p.actions.filter { $0.kind == "delete" }
            let conflicts = p.actions.filter { $0.kind == "conflict" }
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 140), spacing: 10)], spacing: 10) {
                StatBox(title: "Copiar a \(labelB)", value: "\(HSFormat.number(toB.count)) · \(HSFormat.bytes(toB.compactMap(\.size).reduce(0, +)))")
                if twoWay {
                    StatBox(title: "Copiar a \(labelA)", value: "\(HSFormat.number(toA.count)) · \(HSFormat.bytes(toA.compactMap(\.size).reduce(0, +)))")
                }
                StatBox(title: "Ya iguales", value: HSFormat.number(p.alreadyEqual))
                StatBox(title: "Eliminaciones", value: HSFormat.number(deletes.count))
            }
            if !conflicts.isEmpty {
                Label("\(conflicts.count) archivos tienen versiones distintas en los dos lados. Se conservarán ambas y podrás elegir después.", systemImage: "exclamationmark.triangle")
                    .foregroundStyle(Theme.warn)
            }
            if !p.blocked.isEmpty {
                Label("\(p.blocked.count) rutas no se tocarán hasta que las revises (en uso, ilegibles o con nombres que chocan).", systemImage: "hand.raised")
                    .foregroundStyle(Theme.warn)
            }
            List(Array(p.actions.prefix(200).enumerated()), id: \.offset) { pair in
                HStack {
                    Text(pair.element.action).foregroundStyle(Theme.secondaryText).frame(width: 220, alignment: .leading)
                    Text(pair.element.path).lineLimit(1)
                }
            }
            .scrollContentBackground(.hidden)
            .glassCard(radius: Theme.rowRadius)
            .frame(minHeight: 120)
            if p.actions.count > 200 {
                Text("y \(HSFormat.number(p.actions.count - 200)) acciones más").foregroundStyle(Theme.secondaryText)
            }
        } else {
            ProgressView("Simulando…")
        }
    }

    // MARK: Botones

    private var footer: some View {
        HStack {
            Button("Cancelar", role: .cancel) { cancel() }
                .keyboardShortcut(.cancelAction)
            Spacer()
            if step > 1 && step < 7 {
                Button("Atrás") { back() }
                    .disabled(working)
            }
            switch step {
            case 6:
                Button("Guardar en pausa") { dismiss() }
                    .disabled(working)
                Button("Activar sincronización") { activate() }
                    .liquidButton(prominent: true)
                    .disabled(plan == nil || working)
            case 7:
                Button("Cerrar") { dismiss() }
                    .liquidButton(prominent: true)
                    .keyboardShortcut(.defaultAction)
            default:
                Button("Siguiente") { next() }
                    .liquidButton(prominent: true)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canAdvance || working)
            }
        }
    }

    private var canAdvance: Bool {
        switch step {
        case 1: return !name.trimmingCharacters(in: .whitespaces).isEmpty
        case 2: return folderA != nil && !labelA.isEmpty
        case 3: return folderB != nil && !labelB.isEmpty
        default: return true
        }
    }

    private func next() {
        error = nil
        if step == 5 {
            createAndSimulate()
        } else {
            step += 1
        }
    }

    private func back() {
        error = nil
        if step == 6 {
            // Volver atrás deshace la tarea creada en pausa.
            removeCreated()
            plan = nil
        }
        step -= 1
    }

    /// Cancelar funciona también durante la simulación: la tarea creada en
    /// pausa se retira (el servicio termina de simular por su cuenta, sin tocar nada).
    private func cancel() {
        cancelled = true
        removeCreated()
        dismiss()
    }

    private func removeCreated() {
        if let id = createdID {
            createdID = nil
            Task { await model.perform("task.remove", ["task": id]) }
        }
    }

    private func createAndSimulate() {
        guard let a = folderA, let b = folderB else { return }
        working = true
        let extras = extraExclusions.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        if policy == "keep" && twoWay { policy = "versions" }
        var params: [String: Any] = [
            "name": name.trimmingCharacters(in: .whitespaces),
            "mode": twoWay ? "two-way" : "one-way",
            "a": a.path,
            "b": b.path,
            "label_a": labelA,
            "label_b": labelB,
            "delete_policy": policy,
            "retention_days": retention,
            "exclusions": extras,
        ]
        if coherent && !twoWay {
            params["quiet_secs"] = 900
            params["guard_percent"] = 50
            params["guard_max"] = 20000
        }
        Task {
            defer { working = false }
            do {
                let created = try await model.client.call("task.create", params, as: TaskConfigDTO.self)
                if cancelled {
                    await model.perform("task.remove", ["task": created.id])
                    return
                }
                createdID = created.id
                step = 6
                plan = try await model.client.call("task.plan", ["task": created.id], as: PlanResponse.self, timeout: 1800)
                await model.refresh()
            } catch {
                self.error = error.localizedDescription
            }
        }
    }

    private func activate() {
        guard let id = createdID else { return }
        working = true
        Task {
            defer { working = false }
            if await model.perform("task.resume", ["task": id]) {
                createdID = nil
                model.selection = .task(id)
                step = 7
            }
        }
    }

    // MARK: Utilidades

    private func pickFolder() -> URL? {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        panel.prompt = "Elegir"
        return panel.runModal() == .OK ? panel.url : nil
    }

    private func defaultLabel(for url: URL) -> String {
        let parts = url.standardizedFileURL.pathComponents
        if parts.count > 2 && parts[1] == "Volumes" {
            return parts[2]
        }
        if model.isRemote { return model.deviceName }
        return Host.current().localizedName ?? "Este Mac"
    }
}
