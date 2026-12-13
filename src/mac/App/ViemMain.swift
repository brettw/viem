import Foundation
import ViemAppShell
import ViemEditor
import ViemCoreTextProvider

@main
struct ViemMain {
    @MainActor
    static func main() {
        EVStartupPerformance.mark("main")
        EVEditorComposition.install()
        EVStartupPerformance.mark("composition.installed")
        EVApplication.run(prepareCodeStyles: EVEditorComposition.prepareCodeStyles) {
            guard let resources = Bundle.main.resourceURL else { return }
            for failure in EVFontCatalog.registerBundledFonts(in: resources.appendingPathComponent("fonts")) {
                NSLog("Bundled font: %@", failure)
            }
        }
    }
}
