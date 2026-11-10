import Foundation
import FoundationModels

/// Maps Apple framework errors onto `ShimError` without binding to one OS's enum.
/// The error surface changed between 26 (`GenerationError`) and 27 (`LanguageModelError`),
/// so we classify on the case name, which both spell consistently enough.
public enum ErrorMapping {
    public static func classify(caseName: String, message: String) -> ShimError {
        let n = caseName.lowercased()
        if n.hasPrefix("exceededcontextwindowsize") || n.hasPrefix("contextsizeexceeded") {
            return .contextWindowExceeded(message)
        }
        if n.hasPrefix("guardrailviolation") || n.hasPrefix("refusal") { return .guardrailViolation(message) }
        if n.hasPrefix("unsupportedguide") || n.hasPrefix("unsupportedgenerationguide") { return .unsupportedSchema(message) }
        if n.hasPrefix("unsupportedlanguageorlocale") { return .unsupportedLanguage(message) }
        if n.hasPrefix("assetsunavailable") { return .modelNotReady(message) }
        if n.hasPrefix("ratelimited") || n.hasPrefix("concurrentrequests") { return .busy(message) }
        if n.hasPrefix("unsupportedcapability") { return .unsupportedCapability(message) }
        if n.hasPrefix("decodingfailure") { return .generationFailed(message) }
        return .generationFailed(message)
    }

    /// Case name from an enum value: "guardrailViolation(...)" -> "guardrailViolation".
    public static func caseName(of error: Error) -> String {
        // Enums with payloads expose the case as the first child label; their description may be the message text.
        let m = Mirror(reflecting: error)
        if m.displayStyle == .enum, let l = m.children.first?.label { return l }
        let d = String(describing: error)
        if let i = d.firstIndex(where: { $0 == "(" || $0 == " " }) { return String(d[..<i]) }
        return d
    }

    public static func map(_ error: Error) -> ShimError {
        if let e = error as? ShimError { return e }
        var base = error
        // Unwrap a tool-call wrapper to the real failure.
        if let t = error as? LanguageModelSession.ToolCallError { base = t.underlyingError }
        if #available(macOS 27.0, iOS 27.0, *), let e = base as? LanguageModelError {
            let m = e.errorDescription ?? "\(e)"
            switch e {
            case .contextSizeExceeded: return .contextWindowExceeded(m)
            case .guardrailViolation, .refusal: return .guardrailViolation(m)
            case .rateLimited: return .busy(m)
            case .unsupportedCapability: return .unsupportedCapability(m)
            case .unsupportedGenerationGuide: return .unsupportedSchema(m)
            case .unsupportedLanguageOrLocale: return .unsupportedLanguage(m)
            case .timeout: return .generationFailed(m)
            default: break
            }
        }
        if let g = base as? LanguageModelSession.GenerationError {   // OS 26 spelling
            return classify(caseName: caseName(of: g), message: g.errorDescription ?? "\(g)")
        }
        let desc = String(describing: error)
        let message = (error as? LocalizedError)?.errorDescription ?? desc
        // ModelManagerError 1008 is the "available but not ready" case apple-fm documented.
        if desc.contains("1008") || desc.lowercased().contains("modelnotready") { return .modelNotReady(message) }
        return classify(caseName: caseName(of: base), message: message)
    }
}
