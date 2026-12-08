// Primer arranque de la app instalada: ofrecer el segundo plano, el inicio de
// sesión y los avisos.

import SwiftUI

struct SetupView: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject var services: ServiceController
    @Environment(\.dismiss) private var dismiss
    @AppStorage("setupDone") private var setupDone = false

    @State private var background = true
    @State private var atLogin = true
    @State private var notices = true
    @State private var working = false

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text("HomeSync en segundo plano").font(Typo.title)
            Text("Para que tus carpetas sigan sincronizadas aunque cierres esta ventana o la app.")
                .foregroundStyle(Theme.secondaryText)
            Toggle(isOn: $background) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Sincronizar en segundo plano")
                    Text("macOS arranca el servicio al iniciar sesión y lo relanza si se detiene. Te pedirá aprobarlo en Ítems de inicio.")
                        .font(Typo.caption).foregroundStyle(Theme.secondaryText)
                }
            }
            Toggle(isOn: $atLogin) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Mostrar HomeSync en la barra de menús al iniciar sesión")
                    Text("Para ver el estado y recibir los avisos. Sin ventana ni icono en el Dock.")
                        .font(Typo.caption).foregroundStyle(Theme.secondaryText)
                }
            }
            Toggle(isOn: $notices) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Avisarme de conflictos, borrados retenidos y problemas")
                    Text("Nada por cada copia normal. Se puede afinar en Ajustes.")
                        .font(Typo.caption).foregroundStyle(Theme.secondaryText)
                }
            }
            if let e = services.lastError {
                Text(e).foregroundStyle(.red)
            }
            HStack {
                Button("Ahora no") {
                    setupDone = true
                    dismiss()
                }
                Spacer()
                Button("Continuar") { apply() }
                    .liquidButton(prominent: true)
                    .keyboardShortcut(.defaultAction)
            }
        }
        .toggleStyle(.switch)
        .padding(24)
        .frame(width: 520)
        .skyScreen()
        .disabled(working)
    }

    private func apply() {
        working = true
        Task {
            if background { services.setBackground(true) }
            if atLogin { services.setOpenAtLogin(true) }
            if notices { await model.notifier.requestAuthorization() }
            model.ensureDaemon()
            working = false
            if services.lastError == nil {
                setupDone = true
                if services.needsApproval { services.openLoginItemsSettings() }
                dismiss()
            }
        }
    }
}
