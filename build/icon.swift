// Draws the app icon (dark rounded square, white dumbbell, green check) as a 1024 px PNG.
// Usage: swift icon.swift <out.png>   (package.sh turns it into AppIcon.icns)
import AppKit

let s: CGFloat = 1024
let img = NSImage(size: NSSize(width: s, height: s), flipped: false) { _ in
    NSGradient(starting: NSColor(calibratedRed: 0.20, green: 0.22, blue: 0.30, alpha: 1),
               ending: NSColor(calibratedRed: 0.07, green: 0.08, blue: 0.12, alpha: 1))!
        .draw(in: NSBezierPath(roundedRect: NSRect(x: 100, y: 100, width: 824, height: 824), xRadius: 185, yRadius: 185), angle: -90)
    func symbol(_ name: String, _ pt: CGFloat, _ colors: [NSColor]) -> NSImage {
        NSImage(systemSymbolName: name, accessibilityDescription: nil)!
            .withSymbolConfiguration(.init(pointSize: pt, weight: .semibold).applying(.init(paletteColors: colors)))!
    }
    let d = symbol("dumbbell.fill", 330, [.white])
    d.draw(in: NSRect(x: (s - d.size.width) / 2 - 40, y: (s - d.size.height) / 2 + 40, width: d.size.width, height: d.size.height))
    let c = symbol("checkmark.circle.fill", 190, [.white, .systemGreen])
    c.draw(in: NSRect(x: 600, y: 190, width: c.size.width, height: c.size.height))
    return true
}
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(s), pixelsHigh: Int(s), bitsPerSample: 8, samplesPerPixel: 4,
                           hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
rep.size = NSSize(width: s, height: s)
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
img.draw(in: NSRect(x: 0, y: 0, width: s, height: s))
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
