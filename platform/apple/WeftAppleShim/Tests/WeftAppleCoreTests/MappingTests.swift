import Testing
import Foundation
@testable import WeftAppleCore
@testable import WeftAppleServer

let onePixelPNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="

@Suite struct ErrorMappingTests {
    @Test func classifiesCaseNames() {
        #expect(ErrorMapping.classify(caseName: "exceededContextWindowSize", message: "m").code == "context_window_exceeded")
        #expect(ErrorMapping.classify(caseName: "contextSizeExceeded", message: "m").code == "context_window_exceeded")
        #expect(ErrorMapping.classify(caseName: "guardrailViolation", message: "m").httpStatus == 422)
        #expect(ErrorMapping.classify(caseName: "refusal", message: "m").code == "guardrail_violation")
        #expect(ErrorMapping.classify(caseName: "unsupportedGuide", message: "m").code == "unsupported_schema")
        #expect(ErrorMapping.classify(caseName: "assetsUnavailable", message: "m").code == "model_not_ready")
        #expect(ErrorMapping.classify(caseName: "weird", message: "m").code == "generation_failed")
    }
    /// Regression: on-device the guardrail error's description is the message text, not the case name.
    @Test func caseNameComesFromEnumLabelNotDescription() {
        enum Fake: Error, CustomStringConvertible {
            case guardrailViolation(String)
            var description: String { "Detected content likely to be unsafe" }
        }
        #expect(ErrorMapping.caseName(of: Fake.guardrailViolation("x")) == "guardrailViolation")
        #expect(ErrorMapping.map(Fake.guardrailViolation("x")).code == "guardrail_violation")
    }
    @Test func modelNotReady1008() {
        struct E: Error, CustomStringConvertible { var description: String { "ModelManagerError 1008" } }
        #expect(ErrorMapping.map(E()).code == "model_not_ready")
    }
    @Test func statusCodes() {
        #expect(ShimError.invalidRequest("x").httpStatus == 400)
        #expect(ShimError.deviceNotEligible("x").httpStatus == 503)
        #expect(ShimError.busy("x").httpStatus == 429)
    }
}

