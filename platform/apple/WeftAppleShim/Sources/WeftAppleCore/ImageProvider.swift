import Foundation
import Vision
import CoreGraphics

/// `image.*` capabilities. Describe and label-constrained classify go through the
/// language model's image input (OS 27+); OCR and open-vocabulary classify use
/// the Vision framework, which has been on-device for years and needs no model assets.
public final class AppleImageProvider: ImageAnalyzing, @unchecked Sendable {
    private let text: AppleTextProvider
    public init(text: AppleTextProvider) { self.text = text }

    public var capabilities: [Capability] { [.imageDescribe, .imageClassify, .imageOCR] }

    public func health(deep: Bool) async -> [CapabilityHealth] {
        var out: [CapabilityHealth] = []
        // Vision half: run a real tiny request on a blank bitmap.
        let t0 = Date()
        var vision = CapabilityHealth(capability: .imageOCR, ready: true, state: "ready")
        if deep {
            do {
                let blank = try Self.blankImage()
                _ = try await RecognizeTextRequest().perform(on: blank)
                vision.probeMillis = Date().timeIntervalSince(t0) * 1000
            } catch { vision = CapabilityHealth(capability: .imageOCR, ready: false, state: "probe_failed", detail: "\(error)") }
        } else { vision.state = "not_probed"; vision.ready = false }
        out.append(vision)
        var cls = vision; cls.capability = .imageClassify
        cls.info["open_vocabulary"] = "vision"
        out.append(cls)
        // FM image half.
        var d = await text.textHealth(deep: deep)
        d.capability = .imageDescribe
        if #available(macOS 27.0, iOS 27.0, *) {} else {
            d.ready = false; d.state = "os_too_old"; d.detail = "image input to the language model needs OS 27"
        }
        out.append(d)
        return out
    }

    static func blankImage() throws -> CGImage {
        let cs = CGColorSpaceCreateDeviceRGB()
        guard let ctx = CGContext(data: nil, width: 64, height: 64, bitsPerComponent: 8, bytesPerRow: 0, space: cs,
                                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
              let img = ctx.makeImage() else { throw ShimError.generationFailed("could not make probe image") }
        return img
    }

    public func describe(image: Data, prompt: String?) async throws -> String {
        let q = prompt ?? "Describe this image in one or two sentences."
        let r = try await text.generate(TextRequest(turns: [ChatTurn(role: .user, text: q, images: [image])]))
        return r.text
    }

    public func classify(image: Data, labels: [String]?, topK: Int) async throws -> [ImageLabel] {
        if let labels, !labels.isEmpty {
            let schema = JSONValue.object([
                "type": .string("object"),
                "properties": .object(["label": .object(["type": .string("string"),
                                                         "enum": .array(labels.map { .string($0) })])]),
                "required": .array([.string("label")]),
            ])
            let q = "Classify the image. Choose exactly one label from the allowed list."
            let r = try await text.generate(TextRequest(turns: [ChatTurn(role: .user, text: q, images: [image])],
                                                       schema: schema, schemaName: "ImageClass"))
            guard let l = (try? JSONValue.parse(r.text))?["label"]?.stringValue else {
                throw ShimError.generationFailed("classification output was not valid JSON")
            }
            return [ImageLabel(label: l)]
        }
        let cg = try ImageDecoding.cgImage(from: image)
        do {
            let obs = try await ClassifyImageRequest().perform(on: cg)
            return obs.sorted { $0.confidence > $1.confidence }.prefix(max(1, topK))
                .map { ImageLabel(label: $0.identifier, confidence: Double($0.confidence)) }
        } catch { throw ShimError.generationFailed("vision classify failed: \(error)") }
    }

    public func ocr(image: Data, languages: [String]?) async throws -> [OCRLine] {
        let cg = try ImageDecoding.cgImage(from: image)
        var req = RecognizeTextRequest()
        req.recognitionLevel = .accurate
        req.automaticallyDetectsLanguage = true
        if let languages, !languages.isEmpty { req.recognitionLanguages = languages.map { Locale.Language(identifier: $0) } }
        do {
            let obs = try await req.perform(on: cg)
            return obs.compactMap { o in o.topCandidates(1).first.map { OCRLine(text: $0.string, confidence: Double($0.confidence)) } }
        } catch { throw ShimError.generationFailed("vision ocr failed: \(error)") }
    }
}
