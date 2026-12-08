// Ventana principal: barra lateral y contenido.

import HomeSyncKit
import SwiftUI

struct ContentView: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject var services: ServiceController
    @Environment(\.openWindow) private var openWindow
    @State private var showWizard = false
    @AppStorage("setupDone") private var setupDone = false

    var body: some View {
        HStack(spacing: 0) {
            sidebar
            Rectangle().fill(Theme.hairline).frame(width: 1).ignoresSafeArea()
            VStack(spacing: 0) {
                if !model.serviceOK {
                    ServiceBanner()
                } else if !model.isRemote && (!services.backgroundActive || !services.isInstalled) {
                    BackgroundBanner()
                }
                detail
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .padding(.top, 30)
        }
        .skyScreen()
        .background(WindowGlass(hideTitlebar: true))
        .sheet(isPresented: $showWizard) {
            WizardView()
                .environmentObject(model)
        }
        .sheet(isPresented: Binding(get: { !setupDone && services.isInstalled }, set: { if !$0 { setupDone = true } })) {
            SetupView()
                .environmentObject(model)
                .environmentObject(services)
        }
        .onAppear { model.openWindowAction = openWindow }
        .alert("No se pudo completar", isPresented: Binding(
            get: { model.lastError != nil },
            set: { if !$0 { model.lastError = nil } }
        )) {
            Button("Aceptar", role: .cancel) {}
        } message: {
            Text(model.lastError ?? "")
        }
        .frame(minWidth: 900, minHeight: 600)
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 0) {
            if !model.devices.isEmpty {
                DevicePicker()
                    .padding(.bottom, 14)
            }
            SidebarRow(item: .home, icon: "house", title: "Inicio")
            SidebarGroup("Sincronizaciones")
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(model.tasks) { t in
                        SidebarRow(item: .task(t.id), dot: StateStyle(t).color, title: t.name)
                    }
                }
            }
            .frame(maxHeight: .infinity)
            SidebarGroup("General")
            SidebarRow(item: .conflicts, icon: "exclamationmark.2", title: "Conflictos", badge: model.conflicts.count)
            SidebarRow(item: .settings, icon: "gearshape", title: "Ajustes")
            Button {
                showWizard = true
            } label: {
                Label("Nueva", systemImage: "plus").frame(maxWidth: .infinity)
            }
            .liquidButton()
            .padding(.top, 18)
        }
        .padding(.horizontal, 14)
        .padding(.top, 52)
        .padding(.bottom, 22)
        .frame(width: 210)
        .frame(maxHeight: .infinity)
    }

    @ViewBuilder
    private var detail: some View {
        switch model.selection ?? .home {
        case .home:
            HomeView(showWizard: $showWizard)
        case .task(let id):
            if let t = model.tasks.first(where: { $0.id == id }) {
                TaskDetailView(task: t)
            } else {
                Text("Esta sincronización ya no existe.")
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        case .conflicts:
            ConflictsView()
        case .settings:
            SettingsView()
        }
    }
}

/// Aviso cuando la sincronización depende de que la app esté abierta.
struct BackgroundBanner: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject var services: ServiceController

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "exclamationmark.triangle").foregroundStyle(Theme.warn)
            if !services.isInstalled {
                Text("Esta copia no está en Aplicaciones: solo sincroniza mientras está abierta. Instálala con «build-app.sh --install».")
            } else if services.agentStatus == .requiresApproval {
                Text("Falta aprobar HomeSync en Ítems de inicio para que sincronice con la app cerrada.")
                Spacer()
                Button("Abrir Ítems de inicio") { services.openLoginItemsSettings() }
            } else {
                Text("Solo se sincroniza mientras la app está abierta.")
                Spacer()
                Button("Activar en segundo plano") {
                    services.setBackground(true)
                    model.ensureDaemon()
                }
            }
            Spacer(minLength: 0)
        }
        .font(Typo.callout)
        .padding(.horizontal, 40)
        .padding(.vertical, 10)
        .background(Color.white.opacity(0.04))
        .overlay(alignment: .bottom) { Rectangle().fill(Theme.hairline).frame(height: 1) }
    }
}

struct ServiceBanner: View {
    @EnvironmentObject var model: AppModel

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "xmark.octagon").foregroundStyle(.red)
            Text(model.serviceMessage ?? "El servicio HomeSync no responde.")
            Spacer()
            Button("Reintentar") {
                model.ensureDaemon()
                Task { await model.refresh() }
            }
        }
        .font(Typo.callout)
        .padding(.horizontal, 40)
        .padding(.vertical, 10)
        .background(Color.white.opacity(0.04))
        .overlay(alignment: .bottom) { Rectangle().fill(Theme.hairline).frame(height: 1) }
    }
}

/// Rótulo de grupo de la barra lateral.
struct SidebarGroup: View {
    let title: String
    init(_ title: String) { self.title = title }

    var body: some View {
        Text(title.uppercased())
            .font(Typo.label)
            .tracking(1.4)
            .foregroundStyle(Theme.tertiaryText)
            .padding(.leading, 10)
            .padding(.top, 22)
            .padding(.bottom, 6)
    }
}

/// Fila de la barra lateral; la seleccionada, en cristal azul.
struct SidebarRow: View {
    @EnvironmentObject var model: AppModel
    let item: SidebarItem
    var icon: String? = nil
    var dot: Color? = nil
    let title: String
    var badge: Int = 0

    var body: some View {
        let on = model.selection == item
        Button {
            withAnimation(.snappy(duration: 0.22)) { model.selection = item }
        } label: {
            HStack(spacing: 9) {
                if let icon {
                    Image(systemName: icon)
                        .font(.system(size: 12, weight: .regular))
                        .frame(width: 16)
                } else if let dot {
                    Circle().fill(dot).frame(width: 6, height: 6).frame(width: 16)
                }
                Text(title).lineLimit(1)
                Spacer(minLength: 0)
                if badge > 0 {
                    Text("\(badge)")
                        .font(Typo.label)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Capsule().fill(Theme.bad.opacity(0.85)))
                        .foregroundStyle(.white)
                }
            }
            .font(Typo.body.weight(on ? .medium : .regular))
            .foregroundStyle(on ? Color.white : Color.white.opacity(0.62))
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .selectedGlass(on, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .contentShape(RoundedRectangle(cornerRadius: 10))
        }
        .buttonStyle(.plain)
    }
}

/// Equipo que muestra la app: este Mac u otro con el servicio (p. ej. el Mac mini).
struct DevicePicker: View {
    @EnvironmentObject var model: AppModel

    var body: some View {
        Menu {
            Button {
                model.selectDevice(nil)
            } label: {
                Label("Este Mac", systemImage: "laptopcomputer")
            }
            ForEach(model.devices) { d in
                Button {
                    model.selectDevice(d.id)
                } label: {
                    Label(d.name, systemImage: "server.rack")
                }
            }
        } label: {
            HStack(spacing: 8) {
                Image(systemName: model.isRemote ? "server.rack" : "laptopcomputer")
                    .frame(width: 16)
                Text(model.deviceName).lineLimit(1)
                Spacer(minLength: 0)
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(Theme.secondaryText)
            }
            .font(Typo.body.weight(.medium))
            .foregroundStyle(Color.white)
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(Color.white.opacity(0.06)))
            .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(Theme.hairline, lineWidth: 1))
            .contentShape(RoundedRectangle(cornerRadius: 10))
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .help("Equipo que estás viendo")
    }
}
