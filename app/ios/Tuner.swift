import CoreHaptics
import UIKit

private enum Reception: Int32 {
    case off, connecting, playing, interrupted, suspended
}

private struct DialEntry: Decodable {
    let title: String
    let band: String
    let id: String
}

public typealias PlayStation = @convention(c) (Int32) -> Void

@_cdecl("lectio_tuner_new")
@MainActor
public func tunerNew(
    _ mix: UnsafeRawPointer, _ json: UnsafePointer<CChar>,
    _ play: @escaping PlayStation, _ approach: @escaping PlayStation
) -> UnsafeMutableRawPointer {
    let data = Data(bytes: json, count: strlen(json))
    let catalog = try! JSONDecoder().decode([DialEntry].self, from: data)
    let controller = Receiver(catalog, Unmanaged<ReceiverMix>.fromOpaque(mix).takeUnretainedValue(), play, approach)
    return Unmanaged.passRetained(controller).toOpaque()
}

@_cdecl("lectio_tuner_update")
@MainActor
public func tunerUpdate(_ controller: UnsafeRawPointer, _ station: Int32, _ status: Int32) {
    Unmanaged<Receiver>.fromOpaque(controller).takeUnretainedValue().receive(
        Int(station), Reception(rawValue: status)!)
}

private func rgb(_ code: Int, _ alpha: CGFloat = 1) -> UIColor {
    UIColor(
        red: CGFloat(code >> 16) / 255, green: CGFloat((code >> 8) & 255) / 255,
        blue: CGFloat(code & 255) / 255, alpha: alpha)
}

private func point(_ x: Double, _ y: Double) -> CGPoint { CGPoint(x: x, y: y) }
private func rect(_ x: Double, _ y: Double, _ w: Double, _ h: Double) -> CGRect {
    CGRect(x: x, y: y, width: w, height: h)
}

private func limit(_ x: Double, _ low: Double, _ high: Double) -> Double { min(high, max(low, x)) }
private func ramp(_ x: Double) -> Double {
    let u = limit(x, 0, 1)
    return u * u * (3 - 2 * u)
}

private enum Part: String, CaseIterable {
    case power = "Power"
    case light = "Dial light"
    case speed = "Tuning speed"
    case afc = "Automatic tuning"
    case volume = "Volume"
    case bass = "Bass"
    case treble = "Treble"
    case band = "Band"
    case wheel = "Tuning"
    case scale = "Station"
    case timer = "Sleep timer"
    case aerial = "Antenna"

    var frame: CGRect {
        switch self {
        case .power: rect(12, 380, 104, 90)
        case .light: rect(116, 380, 104, 90)
        case .speed: rect(220, 380, 104, 90)
        case .afc: rect(324, 380, 104, 90)
        case .volume: rect(16, 480, 101, 128)
        case .band: rect(16, 608, 101, 123)
        case .bass: rect(323, 480, 101, 128)
        case .treble: rect(323, 608, 101, 123)
        case .wheel: rect(117, 480, 206, 251)
        case .scale: rect(22, 130, 396, 245)
        case .timer: rect(25, 737, 390, 70)
        case .aerial: rect(15, 65, 92, 52)
        }
    }

    var center: CGPoint {
        switch self {
        case .volume, .bass: point(frame.midX, 549)
        case .band, .treble: point(frame.midX, 675)
        case .wheel: point(220, 608)
        default: point(frame.midX, 435)
        }
    }

    var rocker: Bool { self == .power || self == .light || self == .afc || self == .speed }

    var rotary: Bool {
        self == .volume || self == .band || self == .bass || self == .treble || self == .wheel
    }
}

private final class ReceiverControl: UIView {
    let part: Part
    weak var receiver: Receiver?
    init(_ part: Part, _ receiver: Receiver) {
        self.part = part
        self.receiver = receiver
        super.init(frame: part.frame)
        isAccessibilityElement = true
        accessibilityIdentifier = "FM." + part.rawValue
        accessibilityLabel = NSLocalizedString(part.rawValue, comment: "")
        accessibilityTraits = part.rotary || part == .scale || part == .timer ? .adjustable : .button
    }
    required init?(coder: NSCoder) { fatalError() }
    override func accessibilityActivate() -> Bool {
        receiver?.activate(part)
        return true
    }
    override func accessibilityIncrement() { receiver?.adjust(part, 1) }
    override func accessibilityDecrement() { receiver?.adjust(part, -1) }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        if let touch = touches.first { receiver?.begin(part, touch) }
    }
    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        if let touch = touches.first {
            for sample in event?.coalescedTouches(for: touch) ?? [touch] { receiver?.move(part, sample) }
        }
    }
    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        if let touch = touches.first { receiver?.end(part, touch, false) }
    }
    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        if let touch = touches.first { receiver?.end(part, touch, true) }
    }
}

private final class Receiver: UIViewController {
    private let catalog: [DialEntry]
    private let bands: [Range<Int>]
    private let mix: ReceiverMix
    private let play: PlayStation
    private let approach: PlayStation
    private var ahead = -1
    private var approached = 0.0
    private lazy var sound = DialAudio()
    private var haptics: CHHapticEngine?
    private var hapticsReady = false
    private var impacts: [Mechanism: CHHapticPatternPlayer] = [:]
    private var lastDetent = 0.0
    private var lastStrike: (kind: Mechanism, time: Double)?
    private let heavy = UIImpactFeedbackGenerator(style: .rigid)
    private let soft = UIImpactFeedbackGenerator(style: .light)
    private let detent = UISelectionFeedbackGenerator()

    private var volume = 0.76
    private var bass = 0.5
    private var treble = 0.5
    private var afc = true
    private var fast = true
    private var illuminated = true
    private var extended = false
    private var power = false
    private var dial = 2.0
    private var angle = 2.30
    private var speed = 0.0
    private var target: Double?
    private var needle = 0.0, needleSpeed = 0.0
    private var meterOnly = false
    private var allowVU = false
    private var meterSince: Double?
    private var levelTime = 0.0, levelTarget = 0.0
    private var braking = false
    private var seeking = false
    private var resetKnob: Timer?
    private var didReset = false
    private var timerPreview: Int?
    private var timerKey: Int? = 0
    private var lastAngle = -Double.infinity
    private var station = -1
    private var state = Reception.off
    private var requested = -1
    private var changed = 0.0
    private var active: Part?
    private var down = CGPoint.zero, last = CGPoint.zero
    private var began = 0.0, previous = 0.0
    private var startValue = 0.0, turn = 0.0, slack = 0.0, direction = 0.0
    private var moved = false, atLimit = false
    private var visible = false
    private var disconnect: Timer?
    private var betweenStations = false
    private var link: CADisplayLink?
    private var frameTime = 0.0
    private var autoOff: Timer?
    private var deadline: Date?
    private var minutes = 0

    private let face = UIView(frame: rect(0, 0, 440, 956))
    private let window = UIImageView()
    private let film = UIView()
    private let unlit = UIImageView()
    private let lightSpill = UIView()
    private let tuningScale = UIImageView()
    private let vuScale = UIImageView()
    private let pilot = UIView()
    private let dialFeedback = UILabel()
    private var feedbackTimer: Timer?
    private let tuningHand = UIView()
    private let redLine = UIView()
    private let signal = UILabel()
    private let genre = UILabel()
    private let bandNumber = [UILabel(), UILabel()]
    private let readout = UILabel()
    private let aerial = UIView()
    private let sleeve = UIImageView()
    private let timerMark = UIView()
    private let timerLabel = UILabel()
    private var keys: [(cap: UIView, lens: UIView)] = []
    private var controls: [Part: ReceiverControl] = [:]
    private var grips: [Part: UIView] = [:]
    private var rockers: [Part: (cap: UIView, shade: UIView, reverse: UIView, left: UIView, right: UIView)] = [:]
    private var moving: [Part: UIView] = [:]
    private var ring: [Part: UIView] = [:]
    private let thumbWell = UIView()
    private let wheelFace = UIView()
    private var rows: [(strip: UIView, frequency: UILabel, title: UILabel)] = []
    private var printedAt = -1
    private var oldStatus = ""
    private var lastReadout = -1
    private var lastOffset = -Double.infinity
    private let filament = rgb(0xffbd74)
    private let ivory = rgb(0xffdeb4)
    private let ink = rgb(0x341908)
    private let metal = [0x422715, 0xc39161, 0xffeac0, 0xa5754d, 0x67432e, 0xe1b27b, 0x573720]
    private var nearest: Int { Int(dial.rounded()) }
    private var band: Int { bands.firstIndex { $0.contains(nearest) }! }
    private var pitch: Double { fast ? 1.25 : 0.25 }
    private var stationName: String { catalog[nearest].title }

    init(_ catalog: [DialEntry], _ mix: ReceiverMix, _ play: @escaping PlayStation, _ approach: @escaping PlayStation)
    {
        self.catalog = catalog
        self.mix = mix
        self.play = play
        self.approach = approach
        var groups: [Range<Int>] = []
        for i in catalog.indices {
            if i == 0 || catalog[i - 1].band != catalog[i].band {
                groups.append(i..<(i + 1))
            } else {
                groups[groups.count - 1] = groups.last!.lowerBound..<(i + 1)
            }
        }
        bands = groups
        super.init(nibName: nil, bundle: nil)
        overrideUserInterfaceStyle = .dark
        let prefs = UserDefaults.standard
        if let saved = prefs.dictionary(forKey: "LectioFMControls") {
            volume = limit(saved["volume"] as? Double ?? volume, 0, 1)
            bass = limit(saved["bass"] as? Double ?? bass, 0, 1)
            treble = limit(saved["treble"] as? Double ?? treble, 0, 1)
            fast = saved["fast"] as? Bool ?? fast
            afc = saved["afc"] as? Bool ?? afc
            illuminated = saved["lamp"] as? Bool ?? illuminated
            extended = saved["antenna"] as? Bool ?? extended
        }
        let id = prefs.string(forKey: "LectioRadioLastStation")
        dial = Double(catalog.firstIndex { $0.id == id } ?? min(2, catalog.count - 1))
    }

    required init?(coder: NSCoder) { fatalError() }
    override var preferredStatusBarStyle: UIStatusBarStyle { .lightContent }

