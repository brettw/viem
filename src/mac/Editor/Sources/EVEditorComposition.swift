import ViemAppShell
import Foundation
import CViemCore

@MainActor
public enum EVEditorComposition {
    public static func prepareCodeStyles(configuration: EVConfigurationStore) {
        EVCodeStyleSession.prepareForLaunch(configuration: configuration)
    }

    public static func install() {
        EVLaunchArguments.parse = EVCoreLaunchArguments.parse
        EVCoreArgumentListPolicy.install()
        EVEditingPreferences.editVisibleWhitespaceStyle = { configuration in
            EVStyleEditorCoordinator.shared.showCode(configuration: configuration,
                preferredStyle: .visibleWhitespace, sender: nil)
        }
        EVEditingPreferences.validateWhitespacePresentation = { options in
            guard let data = try? JSONEncoder().encode(options) else { return "Invalid visible whitespace settings." }
            let status = data.withUnsafeBytes { raw in
                viem_validate_whitespace_presentation(raw.bindMemory(to: UInt8.self).baseAddress, UInt64(raw.count))
            }
            return status == UInt32(VIEM_STATUS_OK) ? nil : "Visible whitespace markers must be printable characters occupying one column, with a valid character style."
        }
        EVFrontendRegistry.install(openingFile: { data, url, nativeType in
            let configuration = EVConfigurationStore.shared
            let type = EVDocument.defaultOpeningType(for: url, nativeType: nativeType,
                markdownFormattedView: configuration.markdownFormattedView)
            return try EVCoreDocumentBackend(opening: data, typeName: type, filename: url.path,
                allowAutomaticCode: EVDocument.sourceFormat(forTypeName: type) == .plainText, configuration: configuration)
        }) {
            EVCoreDocumentBackend()
        }
    }
}
