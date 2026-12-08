// Editar una sincronización (nombre, etiquetas, protección, exclusiones) o retirarla.

import HomeSyncKit
import SwiftUI

struct EditTaskView: View {
    @EnvironmentObject var model: AppModel
    @Environment(\.dismiss) private var dismiss
    let taskID: String

    @State private var loaded = false
    @State private var name = ""
    @State private var labelA = ""
    @State private var labelB = ""
    @State private var policy = "versions"
    @State private var retention = 30
    @State private var exclusions = ""
    @State private var mode = "two-way"
    @State private var confirmRemove = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Editar sincronización").font(Typo.title)
            Form {
                TextField("Nombre", text: $name)
                TextField("Nombre del lado A", text: $labelA)
                TextField("Nombre del lado B", text: $labelB)
                Picker("Eliminaciones", selection: $policy) {
                    Text("Guardar en versiones").tag("versions")
                    if mode == "one-way" {
                        Text("No eliminar en el destino").tag("keep")
                    }
                    Text("Eliminar definitivamente").tag("permanent")
                }
                if policy == "versions" {
                    Stepper("Guardar versiones \(retention) días", value: $retention, in: 1...365)
                }
                VStack(alignment: .leading, spacing: 4) {
                    Text("Exclusiones (una por línea)")
                    TextEditor(text: $exclusions)
                        .font(.body.monospaced())
                        .frame(height: 120)
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.gray.opacity(0.35)))
                }
            }
            Text("Las carpetas y la dirección no se cambian aquí: para eso crea una sincronización nueva.")
                .font(Typo.caption)
                .foregroundStyle(Theme.secondaryText)
            HStack {
                Button("Retirar esta sincronización…", role: .destructive) { confirmRemove = true }
                Spacer()
                Button("Cancelar", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Guardar") { save() }
                    .liquidButton(prominent: true)
                    .keyboardShortcut(.defaultAction)
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(24)
        .frame(width: 560)
        .skyScreen()
        .onAppear(perform: load)
        .confirmationDialog("¿Retirar esta sincronización?", isPresented: $confirmRemove) {
            Button("Retirar", role: .destructive) { remove() }
        } message: {
            Text("Deja de sincronizarse. No se borra ningún archivo en ninguno de los dos lados, ni las versiones guardadas.")
        }
    }

    private func load() {
        guard !loaded, let c = model.configs[taskID] else { return }
        loaded = true
        name = c.name
        labelA = c.labelA
        labelB = c.labelB
        policy = c.deletePolicy
        retention = c.retentionDays
        exclusions = c.exclusions.joined(separator: "\n")
        mode = c.mode
    }

    private func save() {
        let list = exclusions.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        let params: [String: Any] = [
            "task": taskID,
            "name": name.trimmingCharacters(in: .whitespaces),
            "label_a": labelA,
            "label_b": labelB,
            "delete_policy": policy,
            "retention_days": retention,
            "exclusions": list,
        ]
        Task {
            if await model.perform("task.update", params) { dismiss() }
        }
    }

    private func remove() {
        Task {
            if await model.perform("task.remove", ["task": taskID]) {
                model.selection = .home
                dismiss()
            }
        }
    }
}
