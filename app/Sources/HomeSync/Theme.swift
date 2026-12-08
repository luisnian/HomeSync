// Aspecto de la app: toda la ventana es una lámina de cristal esmerilado
// oscuro a través de la que se ve, difuminado, lo que haya detrás de verdad
// (el fondo de escritorio u otras ventanas). El contenido va directamente
// sobre el cristal, sin cajas: grises y blanco, títulos en gris apagado,
// rótulos en mayúsculas espaciadas. El color se reserva para los estados.

import AppKit
import ImageIO
import SwiftUI

enum Theme {
    /// Radio de las tarjetas grandes y de las filas.
    static let cardRadius: CGFloat = 18
    static let rowRadius: CGFloat = 14
    static let primaryText = Color.white.opacity(0.92)
    static let secondaryText = Color.white.opacity(0.58)
    static let tertiaryText = Color.white.opacity(0.38)
    /// Títulos grandes en gris cálido apagado, como «Glass Morphism».
    static let titleText = Color.white.opacity(0.88)
    static let hairline = Color.white.opacity(0.09)
    /// Acento: azul claro, para lo seleccionado y la acción principal.
    static let accent = Color(red: 0.36, green: 0.62, blue: 1.0)
    /// Estados, apagados para no romper la paleta gris.
    static let ok = Color(red: 0.42, green: 0.85, blue: 0.62)
    static let busy = Color(red: 0.42, green: 0.68, blue: 1.0)
    static let warn = Color(red: 0.98, green: 0.78, blue: 0.38)
    static let bad = Color(red: 1.0, green: 0.48, blue: 0.48)
    static let idle = Color(white: 0.6)
    /// Clave de Ajustes: cuánto oscurece el cristal (0 = transparente, 1 = opaco).
    static let tintKey = "appearance.glassTint"
    static let defaultTint = 0.3
}

// MARK: Tipografía

/// Una sola familia (San Francisco) y una escala corta, en pesos finos.
enum Typo {
    static let largeTitle = Font.system(size: 26, weight: .semibold)
    static let title = Font.system(size: 20, weight: .medium)
    static let headline = Font.system(size: 14, weight: .semibold)
    static let body = Font.system(size: 13, weight: .regular)
    static let callout = Font.system(size: 12.5, weight: .regular)
    static let caption = Font.system(size: 11, weight: .regular)
    static let label = Font.system(size: 10, weight: .medium)
}

// MARK: Fondo

/// La lámina de cristal: desenfoque real de lo que hay detrás de la ventana
/// (NSVisualEffectView), un velo gris humo ajustable y grano fino.
struct SkyBackground: View {
    @AppStorage(Theme.tintKey) private var tint = Theme.defaultTint

    var body: some View {
        ZStack {
            BehindWindowBlur()
            Color(white: 0.1).opacity(tint)
            Image(nsImage: Grain.image)
                .resizable(resizingMode: .tile)
                .opacity(0.06)
                .blendMode(.overlay)
        }
        .ignoresSafeArea()
    }
}

/// Desenfoque de lo que hay detrás de la ventana (escritorio y otras ventanas).
struct BehindWindowBlur: NSViewRepresentable {
    func makeNSView(context: Context) -> NSVisualEffectView {
        let v = NSVisualEffectView()
        v.blendingMode = .behindWindow
        v.material = .hudWindow
        v.state = .active
        v.appearance = NSAppearance(named: .darkAqua)
        return v
    }

    func updateNSView(_ nsView: NSVisualEffectView, context: Context) {}
}