    private func remember() {
        UserDefaults.standard.set(
            [
                "volume": volume, "bass": bass, "treble": treble, "fast": fast,
                "afc": afc, "lamp": illuminated, "antenna": extended,
            ],
            forKey: "LectioFMControls")
        UserDefaults.standard.set(catalog[nearest].id, forKey: "LectioRadioLastStation")
    }

    private func bitmap(_ w: Double, _ h: Double, _ draw: (CGContext) -> Void) -> UIImage {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 3
        return UIGraphicsImageRenderer(size: CGSize(width: w, height: h), format: format).image { draw($0.cgContext) }
    }

    private func gradient(
        _ ctx: CGContext, _ area: CGRect, _ radius: Double,
        _ colors: [Int], horizontal: Bool = false
    ) {
        ctx.saveGState()
        ctx.addPath(UIBezierPath(roundedRect: area, cornerRadius: radius).cgPath)
        ctx.clip()
        let blend = CGGradient(
            colorsSpace: CGColorSpaceCreateDeviceRGB(),
            colors: colors.map { rgb($0).cgColor } as CFArray, locations: nil)!
        ctx.drawLinearGradient(
            blend, start: area.origin,
            end: horizontal ? point(area.maxX, area.minY) : point(area.minX, area.maxY), options: [])
        ctx.restoreGState()
    }

    private func line(_ ctx: CGContext, _ start: CGPoint, _ end: CGPoint, _ color: UIColor, _ width: Double) {
        ctx.setStrokeColor(color.cgColor)
        ctx.setLineWidth(width)
        ctx.move(to: start)
        ctx.addLine(to: end)
        ctx.strokePath()
    }

    private func printLabel(
        _ text: String, _ x: Double, _ y: Double, _ size: Double, _ color: UIColor,
        _ spacing: Double = 0.75
    ) {
        let attrs: [NSAttributedString.Key: Any] = [
            .font: UIFont.systemFont(ofSize: size, weight: .semibold),
            .foregroundColor: color, .kern: spacing,
        ]
        let label = NSAttributedString(string: text, attributes: attrs)
        let bounds = label.size()
        label.draw(at: point(x - bounds.width / 2, y - bounds.height / 2))
    }

    private func shadow(_ node: UIView, _ radius: Double, _ offset: Double) {
        node.layer.shadowPath = UIBezierPath(roundedRect: node.bounds, cornerRadius: radius).cgPath
        node.layer.shadowRadius = offset * 0.82
        node.layer.shadowOffset = CGSize(width: offset * 0.23, height: offset)
        node.layer.shadowOpacity = 0.96
        node.layer.shadowColor = UIColor.black.cgColor
    }