@Suite struct SchemaMapperTests {
    func obj(_ s: String) throws -> JSONValue { try JSONValue.parse(s) }
    @Test func buildsSupportedSchema() throws {
        var m = SchemaMapper()
        _ = try m.build(try obj(#"{"type":"object","properties":{"label":{"type":"string","enum":["a","b"]},"n":{"type":"integer","minimum":1,"maximum":5},"tags":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":3},"ok":{"type":"boolean"}},"required":["label"]}"#))
    }
    @Test func rejectsUnenforceable() throws {
        for bad in [#"{"type":"string","pattern":"^a"}"#, ##"{"$ref":"#/x"}"##, #"{"oneOf":[{"type":"string"}]}"#,
                    #"{"type":["string","null"]}"#, #"{"enum":[1,2]}"#, #"{"type":"object","properties":{"a":{"anyOf":[]}}}"#] {
            var m = SchemaMapper()
            #expect(throws: Error.self) { _ = try m.build(try obj(bad)) }
        }
    }
    @Test func advisoryKeywordsWarn() throws {
        var m = SchemaMapper()
        _ = try m.build(try obj(#"{"type":"object","properties":{"s":{"type":"string","minLength":3}}}"#))
        #expect(m.warnings.contains { $0.contains("minLength") })
    }
}

@Suite struct OpenAIMappingTests {
    func p(_ s: String) throws -> OpenAIMapping.ChatParams { try OpenAIMapping.chatParams(try JSONValue.parse(s)) }
    @Test func basicChat() throws {
        let r = try p(#"{"model":"x","messages":[{"role":"system","content":"s"},{"role":"user","content":"hi"}],"max_tokens":9,"temperature":0.2,"top_p":1}"#)
        #expect(r.request.turns.count == 2 && r.request.maxTokens == 9 && r.request.temperature == 0.2)
        #expect(r.ignored == ["top_p"] && !r.stream)
    }
    @Test func imagePart() throws {
        let r = try p(#"{"messages":[{"role":"user","content":[{"type":"text","text":"what"},{"type":"image_url","image_url":{"url":"data:image/png;base64,"# + onePixelPNG + #""}}]}]}"#)
        #expect(r.request.turns[0].images.count == 1 && r.request.turns[0].text == "what")
    }
    @Test func remoteImageRefused() {
        #expect(throws: Error.self) { _ = try self.p(#"{"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"https://example.com/a.png"}}]}]}"#) }
        #expect(throws: Error.self) { _ = try self.p(#"{"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"file:///etc/passwd"}}]}]}"#) }
    }
    @Test func jsonSchemaFormat() throws {
        let r = try p(#"{"messages":[{"role":"user","content":"x"}],"response_format":{"type":"json_schema","json_schema":{"name":"n","schema":{"type":"object"}}}}"#)
        #expect(r.request.schema != nil && r.request.schemaName == "n")
    }
    @Test func rejections() {
        #expect(throws: Error.self) { _ = try self.p(#"{"messages":[]}"#) }
        #expect(throws: Error.self) { _ = try self.p(#"{"messages":[{"role":"user","content":"x"}],"n":2}"#) }
        #expect(throws: Error.self) { _ = try self.p(#"{"messages":[{"role":"wizard","content":"x"}]}"#) }
        #expect(throws: Error.self) { _ = try self.p(#"{"messages":[{"role":"user","content":"x"}],"response_format":{"type":"yaml"}}"#) }
    }
    @Test func toolsMapAndLimit() throws {
        let r = try p(#"{"messages":[{"role":"user","content":"x"}],"tools":[{"type":"function","function":{"name":"f","description":"d","parameters":{"type":"object"}}}]}"#)
        #expect(r.request.tools.first?.name == "f")
        let six = (0..<6).map { #"{"type":"function","function":{"name":"f\#($0)"}}"# }.joined(separator: ",")
        #expect(throws: Error.self) { _ = try self.p(#"{"messages":[{"role":"user","content":"x"}],"tools":["# + six + "]}") }
    }
    @Test func completionShape() throws {
        let t = TextResult(text: "hi", provenance: Provenance(osVersion: "27.0.1", osBuild: "B"), promptTokens: 3, completionTokens: 2)
        let j = OpenAIMapping.completionJSON(t, model: "m", ignored: [])
        #expect(j["choices"]?.arrayValue?.first?["message"]?["content"]?.stringValue == "hi")
        #expect(j["usage"]?["total_tokens"]?.intValue == 5 && j["x_weft"]?["os_build"]?.stringValue == "B")
        let tc = TextResult(text: "", toolCalls: [ToolCallResult(id: "c", name: "f", argumentsJSON: "{}")], provenance: t.provenance)
        #expect(OpenAIMapping.completionJSON(tc, model: "m", ignored: [])["choices"]?.arrayValue?.first?["finish_reason"]?.stringValue == "tool_calls")
    }
    @Test func flattening() {
        let (sys, prompt, imgs) = PromptFlattening.flatten([ChatTurn(role: .system, text: "S"), ChatTurn(role: .user, text: "a"),
            ChatTurn(role: .assistant, text: "b"), ChatTurn(role: .user, text: "c", images: [Data([1])])])
        #expect(sys == "S" && prompt == "User: a\nAssistant: b\nUser: c" && imgs.count == 1)
    }
}

@Suite struct HTTPTests {
    @Test func parsesSplitRequest() throws {
        var p = HTTPRequestParser()
        #expect(try p.append(Data("POST /v1/x HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Le".utf8)) == .needMore)
        #expect(try p.append(Data("ngth: 5\r\n\r\nhe".utf8)) == .needMore)
        #expect(try p.append(Data("llo".utf8)) == .complete)
        let r = p.request()
        #expect(r?.method == "POST" && r?.path == "/v1/x" && r?.body == Data("hello".utf8) && r?.headers["host"] == "127.0.0.1")
    }
    @Test func rejects() {
        var p = HTTPRequestParser(maxBodyBytes: 10)
        #expect(throws: Error.self) { _ = try p.append(Data("POST / HTTP/1.1\r\nContent-Length: 11\r\n\r\n".utf8)) }
        var q = HTTPRequestParser()
        #expect(throws: Error.self) { _ = try q.append(Data("POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n".utf8)) }
        var g = HTTPRequestParser()
        #expect(throws: Error.self) { _ = try g.append(Data("garbage\r\n\r\n".utf8)) }
    }
    @Test func expectContinue() throws {
        var p = HTTPRequestParser()
        _ = try p.append(Data("POST / HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\n".utf8))
        #expect(p.needsContinue)
    }
    @Test func multipartParses() throws {
        let b = "XX"
        let body = "--XX\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nen-US\r\n--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\nBIN\r\nDATA\r\n--XX--\r\n"
        let parts = try Multipart.parse(Data(body.utf8), boundary: b)
        #expect(parts.count == 2 && parts[1].filename == "a.wav" && parts[1].data == Data("BIN\r\nDATA".utf8))
        #expect(Multipart.boundary(from: "multipart/form-data; boundary=\"XX\"") == "XX")
    }
    @Test func chunkFraming() {
        #expect(HTTPFormat.chunk(Data("abc".utf8)) == Data("3\r\nabc\r\n".utf8))
    }
}

@Suite struct GuardTests {
    func req(_ headers: [String: String]) -> HTTPRequest { HTTPRequest(method: "GET", path: "/health", headers: headers, body: Data()) }
    @Test func hostAndOrigin() {
        let r = Router(shim: Shim(), port: 18190)
        #expect(r.hostAllowed(req(["host": "127.0.0.1:18190"])))
        #expect(r.hostAllowed(req(["host": "localhost:18190"])))
        #expect(!r.hostAllowed(req(["host": "evil.example:18190"])))
        #expect(!r.hostAllowed(req(["host": "127.0.0.1:18190", "origin": "http://x"])))
        #expect(!r.hostAllowed(req([:])))
    }
    @Test func refusesNonLoopbackBind() {
        for h in ["0.0.0.0", "192.168.1.5", "::", "example.com"] {
            #expect(throws: Error.self) { _ = try LoopbackServer(shim: Shim(), host: h, port: 0) }
        }
    }
    @Test func unknownRoute404() async {
        let r = Router(shim: Shim(), port: 0)
        let resp = await r.handle(HTTPRequest(method: "GET", path: "/nope", headers: ["host": "127.0.0.1"], body: Data()))
        #expect(resp.status == 404)
    }
    @Test func badBodyIs400() async {
        let r = Router(shim: Shim(), port: 0)
        let resp = await r.handle(HTTPRequest(method: "POST", path: "/v1/chat/completions", headers: ["host": "127.0.0.1"], body: Data("{".utf8)))
        #expect(resp.status == 400)
    }
    @Test func gateBoundsConcurrency() async {
        let g = Gate(limit: 2)
        actor Peak { var cur = 0; var peak = 0
            func enter() { cur += 1; peak = max(peak, cur) }; func leave() { cur -= 1 } }
        let pk = Peak()
        await withTaskGroup(of: Void.self) { grp in
            for _ in 0..<8 { grp.addTask { await g.run { await pk.enter(); try? await Task.sleep(nanoseconds: 20_000_000); await pk.leave() } } }
        }
        #expect(await pk.peak <= 2)
    }
}

// MARK: On-device (skip cleanly when the model is not available)

func deviceReady() -> Bool {
    let sem = DispatchSemaphore(value: 0); nonisolated(unsafe) var ok = false
    Task { ok = await AppleTextProvider().textHealth(deep: true).ready; sem.signal() }
    sem.wait(); return ok
}

@Suite("on-device", .enabled(if: deviceReady(), "Apple on-device model not available")) struct OnDeviceTests {
    @Test func guidedEnumIsSchemaValid() async throws {
        let p = AppleTextProvider()
        let schema = try JSONValue.parse(#"{"type":"object","properties":{"s":{"type":"string","enum":["pos","neg"]}},"required":["s"]}"#)
        let r = try await p.generate(TextRequest(turns: [ChatTurn(role: .user, text: "Sentiment of: I love it")], schema: schema, schemaName: "S"))
        let v = try JSONValue.parse(r.text)["s"]?.stringValue
        #expect(v == "pos" || v == "neg")
        #expect(r.provenance.osBuild != "unknown")
    }
    @Test func plainGeneration() async throws {
        let r = try await AppleTextProvider().generate(TextRequest(turns: [ChatTurn(role: .user, text: "Say hello.")], maxTokens: 16))
        #expect(!r.text.isEmpty)
    }
    @Test func contextOverflowIsStableCode() async {
        let big = String(repeating: "The cat sat on the mat and looked at the garden. ", count: 1500)
        do { _ = try await AppleTextProvider().generate(TextRequest(turns: [ChatTurn(role: .user, text: big)])); Issue.record("expected overflow") }
        catch let e as ShimError { #expect(e.code == "context_window_exceeded") }
        catch { Issue.record("unexpected \(error)") }
    }
    @Test func audioClassifierReady() async {
        let h = await AppleAudioProvider().health(deep: true)
        #expect(h.first { $0.capability == .audioClassify }?.ready == true)
    }
}