/// Grano fino del cristal esmerilado (textura fija, generada una vez).
enum Grain {
    @MainActor static let image: NSImage = {
        let n = 160
        var bytes = [UInt8](repeating: 0, count: n * n * 4)
        var seed: UInt64 = 0xC0FFEE
        for i in 0..<(n * n) {
            seed = seed &* 6364136223846793005 &+ 1442695040888963407
            let v = UInt8(truncatingIfNeeded: seed >> 56)
            bytes[i * 4] = v
            bytes[i * 4 + 1] = v
            bytes[i * 4 + 2] = v
            bytes[i * 4 + 3] = 255
        }
        let provider = CGDataProvider(data: Data(bytes) as CFData)!
        let cg = CGImage(width: n, height: n, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: n * 4,
                         space: CGColorSpaceCreateDeviceRGB(),
                         bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
                         provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)!
        return NSImage(cgImage: cg, size: NSSize(width: n, height: n))
    }()
}

/// Zona sobre la lámina de cristal: apenas un velo más claro y un filete fino.
struct GlassCard: ViewModifier {
    var radius: CGFloat = Theme.cardRadius
    var tint: Color? = nil

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        content
            .background {
                shape.fill(Color.white.opacity(0.035))
                    .overlay {
                        if let tint { shape.fill(tint.opacity(0.06)) }
                    }
            }
            .overlay { shape.strokeBorder(Color.white.opacity(0.09), lineWidth: 1) }
    }
}

/// Fila de lista con un filete arriba, sin caja.
struct HairlineRow: ViewModifier {
    func body(content: Content) -> some View {
        content
            .padding(.vertical, 13)
            .frame(maxWidth: .infinity, alignment: .leading)
            .overlay(alignment: .top) { Rectangle().fill(Theme.hairline).frame(height: 1) }
    }
}

/// Etiqueta con contorno, en mayúsculas (como «4K · PSD»).
struct OutlineTag: View {
    let text: String
    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text.uppercased())
            .font(Typo.label)
            .tracking(1)
            .foregroundStyle(Theme.secondaryText)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .overlay(Capsule().strokeBorder(.white.opacity(0.3), lineWidth: 1))
    }
}

extension View {
    func hairlineRow() -> some View { modifier(HairlineRow()) }

    /// Zona ligeramente marcada sobre el cristal.
    func glassCard(radius: CGFloat = Theme.cardRadius, tint: Color? = nil) -> some View {
        modifier(GlassCard(radius: radius, tint: tint))
    }
}

/// Botón en cápsula de cristal. `prominent`: algo más claro, para la acción principal.
struct GlassPillButtonStyle: ButtonStyle {
    var prominent = false
    var destructive = false
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(Typo.body.weight(prominent ? .semibold : .regular))
            .foregroundStyle(destructive ? Theme.bad : Theme.primaryText)
            .padding(.horizontal, 16)
            .padding(.vertical, 7)
            .background {
                if prominent {
                    Capsule().fill(Theme.accent.opacity(configuration.isPressed ? 0.75 : 0.9))
                } else {
                    Capsule().fill(.white.opacity(configuration.isPressed ? 0.12 : 0.06))
                }
            }
            .overlay {
                Capsule().strokeBorder(.white.opacity(prominent ? 0.35 : 0.18), lineWidth: 1)
            }
            .contentShape(Capsule())
            .opacity(isEnabled ? (configuration.isPressed ? 0.8 : 1) : 0.4)
            .scaleEffect(configuration.isPressed ? 0.98 : 1)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

/// Botones Liquid Glass del sistema (macOS 26 o posterior); en versiones
/// anteriores, la cápsula de cristal propia.
struct LiquidButton: ViewModifier {
    var prominent = false

    func body(content: Content) -> some View {
        if #available(macOS 26.0, *) {
            if prominent {
                content.buttonStyle(.glassProminent).tint(Theme.accent)
            } else {
                content.buttonStyle(.glass)
            }
        } else {
            content.buttonStyle(GlassPillButtonStyle(prominent: prominent))
        }
    }
}

extension View {
    func liquidButton(prominent: Bool = false) -> some View {
        modifier(LiquidButton(prominent: prominent))
    }