    private func inscription(_ label: UILabel, _ area: CGRect, _ size: Double, _ color: UIColor) {
        label.frame = area
        label.font = .monospacedSystemFont(ofSize: size, weight: .semibold)
        label.textColor = color
        label.textAlignment = .center
        label.adjustsFontSizeToFitWidth = true
        label.minimumScaleFactor = 0.55
        face.addSubview(label)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = rgb(0x100b08)
        view.addSubview(face)
        let backing = UIImageView(image: UIImage(named: "Receiver/cabinet.jpg"))
        backing.frame = face.bounds
        face.addSubview(backing)

        let chassis = bitmap(440, 956) { ctx in
            self.gradient(ctx, rect(138, 72, 164, 33), 5, [0x0c0806, 0x14110e, 0x442c1b])
            self.gradient(ctx, rect(140, 73, 160, 29), 4, [0xffedc6, 0xbc9264, 0xdab58d, 0xe2be95, 0x8f6949])
            for y in stride(from: 75.0, to: 101.0, by: 0.67) {
                self.line(ctx, point(143, y), point(297, y), rgb(0x4d280a, 0.05 + 0.036 * sin(y * 14)), 0.33)
            }
            self.printLabel("LECTIO", 222, 88.7, 17, rgb(0xffdfb8, 0.8), 5)
            self.printLabel("LECTIO", 222, 88, 17, rgb(0x24170e), 5)
            for x in [149.0, 291.0] {
                self.gradient(ctx, rect(x - 3, 85, 6, 6), 3, metal)
                self.line(ctx, point(x - 2, 89), point(x + 2, 87), .black, 0.85)
            }
            self.printLabel("ANT", 75, 92, 10, ivory)
            self.printLabel("FM–73", 367, 92, 11, ivory, 1.6)
            for y in [471.0, 733.0] {
                self.gradient(ctx, rect(12, y, 416, 3), 0, [0x120c08, 0xe6ba8e, 0x735437, 0x000000])
            }
            for (part, text) in [(Part.power, "POWER"), (.light, "LIGHT"), (.speed, "TUNING SPEED"), (.afc, "AFC")] {
                let x = part.center.x
                self.printLabel(text, x, 395, part == .speed ? 11.5 : 12.5, ivory, part == .speed ? 0.28 : 1.3)
                let well = rect(x - 48, 408, 96, 54)
                self.gradient(ctx, well, 6, [0x090504, 0x1a0e07, 0x966c41, 0xffd199])
                self.gradient(ctx, well.insetBy(dx: 1, dy: 1), 5, [0x080504, 0x21140b, 0x070401])
            }
            self.printLabel("TUNING", 220, 493, 13, ivory, 1.65)
            for (part, label) in [(Part.volume, "VOLUME"), (.band, "BAND"), (.bass, "BASS"), (.treble, "TREBLE")] {
                let c = part.center
                self.printLabel(label, c.x, c.y - 56, 12, ivory, 1)
                self.gradient(ctx, rect(c.x - 37, c.y - 36, 74, 74), 37, [0x0a0705, 0x050302, 0x775034])
                self.gradient(ctx, rect(c.x - 36, c.y - 35, 72, 72), 36, [0x34291d, 0x060403, 0x140b06])
                let divisions = part == .band ? max(1, bands.count - 1) : 10
                for i in 0...divisions {
                    let a = (Double(i) / Double(divisions) - 0.5) * 4.55
                    let major = i == 0 || i == divisions || (part != .band && i == 5)
                    let r = major ? 47.0 : 44.0
                    self.line(
                        ctx, point(c.x + 39 * sin(a), c.y - 39 * cos(a)),
                        point(c.x + r * sin(a), c.y - r * cos(a)), ivory, major ? 1.6 : 0.85)
                }
                if part != .band {
                    self.printLabel(part == .volume ? "MIN" : "−", c.x - 24, c.y + 42, 10, ivory)
                    self.printLabel(part == .volume ? "MAX" : "+", c.x + 24, c.y + 42, 10, ivory)
                }
            }
            self.gradient(ctx, rect(50, 711, 33, 17), 3, [0x040301, 0x584631, 0x926e42])
            self.gradient(ctx, rect(51, 712, 31, 15), 2, [0x050302, 0x342519, 0x120c09])
            self.line(ctx, point(66.5, 712), point(66.5, 727), rgb(0x060401), 1)
            self.printLabel("SLEEP", 62, 767, 12.5, ivory)
            self.printLabel("MIN", 62, 784, 9.5, filament)
            self.gradient(ctx, rect(104, 745, 232, 49), 7, [0x040301, 0x312217, 0xc0976a])
            self.gradient(ctx, rect(105.4, 746.4, 229.2, 46), 6, [0x030201, 0x130b07, 0x080502])
            for n in 0...12 {
                let x = 132.0 + Double(n) * 44 / 3
                self.line(ctx, point(x, 795), point(x, n.isMultiple(of: 3) ? 800 : 797.5), rgb(0xd7b386), 0.9)
            }
        }
        face.addSubview(UIImageView(image: chassis))

        aerial.frame = rect(25, -5, 28, 111)
        let rod = bitmap(28, 111) { ctx in
            self.gradient(ctx, rect(11, 6, 6, 91), 1, metal, horizontal: true)
            self.gradient(ctx, rect(6, 0, 16, 11), 3, metal, horizontal: true)
            for y in [2.0, 4, 6, 8] { self.line(ctx, point(6, y), point(22, y), rgb(0x241305, 0.47), 0.65) }
        }
        aerial.addSubview(UIImageView(image: rod))
        let housing = UIView(frame: rect(22, 0, 34, 108))
        housing.clipsToBounds = true
        housing.addSubview(aerial)
        aerial.center.x = 17
        sleeve.image = bitmap(14, 58) { ctx in
            self.gradient(ctx, rect(2, 0, 10, 58), 2, metal, horizontal: true)
            self.gradient(ctx, rect(1, 0, 12, 5), 1, metal, horizontal: true)
            self.line(ctx, point(2, 5), point(12, 5), rgb(0x190d06), 0.8)
        }
        sleeve.frame = rect(10, 89, 14, 58)
        housing.addSubview(sleeve)
        housing.addSubview(
            UIImageView(
                image: bitmap(34, 108) { ctx in
                    self.gradient(ctx, rect(5, 89, 24, 15), 3, metal, horizontal: true)
                    self.gradient(ctx, rect(2, 101, 30, 6), 1, [0xfcd9a7, 0x442c19])
                }))
        face.addSubview(housing)

        window.image = UIImage(named: "Receiver/glass.jpg")
        window.frame = rect(19, 128, 402, 249)
        window.layer.cornerRadius = 13
        window.clipsToBounds = true
        let pocket = UIView(frame: window.frame.insetBy(dx: -4, dy: -4))
        pocket.backgroundColor = .black
        pocket.layer.cornerRadius = 16
        pocket.layer.borderWidth = 1
        pocket.layer.borderColor = rgb(0x785537).cgColor
        shadow(pocket, 16, 3)
        face.addSubview(pocket)
        lightSpill.frame = window.frame
        lightSpill.backgroundColor = rgb(0xfd913b)
        lightSpill.layer.cornerRadius = 14
        lightSpill.layer.shadowPath = UIBezierPath(roundedRect: lightSpill.bounds, cornerRadius: 14).cgPath
        lightSpill.layer.shadowColor = rgb(0xf99434).cgColor
        lightSpill.layer.shadowRadius = 11
        lightSpill.layer.shadowOffset = .zero
        lightSpill.layer.shadowOpacity = 0.68
        face.addSubview(lightSpill)
        face.addSubview(window)
        unlit.image = bitmap(402, 249) { ctx in
            self.gradient(ctx, rect(2, 2, 398, 245), 13, [0x080604, 0x39291b, 0x150e09, 0x8e704b])
            self.gradient(
                ctx, rect(7, 7, 388, 235), 10, [0x967758, 0xbda88d, 0xd1bfa1, 0xddcbac, 0xc1af94, 0x897761, 0x564334])
            ctx.setBlendMode(.multiply)
            self.gradient(
                ctx, rect(7, 7, 388, 235), 10, [0x967c63, 0xfffdfa, 0xffffff, 0xfffcfa, 0x8d755d], horizontal: true)
        }
        unlit.frame = window.bounds
        window.addSubview(unlit)
        film.frame = rect(39, 155, 362, 144)
        film.clipsToBounds = true
        let fade = CAGradientLayer()
        fade.frame = film.bounds
        fade.colors = [UIColor.clear.cgColor, UIColor.black.cgColor, UIColor.black.cgColor, UIColor.clear.cgColor]
        fade.locations = [0, 0.095, 0.905, 1]
        film.layer.mask = fade
        face.addSubview(film)
        let graduations = bitmap(42, 30) { ctx in
            for n in 0..<8 {
                let y = Double(n) * 3.75 + 0.5
                self.line(
                    ctx, point(36, y), point(n == 4 ? 5 : n == 0 ? 14 : 24, y),
                    ink, n == 4 ? 1.8 : 0.85)
            }
        }
        for _ in 0..<7 {
            let strip = UIView(frame: rect(0, 0, 362, 30))
            let ticks = UIImageView(image: graduations)
            ticks.frame.origin.y = 12
            strip.addSubview(ticks)
            let frequency = UILabel(frame: rect(44, 0, 70, 30))
            frequency.font = .monospacedDigitSystemFont(ofSize: 20, weight: .semibold)
            frequency.textColor = ink
            frequency.textAlignment = .right
            strip.addSubview(frequency)
            let title = UILabel(frame: rect(133, 0, 223, 30))
            title.font = .systemFont(ofSize: 20, weight: .bold, width: .condensed)
            title.textColor = ink
            title.adjustsFontSizeToFitWidth = true
            title.minimumScaleFactor = 0.6
            strip.addSubview(title)
            rows.append((strip, frequency, title))
            film.addSubview(strip)
        }
        let guide = UIImageView(
            image: bitmap(384, 8) { ctx in
                self.line(ctx, point(1, 5), point(383, 5), rgb(0x371404, 0.23), 1.1)
                self.line(ctx, point(0, 3.2), point(384, 3.2), rgb(0x7e1806), 1.5)
                self.line(ctx, point(0, 3), point(384, 3), rgb(0xff3911), 0.75)
                for x in [0.0, 373.0] {
                    self.gradient(ctx, rect(x, 0, 11, 7), 1, [0x070401, 0x855635, 0xe0a563, 0x5a3221, 0x170e0a])
                }
            })
        guide.frame.origin = point(28, 236)
        face.addSubview(guide)
        redLine.frame = rect(39, 238.6, 362, 1.15)
        redLine.backgroundColor = rgb(0xff4112)
        redLine.layer.shadowPath = UIBezierPath(rect: redLine.bounds.insetBy(dx: 0, dy: -0.9)).cgPath
        redLine.layer.shadowColor = rgb(0xff2700).cgColor
        redLine.layer.shadowOffset = .zero
        redLine.layer.shadowOpacity = 1
        redLine.layer.shadowRadius = 3
        face.addSubview(redLine)

        inscription(genre, rect(103, 137, 234, 20), 12, ink)
        let gauge = bitmap(402, 249) { ctx in
            self.printLabel("FM", 71, 19, 11.5, ink, 1.2)
            self.printLabel("MHz", 331, 19, 11, ink, 1.15)
            self.line(ctx, point(94, 19), point(149, 19), ink.withAlphaComponent(0.56), 0.65)
            self.line(ctx, point(253, 19), point(308, 19), ink.withAlphaComponent(0.56), 0.65)
            self.gradient(ctx, rect(12, 173, 378, 64), 9, [0x0a0603, 0x7d4927, 0xffc576])
            self.gradient(ctx, rect(13, 174, 376, 62), 8, [0x0c0704, 0x301f14, 0x1e120b, 0x090504])
            for x in [109.0, 293.0] {
                self.line(ctx, point(x, 185), point(x, 225), rgb(0x090605), 1)
                self.line(ctx, point(x + 1, 185), point(x + 1, 225), rgb(0x966444, 0.55), 0.5)
            }
        }
        window.addSubview(UIImageView(image: gauge))
        let arc = UIImageView()
        for scale in [arc, tuningScale, vuScale] {
            let vu = scale === vuScale
            scale.frame = rect(130, 302, 180, 62)
            scale.image = bitmap(180, 62) { ctx in
                let pivot = point(90, 157)
                let first = -Double.pi / 2 - 0.54
                let pos = { (f: Double, r: Double) in
                    let a = first + 1.08 * f
                    return point(pivot.x + cos(a) * r, pivot.y + sin(a) * r)
                }
                if scale !== arc {
                    for n in 0...5 {
                        let label = pos(Double(n) / 5, 145)
                        let text = vu ? ["−∞", "−20", "−10", "−5", "0", "+3"][n] : String(n * 2)
                        self.printLabel(text, label.x, label.y, 10, n == 5 ? rgb(0xff9060) : ivory, 0.15)
                    }
                    self.printLabel(vu ? "VU" : "TUNING", 90, 50, vu ? 12 : 9.5, filament, 1.7)
                    return
                }
                for n in 0...40 {
                    let f = Double(n) / 40
                    let color = n > 32 ? rgb(0xff623c) : ivory
                    self.line(
                        ctx, pos(f, 127), pos(f, n % 4 == 0 ? 136 : n % 2 == 0 ? 133 : 130), color,
                        n % 4 == 0 ? 1.3 : 0.7)
                }
                for (lo, hi, color) in [(0.0, 0.8, ivory), (0.8, 1.0, rgb(0xfe6840))] {
                    ctx.setStrokeColor(color.cgColor)
                    ctx.setLineWidth(2)
                    ctx.addArc(
                        center: pivot, radius: 127, startAngle: first + lo * 1.08, endAngle: first + hi * 1.08,
                        clockwise: false)
                    ctx.strokePath()
                }

            }
            scale.alpha = vu ? 0 : 1
            face.addSubview(scale)
        }
        let cutout = UIView(frame: rect(130, 302, 180, 61))
        cutout.clipsToBounds = true
        let blade = UIImageView(
            image: bitmap(3, 141) { ctx in
                self.line(ctx, point(1.5, 0), point(1.5, 141), rgb(0x771702), 2.6)
                self.line(ctx, point(1.4, 0), point(1.4, 141), rgb(0xff5320), 1.65)
                self.line(ctx, point(1.1, 0), point(1.1, 141), rgb(0xffc37d), 0.55)
            })
        tuningHand.bounds = blade.bounds
        tuningHand.addSubview(blade)
        tuningHand.layer.anchorPoint = point(0.5, 1)
        tuningHand.layer.position = point(90, 157)
        shadow(tuningHand, 1, 1.6)
        cutout.addSubview(tuningHand)
        face.addSubview(cutout)
        let socket = UIImageView(
            image: bitmap(13, 13) { ctx in
                self.gradient(ctx, rect(0, 0, 13, 13), 6.5, [0x080503, 0x301606, 0xb48253])
                self.gradient(ctx, rect(2, 2, 9, 9), 4.5, [0x5c2f1e, 0x190a03])
            })
        socket.center = point(80, 321)
        face.addSubview(socket)
        pilot.bounds = rect(0, 0, 8, 8)
        pilot.center = socket.center
        pilot.backgroundColor = rgb(0xff7844)
        pilot.layer.cornerRadius = 4
        pilot.layer.shadowPath = UIBezierPath(ovalIn: pilot.bounds).cgPath
        pilot.layer.shadowOffset = .zero
        pilot.layer.shadowOpacity = 1
        pilot.layer.shadowRadius = 6
        pilot.layer.shadowColor = rgb(0xff3000).cgColor
        pilot.alpha = 0
        face.addSubview(pilot)
        inscription(signal, rect(36, 329, 88, 22), 12, filament)
        inscription(readout, rect(315, 313, 89, 23), 16, ivory)
        inscription(dialFeedback, rect(316, 336, 87, 16), 10, filament)
        dialFeedback.text = "MHz"
        if !UIAccessibility.isReduceMotionEnabled {
            let reflection = UIView(frame: window.frame)
            reflection.layer.cornerRadius = 13
            reflection.clipsToBounds = true
            let glint = UIView(frame: rect(-40, 0, 480, 249))
            let sheen = CAGradientLayer()
            sheen.frame = glint.bounds
            sheen.colors = [
                UIColor.clear.cgColor, rgb(0xfff5dc, 0.13).cgColor, UIColor.clear.cgColor,
                rgb(0xfff5dc, 0.07).cgColor, UIColor.clear.cgColor,
            ]
            sheen.locations = [0, 0.19, 0.2, 0.7, 0.76]
            sheen.startPoint = point(0, 0.2)
            sheen.endPoint = point(1, 0.75)
            glint.layer.addSublayer(sheen)
            let tilt = UIInterpolatingMotionEffect(keyPath: "center.x", type: .tiltAlongHorizontalAxis)
            tilt.minimumRelativeValue = -26
            tilt.maximumRelativeValue = 26
            glint.addMotionEffect(tilt)
            reflection.addSubview(glint)
            face.addSubview(reflection)
        }
        inscription(timerLabel, rect(344, 756, 63, 30), 14, filament)
        for j in 0...4 {
            let key = UIImageView(
                image: bitmap(42, 41) { ctx in
                    self.gradient(ctx, rect(0, 0, 42, 41), 4, [0x956c4b, 0x120d09, 0x080503, 0x38251a, 0x120b07])
                    self.gradient(ctx, rect(0.6, 0.5, 40.8, 35.5), 3.5, [0xe5be97, 0x4e3729, 0x130e0b, 0x876243])
                    self.gradient(
                        ctx, rect(1.3, 1.3, 39.4, 33.7), 3, [0x645041, 0x372c23, 0x211a16, 0x291f18, 0x56402c])
                    self.gradient(ctx, rect(2.2, 2.2, 37.6, 31.7), 2.5, [0x44352a, 0x221b16, 0x19130e, 0x352820])
                    self.gradient(ctx, rect(13.5, 5, 15, 3.6), 1.6, [0x050402, 0x18100c, 0x995f36])
                    for x in stride(from: 5.0, through: 37, by: 2) {
                        self.line(ctx, point(x, 36.5), point(x, 39.8), rgb(0xe3b586, 0.19), 0.55)
                    }
                    self.printLabel(String(j * 15), 21, 21.6, 16, .black, 0.35)
                    self.printLabel(String(j * 15), 21, 21, 16, ivory, 0.35)
                })
            key.center = point(132.0 + Double(j) * 44, 767)
            shadow(key, 4, 2.4)
            let lens = UIView(frame: rect(14.5, 5.4, 13, 2.3))
            lens.layer.cornerRadius = 1.15
            lens.backgroundColor = j == 0 ? rgb(0xd88a5d) : rgb(0xffc372)
            lens.layer.shadowColor = rgb(0xff6827).cgColor
            lens.layer.shadowRadius = 3
            lens.layer.shadowOffset = .zero
            lens.layer.shadowOpacity = j == 0 ? 0.2 : 1
            key.addSubview(lens)
            face.addSubview(key)
            keys.append((key, lens))
        }
        timerMark.bounds = rect(0, 0, 6, 6)
        let flag = CAShapeLayer()
        let triangle = UIBezierPath()
        triangle.move(to: point(0, 0))
        triangle.addLine(to: point(6, 0))
        triangle.addLine(to: point(3, 6))
        triangle.close()
        flag.path = triangle.cgPath
        flag.fillColor = rgb(0xff7737).cgColor
        timerMark.layer.addSublayer(flag)
        face.addSubview(timerMark)
        for (n, digit) in bandNumber.enumerated() {
            inscription(digit, rect(52 + Double(n) * 14.5, 712, 14.5, 15), 12, ivory)
            digit.clipsToBounds = true
        }
        installControls()
        for part in Part.allCases {
            let control = ReceiverControl(part, self)
            controls[part] = control
            face.addSubview(control)
        }
        displayTimer(false)
        displayControls(false)
        showDial()
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let size = view.bounds.size
        let scale = min(size.width / 440, size.height / 956)
        face.transform = CGAffineTransform(scaleX: scale, y: scale)
        face.center = point(size.width / 2, size.height / 2)
    }

