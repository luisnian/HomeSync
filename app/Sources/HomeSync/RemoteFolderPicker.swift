// Selector de carpetas de otro equipo (p. ej. el Mac mini), a través de su
// servicio: fs.volumes, fs.list y fs.mkdir. Las rutas protegidas se marcan con
// un candado y no se pueden elegir como destino.

import HomeSyncKit
import SwiftUI

struct RemoteFolderPicker: View {
    @EnvironmentObject var model: AppModel
    @Environment(\.dismiss) private var dismiss
    let forDestination: Bool
    let onPick: (String) -> Void

    @State private var volumes: [VolumeEntry] = []
    @State private var listing: DirListing?
    @State private var error: String?
    @State private var newName = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(forDestination ? "Destino en \(model.deviceName)" : "Origen en \(model.deviceName)")
                .font(Typo.title)
            volumeBar
            if let l = listing {
                HStack(spacing: 8) {
                    Button {
                        if let p = l.parent { open(p) }
                    } label: {
                        Image(systemName: "chevron.left")
                    }
                    .disabled(l.parent == nil)
                    Text(l.path)
                        .font(Typo.callout)
                        .lineLimit(1)
                        .truncationMode(.head)
                    if l.protected { OutlineTag("Protegido") }
                    Spacer(minLength: 0)
                }
                List(l.entries) { e in
                    Button {
                        open(e.path)
                    } label: {
                        HStack(spacing: 8) {
                            Image(systemName: e.protected ? "lock.fill" : "folder")
                                .foregroundStyle(e.protected ? Theme.warn : Theme.accent)
                                .frame(width: 18)
                            Text(e.name)
                            Spacer(minLength: 0)
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
                .scrollContentBackground(.hidden)
                .glassCard(radius: Theme.rowRadius)
                if l.truncated {
                    Text("Solo se muestran las 2000 primeras carpetas.")
                        .font(Typo.caption).foregroundStyle(Theme.secondaryText)
                }
                if forDestination && l.protected {
                    Label("Protegido: HomeSync nunca escribe aquí. Solo puede ser el origen de una copia en un sentido.",
                          systemImage: "lock")
                        .font(Typo.callout)
                        .foregroundStyle(Theme.warn)
                } else if forDestination {
                    HStack {
                        TextField("Nueva carpeta aquí", text: $newName)
                            .textFieldStyle(.roundedBorder)
                            .frame(maxWidth: 260)
                        Button("Crear") { makeFolder() }
                            .disabled(newName.trimmingCharacters(in: .whitespaces).isEmpty || newName.contains("/"))
                    }
                }
            } else if error == nil {
                ProgressView("Leyendo \(model.deviceName)…")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            if let error {
                Text(error).foregroundStyle(.red).font(Typo.callout)
            }
            Spacer(minLength: 0)
            HStack {
                Button("Cancelar", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Spacer()
                Button("Elegir esta carpeta") {
                    if let l = listing {
                        onPick(l.path)
                        dismiss()
                    }
                }
                .liquidButton(prominent: true)
                .keyboardShortcut(.defaultAction)
                .disabled(!canPick)
            }
        }
        .padding(24)
        .frame(width: 640, height: 540)
        .skyScreen()
        .task { await load() }
    }

    private var canPick: Bool {
        guard let l = listing, l.path != "/", l.path != "/Volumes" else { return false }
        return !(forDestination && l.protected)
    }

    private var volumeBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(volumes) { v in
                    Button {
                        open(v.path)
                    } label: {
                        HStack(spacing: 6) {
                            Image(systemName: v.protected ? "lock" : (v.path == "/" ? "internaldrive" : "externaldrive"))
                            Text(v.name)
                            if let free = v.free {
                                Text("\(HSFormat.bytes(Int(free))) libres")
                                    .foregroundStyle(Theme.secondaryText)
                            }
                        }
                        .font(Typo.callout)
                    }
                    .liquidButton()
                }
            }
            .padding(.vertical, 2)
        }
    }

    private func load() async {
        do {
            volumes = try await model.client.call("fs.volumes", as: [VolumeEntry].self, timeout: 20)
            let start = volumes.first(where: { $0.path.hasPrefix("/Volumes/") && !$0.protected })?.path
                ?? volumes.first?.path ?? "/"
            await openAsync(start)
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func open(_ path: String) {
        Task { await openAsync(path) }
    }

    private func openAsync(_ path: String) async {
        do {
            listing = try await model.client.call("fs.list", ["path": path], as: DirListing.self, timeout: 30)
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func makeFolder() {
        guard let l = listing else { return }
        let name = newName.trimmingCharacters(in: .whitespaces)
        let path = (l.path as NSString).appendingPathComponent(name)
        Task {
            do {
                _ = try await model.client.call("fs.mkdir", ["path": path], as: DirEntry.self, timeout: 20)
                newName = ""
                await openAsync(path)
            } catch {
                self.error = error.localizedDescription
            }
        }
    }
}
