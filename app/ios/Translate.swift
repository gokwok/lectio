import SwiftUI
import Translation
import UIKit

// Translation.framework only offers its system sheet to SwiftUI, so the reader hosts an empty view that presents it.
private struct TranslateHost: View {
    let text: String
    let done: () -> Void
    @State private var shown = false

    var body: some View {
        Color.clear
            .translationPresentation(isPresented: $shown, text: text)
            .onAppear { shown = true }
            .onChange(of: shown) { if !shown { done() } }
    }
}

@_cdecl("lectio_translate")
public func lectioTranslate(_ text: UnsafePointer<CChar>, _ parent: UnsafeMutableRawPointer) {
    let parent = Unmanaged<UIViewController>.fromOpaque(parent).takeUnretainedValue()
    var host: UIHostingController<TranslateHost>?
    host = UIHostingController(rootView: TranslateHost(text: String(cString: text)) {
        host?.willMove(toParent: nil)
        host?.view.removeFromSuperview()
        host?.removeFromParent()
        host = nil
    })
    guard let host else { return }
    host.view.backgroundColor = .clear
    host.view.isUserInteractionEnabled = false
    host.view.frame = .zero
    parent.addChild(host)
    parent.view.addSubview(host.view)
    host.didMove(toParent: parent)
}