    private func installControls() {
        let wheel = UIImage(named: "Receiver/flywheel.png")!
        for part in Part.allCases where part.rotary {
            let main = part == .wheel
            let radius = main ? 103.0 : 35.0
            let grip = main ? wheelFace : UIView()
            grip.bounds = rect(0, 0, 2 * radius, 2 * radius)
            grip.center = part.center
            face.addSubview(grip)
            grips[part] = grip
            let plate = UIImageView(image: wheel)
            plate.frame = grip.bounds
            shadow(grip, radius, main ? 8 : 4)
            grip.addSubview(plate)
            if !main {
                let inset = UIImageView(
                    image: bitmap(70, 70) { ctx in
                        self.gradient(ctx, rect(5, 5, 60, 60), 30, [0x0d0804, 0x211610, 0xc29868])
                        self.gradient(
                            ctx, rect(5.9, 5.9, 58.2, 58.2), 29.1, [0x5b4432, 0x271e17, 0x100c09, 0x231911])
                        self.gradient(ctx, rect(9, 9, 52, 52), 26, [0x130d08, 0x6b513b])
                        self.gradient(
                            ctx, rect(9.6, 9.6, 50.8, 50.8), 25.4, [0x3a2f25, 0x211915, 0x191410, 0x2c221b],
                            horizontal: true)
                        for r in stride(from: 1.0, through: 25, by: 0.85) {
                            ctx.setStrokeColor(rgb(0xe9b982, 0.085).cgColor)
                            ctx.setLineWidth(0.33)
                            ctx.strokeEllipse(in: rect(35 - r, 35 - r, 2 * r, 2 * r))
                        }
                    })
                grip.addSubview(inset)
            }
            let teeth = UIImageView(
                image: bitmap(radius * 2, radius * 2) { ctx in
                    let count = main ? 146 : 72
                    if main {
                        ctx.setLineWidth(0.33)
                        for n in 1..<68 {
                            let r = 1.32 * Double(n)
                            ctx.setStrokeColor(rgb(0xf3c996, 0.07 + 0.025 * cos(Double(n))).cgColor)
                            ctx.strokeEllipse(in: rect(radius - r, radius - r, 2 * r, 2 * r))
                        }
                    }
                    for n in 0..<count {
                        let a = 2 * .pi * Double(n) / Double(count)
                        let u = 0.965 * radius
                        let v = (main ? 0.912 : 0.864) * radius
                        self.line(
                            ctx, point(radius + u * sin(a), radius + u * cos(a)),
                            point(radius + v * sin(a), radius + v * cos(a)), rgb(0x1c1008, 0.6), main ? 1.1 : 0.7)
                        let lit = a + (main ? 0.014 : 0.024)
                        self.line(
                            ctx, point(radius + u * sin(lit), radius + u * cos(lit)),
                            point(radius + v * sin(lit), radius + v * cos(lit)), rgb(0xffe3bc, 0.37),
                            0.65)
                    }
                })
            teeth.center = plate.center
            grip.addSubview(teeth)
            ring[part] = teeth
            if main {
                let hollow = UIImageView(
                    image: bitmap(57, 57) { ctx in
                        self.gradient(ctx, rect(0, 0, 57, 57), 28.5, [0x090605, 0x100a06, 0x372217, 0xc18d57])
                        self.gradient(
                            ctx, rect(0.8, 0.8, 55.4, 55.4), 27.7, [0x030202, 0x080504, 0x170e09, 0x422c1e])
                        ctx.saveGState()
                        ctx.addEllipse(in: rect(1, 1, 55, 55))
                        ctx.clip()
                        let glow = CGGradient(
                            colorsSpace: CGColorSpaceCreateDeviceRGB(),
                            colors: [
                                rgb(0xe4b17b, 0.4).cgColor, rgb(0x1b120a, 0).cgColor,
                            ] as CFArray, locations: nil)!
                        ctx.drawRadialGradient(
                            glow, startCenter: point(41, 54), startRadius: 0,
                            endCenter: point(41, 54), endRadius: 29, options: [])
                        ctx.restoreGState()
                    })
                thumbWell.bounds = hollow.bounds
                thumbWell.addSubview(hollow)
                wheelFace.addSubview(thumbWell)
            } else {
                let pointer = UIImageView(
                    image: bitmap(70, 70) { ctx in
                        self.gradient(ctx, rect(32.7, 5, 4.6, 16), 1.3, [0x070401, 0x825331])
                        self.gradient(ctx, rect(33.3, 5, 3.4, 15), 1, [0xffd293, 0xffecd0, 0xe2a961])
                    })
                moving[part] = pointer
                grip.addSubview(pointer)
            }
        }
        for part in [Part.power, .light, .speed, .afc] {
            let grip = UIView(frame: rect(0, 0, 90, 46))
            grip.center = part.center
            let cap = UIImageView(
                image: bitmap(90, 46) { ctx in
                    self.gradient(ctx, rect(0, 0, 90, 46), 4, [0x271c14, 0x664b35, 0x180f09, 0x0c0906, 0x50341f])
                    self.gradient(ctx, rect(0.6, 0.6, 88.8, 41), 3.7, [0xddbd97, 0x654b34, 0x26170c, 0xaf8258])
                    self.gradient(
                        ctx, rect(1.4, 1.5, 87.2, 38.9), 3,
                        [0x4e3523, 0xb68658, 0x62482d, 0x664732, 0xb2865f, 0x422816], horizontal: true)
                    let top = rect(2.2, 2, 85.6, 37.5)
                    self.gradient(ctx, top, 2.6, [0x604c39, 0x2e261f, 0x201b18, 0x281f19, 0x483628])
                    ctx.saveGState()
                    ctx.setBlendMode(.multiply)
                    self.gradient(
                        ctx, top, 2.6, [0xffefde, 0xfff9f6, 0xddc9af, 0xefe8d5, 0xfff9ef, 0xffe6ca], horizontal: true)
                    ctx.restoreGState()
                    for i in 0..<93 {
                        let y = 3.3 + Double(i) * 0.38
                        self.line(
                            ctx, point(3, y), point(87, y), rgb(0xf8e3c4, 0.019 + 0.016 * sin(Double(i) * 8.4)), 0.34)
                    }
                    for x in [42.5, 45, 47.5] {
                        self.gradient(
                            ctx, rect(x - 1, 7, 2, 27), 1, [0x090603, 0x130e0a, 0x8b6342], horizontal: true)
                        self.gradient(
                            ctx, rect(x - 0.45, 7.5, 1.25, 26), 0.6, [0x966d47, 0xeac194, 0x765639], horizontal: true)
                    }
                    for (x, word) in [
                        (22.0, part == .speed ? "SLOW" : "OFF"), (68.0, part == .speed ? "FAST" : "ON"),
                    ] {
                        let size = part == .speed ? 10.0 : 11.5
                        self.printLabel(word, x, 23.9, size, rgb(0x000000, 0.92), 0.32)
                        self.printLabel(word, x, 23.2, size, ivory, 0.32)
                        self.gradient(ctx, rect(x - 8.7, 9, 17.4, 5), 1.7, [0x030201, 0x312011, 0x8f704e])
                        self.gradient(ctx, rect(x - 8, 9.5, 16, 3.4), 1, [0x050302, 0x140d09, 0x0b0704])
                    }
                    self.line(ctx, point(4, 38.8), point(86, 38.8), rgb(0xffe7be, 0.27), 0.65)
                })
            grip.addSubview(cap)
            let shade = UIImageView(
                image: bitmap(90, 46) { ctx in
                    let space = CGColorSpaceCreateDeviceRGB()
                    let colors = [rgb(0xffefcc, 0.15), rgb(0xffe3b0, 0.035), rgb(0x452203, 0), rgb(0x100905, 0.12)]
                    let blend = CGGradient(
                        colorsSpace: space, colors: colors.map(\.cgColor) as CFArray, locations: nil)!
                    ctx.addPath(UIBezierPath(roundedRect: rect(1, 1, 88, 40), cornerRadius: 3).cgPath)
                    ctx.clip()
                    ctx.drawLinearGradient(blend, start: point(0, 0), end: point(88, 0), options: [])
                })
            let reverse = UIImageView(image: shade.image)
            reverse.transform = CGAffineTransform(scaleX: -1, y: 1)
            cap.addSubview(reverse)
            cap.addSubview(shade)
            let lenses = [UIView(), UIView()]
            for (n, lens) in lenses.enumerated() {
                lens.frame = rect(n == 0 ? 14.5 : 60.5, 10.0, 15, 2.5)
                let red = part == .power && n == 1
                lens.backgroundColor = rgb(red ? 0xff4818 : n == 0 && part != .speed ? 0xd4b791 : 0xffbd5a)
                lens.layer.cornerRadius = 0.8
                lens.layer.shadowColor = rgb(red ? 0xff2506 : 0xff800f).cgColor
                lens.layer.shadowOpacity = n == 0 && part != .speed ? 0 : 0.94
                lens.layer.shadowOffset = .zero
                lens.layer.shadowRadius = 2.6
                cap.addSubview(lens)
            }
            shadow(grip, 4, 3.4)
            face.addSubview(grip)
            grips[part] = grip
            rockers[part] = (cap, shade, reverse, lenses[0], lenses[1])
        }
    }

