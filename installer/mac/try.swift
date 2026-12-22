// Small helpers for test.sh:
//   motion <seconds> <display>   shows a window that changes as often as the display can
//   screens                      lists the displays
//   mode <width> <height>        changes the main display's resolution
//   where                        prints the mouse's position
//   move <x> <y>                 moves the mouse there
//   leave                        presses Control+Option+Q
//   compare <a.png> <b.png>      prints how much they differ, from 0 to 255; b is
//                                expected in the middle of a, as large as it fits
import AppKit

let args = Array(CommandLine.arguments.dropFirst())
func number(_ i: Int) -> Double { i < args.count ? Double(args[i]) ?? 0 : 0 }

func load(_ path: String) -> CGImage? {
    NSImage(contentsOfFile: path)?.cgImage(forProposedRect: nil, context: nil, hints: nil)
}

/// The middle of a picture in the given shape, as large as it fits.
func middle(_ i: CGImage, like b: CGImage) -> CGImage {
    let k = min(Double(i.width) / Double(b.width), Double(i.height) / Double(b.height))
    let (w, h) = (Double(b.width) * k, Double(b.height) * k)
    return i.cropping(to: CGRect(x: (Double(i.width) - w) / 2, y: (Double(i.height) - h) / 2, width: w, height: h).integral)!
}

/// Its red, green and blue at 160 by 90.
func small(_ i: CGImage) -> [Int] {
    let c = CGContext(data: nil, width: 160, height: 90, bitsPerComponent: 8, bytesPerRow: 640, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                      bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
    c.interpolationQuality = .high
    c.draw(i, in: CGRect(x: 0, y: 0, width: 160, height: 90))
    let d = c.data!.assumingMemoryBound(to: UInt8.self)
    return (0..<160 * 90 * 4).filter { $0 % 4 != 3 }.map { Int(d[$0]) }
}

/// Moves a square, as many apps draw: in the rhythm of the display.
class Mover: NSObject {
    let square = CALayer()
    var n = 0, all = 0
    @objc func step() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        square.frame = CGRect(x: all * 8 % 560, y: 140, width: 80, height: 80)
        CATransaction.commit()
        n += 1
        all += 1
    }
}

func post(_ e: CGEvent?) {
    e?.post(tap: .cghidEventTap)
    usleep(60000)
}

switch args.first {
case "motion":
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    let screens = NSScreen.screens
    let f = screens[min(max(Int(number(2)), 1), screens.count) - 1].frame
    let w = NSWindow(contentRect: NSRect(x: f.minX + 40, y: f.maxY - 440, width: 640, height: 360), styleMask: .borderless, backing: .buffered, defer: false)
    let v = NSView(frame: NSRect(x: 0, y: 0, width: 640, height: 360)), m = Mover()
    v.wantsLayer = true
    v.layer!.backgroundColor = CGColor(srgbRed: 0.1, green: 0.3, blue: 0.5, alpha: 1)
    m.square.backgroundColor = CGColor(gray: 1, alpha: 1)
    v.layer!.addSublayer(m.square)
    w.contentView = v
    w.level = .floating
    w.orderFrontRegardless()
    if #available(macOS 14, *) {
        v.displayLink(target: m, selector: #selector(Mover.step)).add(to: .main, forMode: .common)
    } else {
        RunLoop.main.add(Timer(timeInterval: 1 / 60, repeats: true) { _ in m.step() }, forMode: .common)
    }
    RunLoop.main.add(Timer(timeInterval: 1, repeats: true) { _ in
        print("\(m.n) changes a second")
        fflush(stdout)
        m.n = 0
    }, forMode: .common)
    DispatchQueue.main.asyncAfter(deadline: .now() + number(1)) { exit(0) }
    app.run()
case "screens":
    var ids = [CGDirectDisplayID](repeating: 0, count: 16), n: UInt32 = 0
    CGGetActiveDisplayList(16, &ids, &n)
    for id in ids[..<Int(n)] {
        let b = CGDisplayBounds(id), m = CGDisplayCopyDisplayMode(id)
        print("display \(Int(b.minX)) \(Int(b.minY)) \(Int(b.width)) \(Int(b.height)) pixels \(m?.pixelWidth ?? 0)x\(m?.pixelHeight ?? 0) hz \(m?.refreshRate ?? 0) vendor \(CGDisplayVendorNumber(id))")
    }
case "mode":
    let d = CGMainDisplayID(), all = CGDisplayCopyAllDisplayModes(d, nil) as? [CGDisplayMode] ?? []
    guard let m = all.first(where: { $0.pixelWidth == Int(number(1)) && $0.pixelHeight == Int(number(2)) }) else {
        print("the display doesn't have that resolution")
        exit(1)
    }
    var c: CGDisplayConfigRef?
    CGBeginDisplayConfiguration(&c)
    CGConfigureDisplayWithDisplayMode(c, d, m, nil)
    exit(CGCompleteDisplayConfiguration(c, .forSession) == .success ? 0 : 1)
case "where":
    let p = CGEvent(source: nil)!.location
    print(Int(p.x), Int(p.y))
case "move":
    let p = CGPoint(x: number(1), y: number(2))
    for d in [30.0, 15, 0] {
        post(CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: CGPoint(x: p.x - d, y: p.y), mouseButton: .left))
    }
case "leave":
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: nil, virtualKey: 0x0c, keyDown: down)
        e?.flags = [.maskControl, .maskAlternate]
        post(e)
    }
case "compare":
    guard let one = load(args[1]), let two = load(args[2]) else {
        print("255 without a picture")
        break
    }
    let (a, b) = (small(middle(one, like: two)), small(two))
    print(zip(a, b).map { abs($0 - $1) }.reduce(0, +) / a.count, "range", a.min()!, a.max()!)
default:
    print("nothing to do")
}
