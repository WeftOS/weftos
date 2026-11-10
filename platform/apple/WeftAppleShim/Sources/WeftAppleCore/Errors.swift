import Foundation

/// Stable error taxonomy. `code` is what routers act on; `httpStatus` is the
/// loopback server's mapping. Names follow the failure modes seen on-device
/// (apple-fm documented modelNotReady-while-"available", guardrail refusals,
/// context overflow); the type is our own.
public enum ShimError: Error, Sendable, Equatable {
    case invalidRequest(String)
    case unsupportedSchema(String)
    case contextWindowExceeded(String)
    case guardrailViolation(String)
    case deviceNotEligible(String)
    case appleIntelligenceNotEnabled(String)
    case modelNotReady(String)
    case assetsNotInstalled(String)
    case permissionDenied(String)
    case unsupportedCapability(String)
    case unsupportedLanguage(String)
    case busy(String)
    case generationFailed(String)

    public var code: String {
        switch self {
        case .invalidRequest: return "invalid_request"
        case .unsupportedSchema: return "unsupported_schema"
        case .contextWindowExceeded: return "context_window_exceeded"
        case .guardrailViolation: return "guardrail_violation"
        case .deviceNotEligible: return "device_not_eligible"
        case .appleIntelligenceNotEnabled: return "apple_intelligence_not_enabled"
        case .modelNotReady: return "model_not_ready"
        case .assetsNotInstalled: return "assets_not_installed"
        case .permissionDenied: return "permission_denied"
        case .unsupportedCapability: return "unsupported_capability"
        case .unsupportedLanguage: return "unsupported_language"
        case .busy: return "busy"
        case .generationFailed: return "generation_failed"
        }
    }

    public var message: String {
        switch self {
        case .invalidRequest(let m), .unsupportedSchema(let m), .contextWindowExceeded(let m),
             .guardrailViolation(let m), .deviceNotEligible(let m), .appleIntelligenceNotEnabled(let m),
             .modelNotReady(let m), .assetsNotInstalled(let m), .permissionDenied(let m),
             .unsupportedCapability(let m), .unsupportedLanguage(let m), .busy(let m), .generationFailed(let m):
            return m
        }
    }

    public var httpStatus: Int {
        switch self {
        case .invalidRequest, .unsupportedSchema, .contextWindowExceeded, .unsupportedLanguage: return 400
        case .permissionDenied: return 403
        case .guardrailViolation: return 422
        case .busy: return 429
        case .unsupportedCapability: return 501
        case .deviceNotEligible, .appleIntelligenceNotEnabled, .modelNotReady, .assetsNotInstalled: return 503
        case .generationFailed: return 500
        }
    }
}
