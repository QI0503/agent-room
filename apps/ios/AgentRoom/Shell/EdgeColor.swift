import UIKit

/// 页面最上面、最下面一行的底色（注入的脚本用画布读出来的 sRGB，0 到 255）。
struct EdgeColor: Equatable, Sendable {
    let red: Int
    let green: Int
    let blue: Int

    init?(components: [Int]) {
        guard components.count >= 3 else { return nil }
        let clamped = components.prefix(3).map { min(max($0, 0), 255) }
        if components.count >= 4, components[3] < 250 { return nil }
        red = clamped[0]
        green = clamped[1]
        blue = clamped[2]
    }

    init(red: Int, green: Int, blue: Int) {
        self.red = red
        self.green = green
        self.blue = blue
    }

    /// WCAG 的相对亮度。
    var relativeLuminance: Double {
        func channel(_ value: Int) -> Double {
            let srgb = Double(value) / 255
            return srgb <= 0.039_28 ? srgb / 12.92 : pow((srgb + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue)
    }

    /// 底色深的时候状态栏用白字。分界取白字黑字对比度相等的那一点（亮度约 0.179）。
    var prefersLightContent: Bool { relativeLuminance < 0.179 }

    var uiColor: UIColor {
        UIColor(red: CGFloat(red) / 255, green: CGFloat(green) / 255, blue: CGFloat(blue) / 255, alpha: 1)
    }
}
