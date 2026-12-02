// Draws HjDesk's app icon at 1024 pixels to the PNG path given: a ticket whose
// branch forks off the main line, on Apple's icon grid. make-icon.sh turns it into
// HjDesk.icns.
import AppKit

let size: CGFloat = 1024
let out = URL(fileURLWithPath: CommandLine.arguments[1])
let space = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: Int(size), height: Int(size), bitsPerComponent: 8, bytesPerRow: 0, space: space,
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
func rgb(_ hex: UInt32, _ alpha: CGFloat = 1) -> CGColor {
    CGColor(srgbRed: CGFloat((hex >> 16) & 0xff) / 255, green: CGFloat((hex >> 8) & 0xff) / 255, blue: CGFloat(hex & 0xff) / 255, alpha: alpha)
}

// The body: 824 points square with Apple's corner, under a soft shadow.
let body = CGRect(x: 100, y: 100, width: 824, height: 824)
let shape = CGPath(roundedRect: body, cornerWidth: 185, cornerHeight: 185, transform: nil)
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -12), blur: 28, color: rgb(0x000000, 0.35))
ctx.addPath(shape)
ctx.setFillColor(rgb(0x14163A))
ctx.fillPath()
ctx.restoreGState()
ctx.saveGState()
ctx.addPath(shape)
ctx.clip()
let fill = CGGradient(colorsSpace: space, colors: [rgb(0x3A3F9E), rgb(0x161942)] as CFArray, locations: [0, 1])!
ctx.drawLinearGradient(fill, start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])
ctx.restoreGState()

// The main line and the branch that forks off it to the work.
let line = rgb(0xFFFFFF, 0.92)
ctx.setLineCap(.round)
ctx.setLineWidth(46)
ctx.setStrokeColor(line)
ctx.move(to: CGPoint(x: 390, y: 250))
ctx.addLine(to: CGPoint(x: 390, y: 774))
ctx.strokePath()
ctx.move(to: CGPoint(x: 390, y: 380))
ctx.addCurve(to: CGPoint(x: 634, y: 640), control1: CGPoint(x: 390, y: 540), control2: CGPoint(x: 634, y: 470))
ctx.strokePath()

func dot(_ center: CGPoint, _ radius: CGFloat, _ color: CGColor) {
    ctx.setFillColor(color)
    ctx.fillEllipse(in: CGRect(x: center.x - radius, y: center.y - radius, width: radius * 2, height: radius * 2))
}
dot(CGPoint(x: 390, y: 250), 58, line)
dot(CGPoint(x: 390, y: 774), 58, line)

// The ticket the branch was made for: a tag with a notch on each side.
let tag = CGRect(x: 548, y: 612, width: 200, height: 136)
ctx.saveGState()
// Everything but the notches, so the body shows through them.
ctx.addRect(CGRect(x: 0, y: 0, width: size, height: size))
for x in [tag.minX, tag.maxX] {
    ctx.addEllipse(in: CGRect(x: x - 22, y: tag.midY - 22, width: 44, height: 44))
}
ctx.clip(using: .evenOdd)
ctx.addPath(CGPath(roundedRect: tag, cornerWidth: 26, cornerHeight: 26, transform: nil))
ctx.setFillColor(rgb(0xFFB547))
ctx.fillPath()
ctx.restoreGState()
ctx.setLineWidth(14)
ctx.setStrokeColor(rgb(0x161942, 0.55))
ctx.setLineDash(phase: 0, lengths: [18, 16])
ctx.move(to: CGPoint(x: tag.minX + 70, y: tag.minY + 26))
ctx.addLine(to: CGPoint(x: tag.minX + 70, y: tag.maxY - 26))
ctx.strokePath()

let image = ctx.makeImage()!
let dest = CGImageDestinationCreateWithURL(out as CFURL, "public.png" as CFString, 1, nil)!
CGImageDestinationAddImage(dest, image, nil)
guard CGImageDestinationFinalize(dest) else { fatalError("could not write \(out.path)") }
