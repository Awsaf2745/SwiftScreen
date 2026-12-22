// Small helpers for test.sh:
//   motion <seconds> <display>   shows a window that changes 60 times a second
//   screens                      lists the displays
//   where                        prints the mouse's position
//   move <x> <y>                 moves the mouse there
//   leave                        presses Control+Option+Q
//   compare <a.png> <b.png>      prints how much they differ, from 0 to 255
import AppKit

let args = Array(CommandLine.arguments.dropFirst())
func number(_ i: Int) -> Double { i < args.count ? Double(args[i]) ?? 0 : 0 }

/// The picture's red, green and blue at 160 by 90.
func small(_ path: String) -> [Int] {
    guard let i = NSImage(contentsOfFile: path)?.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return [] }
    let c = CGContext(data: nil, width: 160, height: 90, bitsPerComponent: 8, bytesPerRow: 640, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                      bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
    c.interpolationQuality = .high
    c.draw(i, in: CGRect(x: 0, y: 0, width: 160, height: 90))
    let d = c.data!.assumingMemoryBound(to: UInt8.self)
    return (0..<160 * 90 * 4).filter { $0 % 4 != 3 }.map { Int(d[$0]) }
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
    let v = NSView(frame: NSRect(x: 0, y: 0, width: 640, height: 360)), square = CALayer()
    v.wantsLayer = true
    v.layer!.backgroundColor = CGColor(srgbRed: 0.1, green: 0.3, blue: 0.5, alpha: 1)
    square.backgroundColor = CGColor(gray: 1, alpha: 1)
    v.layer!.addSublayer(square)
    w.contentView = v
    w.level = .floating
    w.orderFrontRegardless()
    var n = 0
    let t = Timer(timeInterval: 1 / 60, repeats: true) { _ in
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        square.frame = CGRect(x: n * 8 % 560, y: 140, width: 80, height: 80)
        CATransaction.commit()
        n += 1
    }
    RunLoop.main.add(t, forMode: .common)
    DispatchQueue.main.asyncAfter(deadline: .now() + number(1)) {
        print("\(n) changes")
        exit(0)
    }
    app.run()
case "screens":
    var ids = [CGDirectDisplayID](repeating: 0, count: 16), n: UInt32 = 0
    CGGetActiveDisplayList(16, &ids, &n)
    for id in ids[..<Int(n)] {
        let b = CGDisplayBounds(id), m = CGDisplayCopyDisplayMode(id)
        print("display \(Int(b.minX)) \(Int(b.minY)) \(Int(b.width)) \(Int(b.height)) pixels \(m?.pixelWidth ?? 0)x\(m?.pixelHeight ?? 0) hz \(m?.refreshRate ?? 0) vendor \(CGDisplayVendorNumber(id))")
    }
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
    let (a, b) = (small(args[1]), small(args[2]))
    let sum = zip(a, b).map { abs($0 - $1) }.reduce(0, +)
    print(a.isEmpty || a.count != b.count ? 255 : sum / a.count, "range", a.min() ?? 0, a.max() ?? 0)
default:
    print("nothing to do")
}
