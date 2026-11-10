import Foundation

/// Aggregates the providers and answers `/v1/capabilities` and `/health`.
public final class Shim: @unchecked Sendable {
    public let text: AppleTextProvider
    public let image: AppleImageProvider
    public let audio: AppleAudioProvider

    public init(maxConcurrency: Int = 2) {
        text = AppleTextProvider(maxConcurrency: maxConcurrency)
        image = AppleImageProvider(text: text)
        audio = AppleAudioProvider(maxConcurrency: maxConcurrency)
    }

    public func health(deep: Bool) async -> [CapabilityHealth] {
        async let t = text.health(deep: deep)
        async let i = image.health(deep: deep)
        async let a = audio.health(deep: deep)
        return await t + i + a
    }

    public struct Report: Codable, Sendable {
        public var shim = "weft-apple-shim"
        public var version = "0.1.0"
        public var provenance: Provenance
        public var capabilities: [CapabilityHealth]
        public var ready: Bool
    }

    public func report(deep: Bool) async -> Report {
        let h = await health(deep: deep)
        return Report(provenance: .current(modelVariant: text.variantString()), capabilities: h, ready: h.contains { $0.ready })
    }
}