    private func rockerPosition(_ part: Part) -> Double {
        if part == .speed { return fast ? 1 : -1 }
        if part == .power { return power ? 1 : -1 }
        if part == .light { return illuminated ? 1 : -1 }
        return afc ? 1 : -1
    }

    private func rock(_ part: Part, _ displacement: Double) {
        guard let rocker = rockers[part] else { return }
        var tilt = CATransform3DIdentity
        tilt.m34 = -1 / 238
        rocker.cap.layer.transform = CATransform3DRotate(tilt, displacement * 0.23, 0, 1, 0)
        rocker.cap.center.x = 45 + displacement * 1.6
        rocker.shade.alpha = (1 + displacement) / 2
        rocker.reverse.alpha = (1 - displacement) / 2
        let right = rockerPosition(part) > 0
        rocker.left.alpha = right ? 0 : part == .speed ? 1 : 0.72
        rocker.right.alpha = right ? 1 : 0
    }

    private func press(_ part: Part, _ down: Bool) {
        guard let grip = grips[part] else { return }
        let depth = part.rocker ? 2.2 : 1.3
        let shrink = part.rocker ? 0.98 : part == .wheel ? 0.986 : 0.96
        let change = {
            let lowered = down && !UIAccessibility.isReduceMotionEnabled
            let offset = lowered ? 0.8 : part.rocker ? 3.4 : part == .wheel ? 8.0 : 4.0
            grip.transform =
                lowered ? CGAffineTransform(translationX: 0, y: depth).scaledBy(x: shrink, y: shrink) : .identity
            grip.alpha = down && !lowered ? 0.8 : 1
            grip.layer.shadowOffset = CGSize(width: offset * 0.23, height: offset)
            grip.layer.shadowRadius = offset * 0.82
            if lowered && part.rocker && part != .light {
                let side = self.rockerPosition(part)
                let travel = (self.down.x - part.center.x) * side < 12 ? 0.44 : 1.12
                self.rock(part, side * travel)
            }
        }
        if UIAccessibility.isReduceMotionEnabled || !visible {
            change()
            return
        }
        UIView.animate(
            withDuration: down ? 0.067 : 0.19, delay: 0, usingSpringWithDamping: down ? 1 : 0.64,
            initialSpringVelocity: 0, options: [.beginFromCurrentState, .allowUserInteraction], animations: change)
    }

    private func displayTimer(_ animate: Bool) {
        let value = timerPreview ?? minutes
        let label = value > 0 ? "\(value)m" : "OFF"
        timerLabel.text = label
        controls[.timer]?.accessibilityValue = label
        // 预设按键始终保持原档；剩余时间只移动红色游标。自选分钟不锁住预设键。
        let selected = timerPreview.map { ($0 + 7) / 15 } ?? timerKey
        let change = {
            self.timerMark.center = point(132 + 44 * Double(value) / 15, 792)
            for (i, key) in self.keys.enumerated() {
                let down = i == selected
                let held = down && self.timerPreview != nil
                let travel = held ? 5.4 : down ? 3.7 : 0.0
                key.cap.transform = CGAffineTransform(translationX: 0, y: travel).scaledBy(x: 1, y: 1 - travel / 42)
                key.cap.layer.shadowOpacity = down ? 0.25 : 0.96
                key.lens.alpha = down ? 1 : 0
            }
        }
        if animate && !UIAccessibility.isReduceMotionEnabled {
            UIView.animate(
                withDuration: timerPreview == nil ? 0.17 : 0.084, delay: 0, usingSpringWithDamping: 0.72,
                initialSpringVelocity: 0, options: [.beginFromCurrentState, .allowUserInteraction], animations: change
            )
        } else {
            change()
        }
    }

    private func displayControls(_ animate: Bool) {
        let brightness = illuminated ? (power || active == .light ? 1.0 : 0.16) : 0.0
        let light = {
            self.unlit.alpha = (1 - brightness) * 0.96
            self.lightSpill.alpha = brightness * 0.74
            self.redLine.alpha = self.power ? 0.12 + 0.88 * brightness : 0
        }
        if animate && !UIAccessibility.isReduceMotionEnabled {
            UIView.animate(
                withDuration: brightness > lightSpill.alpha ? 0.23 : 0.42, delay: 0,
                options: [.curveEaseInOut, .beginFromCurrentState, .allowUserInteraction], animations: light)
        } else {
            light()
        }
        let change = {
            for part in [Part.power, .light, .afc, .speed] {
                self.rock(part, self.rockerPosition(part))
            }
            self.aerial.frame.origin.y = self.extended ? 4 : 78
            self.sleeve.frame.origin.y = self.extended ? 46 : 89
            self.controls[.aerial]?.frame = self.extended ? rect(15, 8, 92, 109) : Part.aerial.frame

            for (part, value) in [
                (Part.volume, self.volume), (.bass, self.bass), (.treble, self.treble),
                (.band, Double(self.band) / Double(max(1, self.bands.count - 1))),
            ] {
                let transform = CGAffineTransform(rotationAngle: (value - 0.5) * 4.55)
                self.moving[part]?.transform = transform
                self.ring[part]?.transform = transform
            }
        }
        if animate && !UIAccessibility.isReduceMotionEnabled {
            UIView.animate(
                withDuration: 0.145, delay: 0, usingSpringWithDamping: 0.8, initialSpringVelocity: 0,
                options: [.beginFromCurrentState, .allowUserInteraction], animations: change)
        } else {
            change()
        }

        for (part, value) in [(Part.power, power), (.light, illuminated), (.afc, afc), (.aerial, extended)] {
            controls[part]?.accessibilityValue = NSLocalizedString(value ? "On" : "Off", comment: "")
        }
        controls[.speed]?.accessibilityValue = NSLocalizedString(fast ? "Fast" : "Slow", comment: "")
        controls[.volume]?.accessibilityValue = "\(Int((volume*100).rounded()))%"
        controls[.bass]?.accessibilityValue = "\(Int((bass*100).rounded()))%"
        controls[.treble]?.accessibilityValue = "\(Int((treble*100).rounded()))%"

    }

    // 虚拟频率只用于刻度窗，短波源的真频率随台名显示。
    private func frequency(_ index: Double) -> Double {
        81.6 + 0.4 * min(index, 8) + 0.3 * max(0, index - 8)
    }

