// Piezas visuales compartidas.

import AppKit
import HomeSyncKit
import SwiftUI

struct StateStyle {
    let text: String
    let color: Color

    init(_ t: TaskStatus) {
        switch t.state {
        case "al-dia": self.init(text: "Al día", color: Theme.ok)
        case "sincronizando":
            if let f = t.fraction {
                self.init(text: "Sincronizando \(Int(f * 100)) %", color: Theme.busy)
            } else {
                self.init(text: "Sincronizando", color: Theme.busy)
            }
        case "en-espera": self.init(text: "En espera", color: Theme.warn)
        case "esperando": self.init(text: "Esperando calma", color: Theme.busy)
        case "bloqueado": self.init(text: "Necesita atención", color: Theme.warn)
        case "requiere-accion": self.init(text: "Requiere acción", color: Theme.bad)
        case "pausada": self.init(text: "En pausa", color: Theme.idle)
        case "error": self.init(text: "Error", color: Theme.bad)
        default: self.init(text: t.state, color: Theme.idle)
        }
    }

    private init(text: String, color: Color) {
        self.text = text
        self.color = color
    }
}

/// Etiqueta de estado en cápsula teñida con su color.
struct StateChip: View {
    let task: TaskStatus

    var body: some View {
        let s = StateStyle(task)
        HStack(spacing: 5) {
            Circle().fill(s.color).frame(width: 5, height: 5)
            Text(s.text)
        }
        .font(Typo.caption.weight(.medium))
        .foregroundStyle(s.color)
        .padding(.horizontal, 9)
        .padding(.vertical, 3)
        .background(Capsule().fill(s.color.opacity(0.14)))
        .overlay(Capsule().strokeBorder(s.color.opacity(0.3), lineWidth: 1))
    }
}

struct StateDot: View {
    let task: TaskStatus

    var body: some View {
        Circle().fill(StateStyle(task).color).frame(width: 8, height: 8)
    }
}

struct StatBox: View {
    let title: String
    let value: String

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title)
                .font(Typo.caption)
                .foregroundStyle(Theme.secondaryText)
            Text(value)
                .font(Typo.headline)
                .foregroundStyle(.white)
                .lineLimit(2)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(16)
        .glassCard(radius: Theme.rowRadius)
    }
}

func routeText(_ t: TaskStatus) -> String {
    t.isTwoWay ? "\(t.labelA) ↔ \(t.labelB) · bidireccional" : "\(t.labelA) → \(t.labelB) · unidireccional"
}

func policyText(_ policy: String?, _ days: Int?) -> String {
    switch policy {
    case "versions": return "A versiones, \(days ?? 30) días"
    case "keep": return "No se propagan"
    case "permanent": return "Definitivas"
    default: return "—"
    }
}

func showInFinder(_ paths: [String]) {
    let urls = paths.map { URL(fileURLWithPath: $0) }.filter { FileManager.default.fileExists(atPath: $0.path) }
    if urls.isEmpty, let first = paths.first {
        NSWorkspace.shared.open(URL(fileURLWithPath: first).deletingLastPathComponent())
    } else {
        NSWorkspace.shared.activateFileViewerSelecting(urls)
    }
}