    /// Fondo de lo seleccionado: cristal teñido de azul (Liquid Glass en macOS 26).
    @ViewBuilder
    func selectedGlass<S: Shape>(_ on: Bool, in shape: S) -> some View {
        if !on {
            self
        } else if #available(macOS 26.0, *) {
            self.glassEffect(.regular.tint(Theme.accent.opacity(0.55)).interactive(), in: shape)
        } else {
            self.background(shape.fill(Theme.accent.opacity(0.32)))
                .overlay(shape.stroke(Theme.accent.opacity(0.7), lineWidth: 1))
        }
    }
}

/// Control segmentado en cápsula (como «Flexible · Dates · Months»).
struct PillSegmented<Value: Hashable>: View {
    @Binding var selection: Value
    let items: [(Value, String)]

    var body: some View {
        HStack(spacing: 2) {
            ForEach(items.indices, id: \.self) { i in
                segment(items[i].0, items[i].1)
            }
        }
        .padding(3)
        .background { Capsule().fill(Color.white.opacity(0.05)) }
        .overlay { Capsule().strokeBorder(Theme.hairline, lineWidth: 1) }
    }

    private func segment(_ value: Value, _ label: String) -> some View {
        let on: Bool = value == selection
        let font: Font = on ? Typo.callout.weight(.semibold) : Typo.callout
        let color: Color = on ? Color.white : Theme.secondaryText
        return Button {
            withAnimation(.snappy(duration: 0.22)) { selection = value }
        } label: {
            Text(label)
                .font(font)
                .foregroundStyle(color)
                .padding(.horizontal, 14)
                .padding(.vertical, 6)
                .selectedGlass(on, in: Capsule())
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
    }
}

/// Anillo de progreso con un número dentro (como el «75» de la referencia).
struct GlassRing: View {
    let value: Double
    let label: String
    var size: CGFloat = 58
    var color: Color = Theme.accent

    var body: some View {
        ZStack {
            Circle().stroke(.white.opacity(0.08), lineWidth: size * 0.07)
            Circle()
                .trim(from: 0, to: max(0.001, min(value, 1)))
                .stroke(
                    AngularGradient(colors: [color.opacity(0.35), color], center: .center),
                    style: StrokeStyle(lineWidth: size * 0.07, lineCap: .round)
                )
                .rotationEffect(.degrees(-90))
            Text(label)
                .font(.system(size: size * 0.24, weight: .medium))
                .foregroundStyle(.white)
                .minimumScaleFactor(0.6)
        }
        .frame(width: size, height: size)
        .animation(.easeOut(duration: 0.4), value: value)
    }
}

/// Título de sección en blanco suave.
struct SectionTitle: View {
    let text: String
    init(_ text: String) { self.text = text }
    var body: some View {
        Text(text.uppercased())
            .font(Typo.label)
            .tracking(1.4)
            .foregroundStyle(Theme.tertiaryText)
    }
}

extension View {
    /// Aspecto común de una pantalla o una hoja: cielo de fondo, modo oscuro y letra redondeada.
    func skyScreen() -> some View {
        self
            .background(SkyBackground())
            .background(WindowGlass())
            .environment(\.colorScheme, .dark)
            .preferredColorScheme(.dark)
            .fontDesign(.default)
            .tint(Theme.accent)
            .liquidButton()
    }
}

/// Ventana transparente para que se vea lo de detrás. `hideTitlebar` para la
/// ventana principal: el cristal llega hasta arriba.
struct WindowGlass: NSViewRepresentable {
    var hideTitlebar = false

    func makeNSView(context: Context) -> NSView {
        let v = NSView()
        DispatchQueue.main.async {
            guard let w = v.window else { return }
            w.isOpaque = false
            w.backgroundColor = .clear
            if hideTitlebar {
                w.titlebarAppearsTransparent = true
                w.titleVisibility = .hidden
                w.styleMask.insert(.fullSizeContentView)
                w.isMovableByWindowBackground = true
            }
        }
        return v
    }

    func updateNSView(_ nsView: NSView, context: Context) {}
}