    private func showDial() {
        let center = nearest
        if printedAt != center {
            let oldBand = printedAt >= 0 ? catalog[printedAt].band : ""
            printedAt = center
            // 只有刚移入窗口的行需要改字，跨过半格时另外六行仍然是同一块刻度片。
            for i in (center - 3)...(center + 3) {
                let row = rows[(i + 7) % 7]
                row.strip.isHidden = !catalog.indices.contains(i)
                guard !row.strip.isHidden, row.strip.tag != i + 1 else { continue }
                row.strip.tag = i + 1
                row.frequency.text = String(format: "%.1f", frequency(Double(i)))
                row.title.text = catalog[i].title
            }
            if oldBand != catalog[center].band {
                genre.text = catalog[center].band.uppercased()
                let digits = String(format: "%02d", band + 1)
                for (label, digit) in zip(bandNumber, digits) where label.text != String(digit) {
                    if let previous = label.text, !UIAccessibility.isReduceMotionEnabled {
                        let roll = CATransition()
                        roll.type = .push
                        roll.subtype = previous < String(digit) ? .fromTop : .fromBottom
                        roll.duration = 0.145
                        label.layer.add(roll, forKey: "digit")
                    }
                    label.text = String(digit)
                }
                controls[.band]?.accessibilityValue = catalog[center].band
                displayControls(false)
            }
            controls[.wheel]?.accessibilityValue = stationName
            controls[.scale]?.accessibilityValue = stationName
        }
        if lastAngle != angle {
            lastAngle = angle
            thumbWell.center = point(103 + 55 * sin(angle), 103 - 55 * cos(angle))
            ring[.wheel]?.transform = CGAffineTransform(rotationAngle: angle)
        }
        if lastOffset != dial {
            lastOffset = dial
            redLine.layer.shadowOpacity = Float(1 - ramp(abs(dial - Double(center)) / 0.31))
            for i in (center - 3)...(center + 3) {
                let offset = Double(i) - dial
                let strip = rows[(i + 7) % 7].strip
                let distance = abs(offset)
                let curvature = UIAccessibility.isReduceMotionEnabled ? 0 : ramp(distance / 2.8)
                strip.center.y = 72 + offset * 30
                let typeScale = CGAffineTransform(scaleX: 1, y: 1 - curvature * 0.15)
                let row = rows[(i + 7) % 7]
                row.frequency.transform = typeScale
                row.title.transform = typeScale
                strip.alpha = 1 - 0.46 * ramp(distance / 2.45)
            }
            let value = Int((frequency(dial) * 100).rounded())
            if value != lastReadout {
                readout.text = String(format: "%.2f", frequency(dial))
                lastReadout = value
            }
        }
        let text: String
        if !power {
            text = state == .interrupted && station == nearest ? "NO SIGNAL" : "OFF"
        } else if abs(dial - Double(nearest)) >= 0.39 {
            text = "FM"
        } else if station != nearest {
            text = "TUNING"
        } else if state == .playing {
            text = "ON AIR"
        } else if state == .suspended {
            text = "PAUSED"
        } else {
            text = "LINKING"
        }
        if text != oldStatus {
            oldStatus = text
            signal.text = text
            controls[.scale]?.accessibilityHint = text
            let lit = text == "ON AIR" || text == "LINKING"
            pilot.layer.removeAnimation(forKey: "acquiring")
            pilot.alpha = lit ? 1 : 0
            if text == "LINKING" && !UIAccessibility.isReduceMotionEnabled {
                let pulse = CABasicAnimation(keyPath: "opacity")
                pulse.fromValue = 0.15
                pulse.toValue = 0.85
                pulse.duration = 0.56
                pulse.autoreverses = true
                pulse.repeatCount = .infinity
                pulse.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
                pilot.layer.add(pulse, forKey: "acquiring")
            }
        }
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        visible = true
        tabBarController?.tabBar.overrideUserInterfaceStyle = .dark
        NotificationCenter.default.addObserver(
            self, selector: #selector(resume), name: UIApplication.didBecomeActiveNotification, object: nil)
        NotificationCenter.default.addObserver(
            self, selector: #selector(suspend), name: UIApplication.willResignActiveNotification, object: nil)
        NotificationCenter.default.addObserver(
            self, selector: #selector(refreshMotion), name: UIAccessibility.reduceMotionStatusDidChangeNotification,
            object: nil)
        NotificationCenter.default.addObserver(
            self, selector: #selector(refreshMotion), name: .NSProcessInfoPowerStateDidChange, object: nil)
        resume()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        visible = false
        tabBarController?.tabBar.overrideUserInterfaceStyle = .unspecified
        NotificationCenter.default.removeObserver(self)
        suspend()
    }

    @objc private func suspend() {
        visible = false
        meterOnly = false
        meterSince = nil
        mix.measure(false)
        feedbackTimer?.invalidate()
        feedbackTimer = nil
        pilot.layer.removeAnimation(forKey: "acquiring")
        oldStatus = ""
        resetFeedback()
        disconnect?.invalidate()
        disconnect = nil
        betweenStations = false
        link?.invalidate()
        link = nil
        if active == .light { illuminated = startValue == 1 }
        if let active { press(active, false) }
        resetKnob?.invalidate()
        resetKnob = nil
        timerPreview = nil
        seeking = false
        hapticsReady = false
        impacts.removeAll()
        haptics?.stop(completionHandler: nil)
        haptics = nil
        active = nil
        target = nil
        speed = 0
        sound.stop()
        approach(-1)
        ahead = -1
        if power {
            if station >= 0 && abs(dial - Double(station)) < 0.4 {
                dial = Double(station)
                adjustMix(1)
            } else {
                power = false
                play(-1)
                setTimer(0)
            }
        }
        remember()
    }

    @objc private func refreshMotion() {
        allowVU = !UIAccessibility.isReduceMotionEnabled && !ProcessInfo.processInfo.isLowPowerModeEnabled
        oldStatus = ""
        lastOffset = -Double.infinity
        wake()
    }

    @objc private func resume() {
        visible = true
        refreshMotion()
        prepareHaptics()
        updateTimer()
        displayTimer(false)
        displayControls(false)
        showDial()
        wake()
    }

    func receive(_ index: Int, _ status: Reception) {
        let different = station != index
        station = index
        state = status
        if different && index >= 0 && requested != index && active == nil && target == nil {
            dial = Double(index)
        }
        if different || status == .connecting { changed = CACurrentMediaTime() }
        requested = index
        power =
            status == .connecting || status == .playing || status == .suspended
            || (index < 0 && betweenStations && power)
        betweenStations = false
        if !power && minutes > 0 { setTimer(0) }
        if power && !visible { adjustMix(1) }
        if !isViewLoaded { return }
        if active == nil { displayControls(true) }
        wake()
    }

    private func adjustMix(_ strength: Double) {
        mix.adjust(volume: volume * volume, low: bass, high: treble, signal: strength)
    }

    private func wake() {
        guard visible else { return }
        if link == nil {
            let clock = CADisplayLink(target: self, selector: #selector(tick))
            clock.preferredFrameRateRange = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
            clock.add(to: .main, forMode: .common)
            link = clock
            frameTime = CACurrentMediaTime()
        } else if let link, link.isPaused || meterOnly {
            if meterOnly {
                link.preferredFrameRateRange = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
                meterOnly = false
            }
            link.isPaused = false
            frameTime = CACurrentMediaTime()
        }
    }

    private func moveDial(_ value: Double) {
        let next = limit(value, 0, Double(catalog.count - 1))
        if value != next {
            if !atLimit { strike(.stop) }
            atLimit = true
            speed = 0
        } else {
            atLimit = false
        }
        if next.rounded() != dial.rounded() { changed = CACurrentMediaTime() }
        angle += (next - dial) / pitch
        dial = next
        wake()
    }

    private func meter(_ now: Double, _ dt: Double, reception: Double, locked: Bool) -> Bool {
        let measuring = locked && allowVU && volume > 0
        if measuring != (meterSince != nil) {
            mix.measure(measuring)
            meterSince = measuring ? now : nil
            levelTarget = 0
            levelTime = 0
        }
        if measuring, let level = mix.takeLevel() {
            // 取曲线压缩后的相对电平。0 VU 对应约 −17 dBFS，+3 VU 在红区右端。
            levelTarget = min(1, 0.8 * pow(level / 0.14, 2.0 / 3.0))
            levelTime = now
        }
        let vu = measuring && now - (meterSince ?? now) > 0.54 && now - levelTime < 0.7
        if vu != (vuScale.alpha == 1) {
            let duration = UIAccessibility.isReduceMotionEnabled ? 0.0 : 0.075
            let outgoing = vu ? tuningScale : vuScale
            let incoming = vu ? vuScale : tuningScale
            let options: UIView.AnimationOptions = [.curveEaseOut, .beginFromCurrentState, .allowUserInteraction]
            UIView.animate(withDuration: duration, delay: 0, options: options) { outgoing.alpha = 0 }
            UIView.animate(withDuration: duration, delay: duration, options: options) { incoming.alpha = 1 }
        }
        let goal = vu ? (now - levelTime < 0.18 ? levelTarget : 0) : reception
        let attack = goal > needle
        let stiffness = vu ? (attack ? 245.0 : 122.0) : 535
        let damping = vu ? (attack ? 24.5 : 21.0) : 34
        let steps = Int(ceil(dt * 240))
        let h = dt / Double(steps)
        for _ in 0..<steps {
            needleSpeed += ((goal - needle) * stiffness - needleSpeed * damping) * h
            needle = limit(needle + needleSpeed * h, -0.018, 1.018)
        }
        let settled =
            UIAccessibility.isReduceMotionEnabled || (abs(needle - goal) < 0.0005 && abs(needleSpeed) < 0.01)
        if settled {
            needle = goal
            needleSpeed = 0
        }
        tuningHand.transform = CGAffineTransform(rotationAngle: (needle - 0.5) * 1.08)
        return settled
    }

    @objc private func tick(_ link: CADisplayLink) {
        let now = link.targetTimestamp
        let dt = limit(now - frameTime, 0.001, 0.05)
        frameTime = now
        if meterOnly {
            _ = meter(now, dt, reception: extended ? 0.95 : 0.9025, locked: true)
            if meterSince == nil { wake() }
            return
        }
        var moving = active == .wheel || active == .scale
        if !moving && target == nil && active != .band {
            let coast = fast ? 10.4 : 15.0
            // 滑行还没结束时就用剩余行程预测落点。空频保留在两个吸附区之间。
            let landing = limit(dial + speed / coast, 0, Double(catalog.count - 1))
            if afc && abs(landing - landing.rounded()) < 0.38 && abs(speed) < 3.2
                && (abs(speed) > 0 || dial != landing.rounded())
            {
                target = landing.rounded()
            } else if abs(speed) > 0.028 {
                let decay = exp(-dt * coast)
                moveDial(dial + speed * (1 - decay) / coast)
                speed *= decay
                moving = true
            } else {
                speed = 0
            }
        }
        if let stop = target {
            // 临界阻尼解析解沿用手指末速度，反向接管时不会跳回起点。
            let error = dial - stop
            let omega = 32.0
            let drift = speed + omega * error
            let decay = exp(-omega * dt)
            let next = (error + dt * drift) * decay
            speed = (speed - omega * dt * drift) * decay
            if UIAccessibility.isReduceMotionEnabled || (abs(next) < 0.0008 && abs(speed) < 0.035) {
                moveDial(stop)
                target = nil
                speed = 0
            } else {
                moveDial(stop + next)
                moving = true
            }
        } else if moving && active != nil && now - previous > 0.06 {
            speed = 0
        }
        let error = abs(dial - Double(nearest))
        let reception = (1 - ramp((error - 0.045) / 0.355)) * (extended ? 1 : 0.95)
        let aligned = station == nearest && state == .playing
        if moving && power && state != .suspended && now - approached > 0.38 {
            let candidate: Int
            if let target {
                candidate = Int(target)
            } else if abs(speed) > 0.12 {
                candidate = Int((dial + limit(speed * 0.28, -1, 1)).rounded())
            } else {
                candidate = nearest
            }
            if candidate != requested && catalog.indices.contains(candidate)
                && (candidate != ahead || now - approached > 5)
            {
                ahead = candidate
                approached = now
                approach(Int32(candidate))
            }
        }
        // 经过台间隙时短暂保留原流，方便回拧。停在空频后只留下本地底噪。
        if power && station >= 0 && state != .suspended && error >= 0.4 {
            if disconnect == nil {
                disconnect = Timer.scheduledTimer(withTimeInterval: 1.5, repeats: false) { [weak self] _ in
                    MainActor.assumeIsolated {
                        guard let self else { return }
                        self.disconnect = nil
                        if self.power && abs(self.dial - self.dial.rounded()) >= 0.4 {
                            self.betweenStations = true
                            self.play(-1)
                        }
                    }
                }
            }
        } else {
            disconnect?.invalidate()
            disconnect = nil
        }
        let strength = power && aligned ? reception : 0
        let age = now - changed
        var pending = false
        if power && state != .suspended && nearest != requested && error < 0.4 {
            if age >= 0.10 && abs(speed) < 4 && (target == nil || target == Double(nearest)) && active != .band {
                ahead = -1
                requested = nearest
                changed = now
                play(Int32(nearest))
            } else {
                pending = true
            }
        }
        let locked = power && error < 0.025 && aligned
        let audible = locked ? 1.0 : strength
        adjustMix(audible)
        let connecting = power && !aligned && state != .suspended && error < 0.40
        let tail = connecting ? 1 - ramp((age - 0.45) / 1.6) : 1
        let quieting = aligned ? audible : 0.74 * reception
        let noise = power && state != .suspended ? (1 - quieting) * tail * volume * volume : 0
        let friction = (active == .volume || active == .bass || active == .treble) && moved && now - previous < 0.05
        sound.tune(
            noise: 0.117 * noise, fringe: 0.048 * noise * reception, speed: friction ? 0.32 : min(abs(speed) / 10, 1))
        let goal = power && state != .suspended ? reception * (aligned ? 0.95 : 0.37) : 0
        let listen = locked && !moving && target == nil && active != .band
        if seeking && !moving && target == nil && active == nil {
            seeking = false
            if power && afc && !atLimit && error < 0.025 && now - lastDetent > 0.12 {
                strike(.capture)
                lastDetent = now
            }
        }
        let settled = meter(now, dt, reception: goal, locked: listen)
        showDial()
        guard
            !moving && !friction && target == nil && !pending && (settled || meterSince != nil)
                && !(connecting && tail > 0)
        else { return }
        if meterSince != nil {
            // 播放时只有表针动。无需以触控帧率重排刻度、写设置或更新混音。
            meterOnly = true
            link.preferredFrameRateRange = CAFrameRateRange(minimum: 24, maximum: 30, preferred: 30)
        } else {
            link.isPaused = true
        }
        if active == nil { remember() }
    }

    private func resetFeedback() {
        readout.text = String(format: "%.2f", frequency(dial))
        dialFeedback.text = "MHz"
    }

    private func feedback(_ part: Part) {
        feedbackTimer?.invalidate()
        switch part {
        case .bass, .treble:
            let value = part == .bass ? bass : treble
            readout.text = String(format: "%+.1f", (value - 0.5) * 18.8)
            dialFeedback.text = part == .bass ? "BASS  dB" : "TREBLE  dB"
        case .volume:
            readout.text = String(format: "%.0f%%", volume * 100)
            dialFeedback.text = "VOLUME"
        default:
            feedbackTimer = nil
            resetFeedback()
            return
        }
        if active == part { return }
        feedbackTimer = Timer.scheduledTimer(withTimeInterval: 0.88, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.feedbackTimer = nil
                self.resetFeedback()
            }
        }
    }

    private func prepareHaptics() {
        guard visible, CHHapticEngine.capabilitiesForHardware().supportsHaptics else { return }
        if haptics == nil {
            guard let engine = try? CHHapticEngine() else { return }
            engine.playsHapticsOnly = true
            engine.isAutoShutdownEnabled = true
            haptics = engine
            engine.stoppedHandler = { [weak self, weak engine] _ in
                Task { @MainActor in
                    guard let self, let engine, self.haptics === engine else { return }
                    self.hapticsReady = false
                }
            }
            engine.resetHandler = { [weak self, weak engine] in
                Task { @MainActor in
                    guard let self, let engine, self.haptics === engine else { return }
                    self.hapticsReady = false
                    self.impacts.removeAll()
                    self.haptics = nil
                    self.prepareHaptics()
                }
            }
        }
        guard let engine = haptics else { return }
        engine.start { [weak self, weak engine] error in
            Task { @MainActor in
                guard error == nil, let self, let engine, self.haptics === engine else { return }
                self.hapticsReady = true
                guard self.impacts.isEmpty else { return }
                for kind in Mechanism.allCases {
                    // 首下是接触，第二下是簧片越过止点或机壳回振。时差与开关各自的声响对应。
                    let taps: [(Double, Float, Float)]
                    switch kind {
                    case .power: taps = [(0, 0.88, 0.48), (0.025, 0.39, 0.86)]
                    case .off: taps = [(0, 0.49, 0.83), (0.024, 0.68, 0.20)]
                    case .lamp: taps = [(0, 0.32, 0.38)]
                    case .spring: taps = [(0, 0.22, 0.88)]
                    case .clutch: taps = [(0, 0.54, 0.83), (0.018, 0.24, 0.45)]
                    case .afc: taps = [(0, 0.46, 0.96)]
                    case .band: taps = [(0, 0.32, 0.42), (0.016, 0.52, 0.85)]
                    case .timer: taps = [(0, 0.47, 0.48)]
                    case .release: taps = [(0, 0.20, 0.78)]
                    case .stop: taps = [(0, 0.74, 0.25)]
                    case .aerial: taps = [(0, 0.22, 0.42), (0.066, 0.53, 0.89)]
                    case .notch: taps = [(0, 0.29, 0.77)]
                    case .capture: taps = [(0, 0.31, 0.22), (0.031, 0.16, 0.64)]
                    }
                    let events = taps.map { time, intensity, sharpness in
                        CHHapticEvent(
                            eventType: .hapticTransient,
                            parameters: [
                                CHHapticEventParameter(parameterID: .hapticIntensity, value: intensity),
                                CHHapticEventParameter(parameterID: .hapticSharpness, value: sharpness),
                            ], relativeTime: time)
                    }
                    guard let pattern = try? CHHapticPattern(events: events, parameters: []) else { continue }
                    self.impacts[kind] = try? engine.makePlayer(with: pattern)
                }
            }
        }
    }

    private func strike(_ action: Mechanism) {
        guard visible else { return }
        let now = CACurrentMediaTime()
        if let lastStrike, lastStrike.kind == action && now - lastStrike.time < 0.055 { return }
        lastStrike = (action, now)
        defer { sound.strike(action) }
        if hapticsReady, let player = impacts[action] {
            do {
                try player.start(atTime: CHHapticTimeImmediate)
                return
            } catch {
                hapticsReady = false
            }
        }
        switch action {
        case .power, .off, .stop: heavy.impactOccurred(intensity: 0.88)
        case .aerial, .clutch, .band: heavy.impactOccurred(intensity: 0.58)
        case .afc, .timer, .lamp: soft.impactOccurred(intensity: 0.65)
        case .spring, .release: soft.impactOccurred(intensity: 0.32)
        case .notch, .capture: detent.selectionChanged()
        }
    }

    private func setTimer(_ value: Int) {
        autoOff?.invalidate()
        autoOff = nil
        minutes = value
        timerKey = value.isMultiple(of: 15) ? value / 15 : nil
        deadline = nil
        if value > 0 {
            let until = Date().addingTimeInterval(Double(value) * 60)
            deadline = until
            let timer = Timer(timeInterval: 60, repeats: true) { [weak self] timer in
                MainActor.assumeIsolated { if let self { self.updateTimer() } else { timer.invalidate() } }
            }
            timer.fireDate = until.addingTimeInterval(-Double(value - 1) * 60)
            RunLoop.main.add(timer, forMode: .common)
            autoOff = timer
        }
        if isViewLoaded { displayTimer(true) }
    }

    private func updateTimer() {
        guard let deadline else { return }
        let left = max(0, Int(ceil((deadline.timeIntervalSinceNow - 0.02) / 60)))
        if left > 0 {
            minutes = left
            displayTimer(false)
        } else {
            setTimer(0)
            if power {
                power = false
                adjustMix(0)
                play(-1)
                if visible {
                    displayControls(true)
                    wake()
                }
            }
        }
    }

    private func selectBand(_ index: Int) {
        guard bands.indices.contains(index), band != index else { return }
        let forward = index > band
        strike(.band)
        target = nil
        speed = 0
        dial = Double(bands[index].lowerBound)
        changed = CACurrentMediaTime()
        if !UIAccessibility.isReduceMotionEnabled {
            let roll = CATransition()
            roll.type = .push
            roll.subtype = forward ? .fromTop : .fromBottom
            roll.duration = 0.17
            roll.timingFunction = CAMediaTimingFunction(name: .easeOut)
            film.layer.add(roll, forKey: "band")
        }
        showDial()
        wake()
    }

    private func jump(to index: Int) {
        let location = Double(min(catalog.count - 1, max(0, index)))
        speed = 0
        seeking = abs(dial - location) > 0.11
        target = location
        changed = CACurrentMediaTime()
        wake()
    }

    fileprivate func activate(_ part: Part) {
        switch part {
        case .power:
            power.toggle()
            strike(power ? .power : .off)
            changed = CACurrentMediaTime()
            if power {
                state = .connecting
                requested = nearest
                adjustMix(0)
                play(Int32(nearest))
            } else {
                requested = -1
                state = .off
                setTimer(0)
                adjustMix(0)
                play(-1)
            }
        case .speed:
            fast.toggle()
            strike(.clutch)
        case .afc:
            afc.toggle()
            strike(.afc)
        case .light:
            illuminated.toggle()
            strike(.lamp)
        case .aerial:
            extended.toggle()
            strike(.aerial)
        case .band:
            selectBand((band + 1) % bands.count)
        case .timer:
            strike(.timer)
            setTimer(((minutes + 14) / 15 + 1) % 5 * 15)
        case .scale, .wheel:
            if !power { activate(.power) } else { jump(to: nearest) }
        case .volume, .bass, .treble:
            adjust(part, 1)
        }
        displayControls(true)
        wake()
    }

    fileprivate func adjust(_ part: Part, _ delta: Int) {
        switch part {
        case .wheel, .scale: jump(to: nearest + delta)
        case .band:
            selectBand(band + delta)
        case .timer:
            strike(.timer)
            setTimer(min(60, max(0, minutes + delta)))
        case .volume: volume = limit(volume + Double(delta) / 20, 0, 1)
        case .bass: bass = limit(bass + Double(delta) / 20, 0, 1)
        case .treble: treble = limit(treble + Double(delta) / 20, 0, 1)
        default: activate(part)
        }
        if part == .volume || part == .bass || part == .treble { strike(.notch) }
        feedback(part)
        displayControls(true)
        wake()
    }

    fileprivate func begin(_ part: Part, _ touch: UITouch) {
        guard active == nil else { return }
        active = part
        if !hapticsReady {
            prepareHaptics()
            heavy.prepare()
            soft.prepare()
        }
        braking = (part == .wheel || part == .scale) && (abs(speed) > 0.45 || target != nil)
        feedback(part)
        began = touch.timestamp
        previous = began
        down = touch.location(in: face)
        last = down
        press(part, true)
        moved = false
        atLimit = false
        didReset = false
        turn = part.rocker ? rockerPosition(part) : 0
        if part.rotary || part == .timer || part == .scale { detent.prepare() }
        if braking { soft.impactOccurred(intensity: 0.31) }
        if part == .band || part == .wheel || part == .scale {
            seeking = false
            speed = 0
            target = nil
        }
        switch part {
        case .volume: startValue = volume
        case .bass: startValue = bass
        case .treble: startValue = treble
        case .band: startValue = Double(band)
        default: break
        }
        if part == .timer {
            timerPreview = Int(limit(((down.x - 132) / 44).rounded(), 0, 4)) * 15
            displayTimer(true)
            strike(.timer)
        }
        if part == .volume || part == .bass || part == .treble {
            let reset = Timer(timeInterval: 0.5, repeats: false) { [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self, self.active == part, !self.moved else { return }
                    self.didReset = true
                    self.startValue = part == .volume ? 0.76 : 0.5
                    if part == .volume { self.volume = self.startValue }
                    if part == .bass { self.bass = self.startValue }
                    if part == .treble { self.treble = self.startValue }
                    self.strike(.notch)
                    self.feedback(part)
                    self.displayControls(true)
                    self.wake()
                }
            }
            resetKnob = reset
            RunLoop.main.add(reset, forMode: .common)
        }
        if part == .light {
            startValue = illuminated ? 1 : 0
            illuminated = down.x - part.center.x >= -12
            turn = rockerPosition(part)
            strike(.lamp)
            displayControls(true)
        }
        wake()
    }

    fileprivate func move(_ part: Part, _ touch: UITouch) {
        guard active == part else { return }
        let p = touch.location(in: face)
        let dt = touch.timestamp - previous
        if dt <= 0 { return }
        if !moved {
            let distance = part == .timer ? abs(p.x - down.x) : hypot(p.x - down.x, p.y - down.y)
            guard distance > (part == .wheel || part == .scale ? 2 : 5) else { return }
            resetKnob?.invalidate()
            resetKnob = nil
            moved = true
        }
        defer {
            last = p
            previous = touch.timestamp
        }
        if part == .aerial {
            aerial.frame.origin.y = limit((extended ? 4 : 78) + p.y - down.y, 4, 78)
            sleeve.frame.origin.y = max(46, aerial.frame.minY + 11)
            return
        }
        if part == .timer, let before = timerPreview {
            let selection = Int(limit(((p.x - 132) * 15 / 44).rounded(), 0, 60))
            guard selection != before else { return }
            timerPreview = selection
            let changedKey = (selection + 7) / 15 != (before + 7) / 15
            displayTimer(changedKey)
            if changedKey {
                strike(.timer)
                lastDetent = touch.timestamp
            } else if (selection % 5 == 0 || abs(selection - before) >= 5) && touch.timestamp - lastDetent > 0.065 {
                detent.selectionChanged()
                lastDetent = touch.timestamp
            }
            return
        }
        if part.rocker {
            // 以手指的实际行程压簧。越过中点才换档，反向必须重新走完行程。
            let vertical = (part == .afc || part == .power) && abs(p.y - down.y) > abs(p.x - down.x)
            let stroke = vertical ? (last.y - p.y) / 14 : (p.x - last.x) / 19
            turn = limit(turn + stroke, -1, 1)
            let side = rockerPosition(part)
            if turn * side < -0.08 {
                activate(part)
                turn = rockerPosition(part)
            } else if abs(turn) < 1 {
                rock(part, side * 0.32 + 0.68 * turn)
            } else if stroke * side > 0 {
                rock(part, side)
            }
            return
        }
        guard part.rotary || part == .scale else { return }
        let c = part.center
        let a = atan2(p.y - c.y, p.x - c.x)
        let b = atan2(last.y - c.y, last.x - c.x)
        let radius = hypot(down.x - c.x, down.y - c.y)
        var delta = atan2(sin(a - b), cos(a - b))
        if radius < (part == .wheel ? 30 : 18) {
            delta = (p.x - last.x + last.y - p.y) / (part == .wheel ? 78 : 60)
        } else if hypot(p.x - c.x, p.y - c.y) < 12 || abs(delta) > 1.3 {
            return
        }
        if part == .wheel || part == .scale {
            if part == .wheel {
                // 反向先消除齿隙，指槽仍跟着手指移动。
                let sign = delta.sign == .minus ? -1.0 : 1.0
                if sign != direction && abs(delta) > 0.0001 {
                    slack = direction == 0 ? 0 : 0.011
                    direction = sign
                }
                let play = min(abs(delta), slack)
                angle += sign * play
                slack -= play
                delta = (delta - sign * play) * pitch
            } else {
                delta = (last.y - p.y) / 30
            }
            let instant = limit(delta / dt, -22, 22)
            speed += (instant - speed) * (1 - exp(-dt * 38))
            let before = dial
            moveDial(dial + delta)
            if abs(dial - Double(nearest)) > 0.11 { seeking = true }
            // 慢扫经过台心时轻点；高速掠过不连震，留出最后的锁台反馈。
            if power && abs(speed) < 5 && abs(dial - Double(nearest)) < 0.04
                && abs(before - Double(nearest)) >= 0.04 && touch.timestamp - lastDetent > 0.14
            {
                detent.selectionChanged()
                lastDetent = touch.timestamp
            }
            return
        }
        turn += delta
        let range = part == .band ? Double(max(1, bands.count - 1)) : 1.0
        let raw = startValue + turn / 4.55 * range
        let value = limit(raw, 0, range)
        if raw != value {
            if !atLimit { strike(.stop) }
            atLimit = true
            turn = (value - startValue) * 4.55 / range
        } else {
            atLimit = false
        }
        switch part {
        case .volume:
            if !atLimit && Int(volume * 10) != Int(value * 10) && touch.timestamp - lastDetent > 0.095 {
                detent.selectionChanged()
                lastDetent = touch.timestamp
            }
            volume = value
        case .bass, .treble:
            let old = part == .bass ? bass : treble
            let center = abs(value - 0.5) < (old == 0.5 ? 0.027 : 0.018)
            if old != 0.5 && (center || (value - 0.5) * (old - 0.5) < 0) && touch.timestamp - lastDetent > 0.08 {
                strike(.notch)
                lastDetent = touch.timestamp
            }
            if part == .bass { bass = center ? 0.5 : value } else { treble = center ? 0.5 : value }
        case .band:
            let i = min(bands.count - 1, Int(value.rounded()))
            selectBand(i)
        default: break
        }
        feedback(part)
        displayControls(false)
        wake()
    }

    fileprivate func end(_ part: Part, _ touch: UITouch, _ cancelled: Bool) {
        guard active == part else { return }
        active = nil
        resetKnob?.invalidate()
        resetKnob = nil
        press(part, false)
        let p = touch.location(in: face)
        let duration = touch.timestamp - began
        defer {
            if part == .volume || part == .bass || part == .treble { feedback(part) }
            wake()
        }
        if part == .light {
            if cancelled || !part.frame.insetBy(dx: -9, dy: -20).contains(p) || (!moved && duration >= 0.35) {
                illuminated = startValue == 1
            } else if !moved && abs(down.x - part.center.x) <= 12 {
                illuminated = startValue == 0
            }
            strike(.spring)
            displayControls(true)
            return
        }
        if part == .timer, let value = timerPreview {
            timerPreview = nil
            if cancelled || !part.frame.insetBy(dx: -9, dy: -24).contains(p) {
                displayTimer(true)
            } else {
                setTimer(value)
            }
            strike(.release)
            return
        }
        if cancelled {
            seeking = false
            speed = 0
            displayControls(true)
            return
        }
        if braking && !moved { return }
        if moved && (part == .wheel || part == .scale) {
            if touch.timestamp - previous > 0.055 || UIAccessibility.isReduceMotionEnabled { speed = 0 }
            return
        }
        if moved && (part == .volume || part == .bass || part == .treble || part == .band) {
            return
        }
        if part == .aerial {
            if moved {
                extended = aerial.frame.minY < 41
                strike(.aerial)
                displayControls(true)
            } else {
                activate(.aerial)
            }
            return
        }
        if moved && part.rocker {
            displayControls(true)
            return
        }
        guard part.frame.insetBy(dx: -9, dy: -9).contains(p) else {
            if part.rocker { displayControls(true) }
            return
        }
        switch part {
        case .scale:
            let i = Int((dial + (p.y - 227) / 30).rounded())
            if (155...299).contains(p.y) && i != nearest { jump(to: i) } else { activate(.scale) }
        case .power, .afc, .speed:
            let side = p.x - part.center.x
            if abs(side) <= 12 || (side > 0) != (rockerPosition(part) > 0) {
                activate(part)
            } else {
                soft.impactOccurred(intensity: 0.25)
                displayControls(true)
            }
        case .volume, .bass, .treble:
            if !didReset { adjust(part, p.x < part.center.x ? -1 : 1) }
        default: activate(part)
        }
    }
}
