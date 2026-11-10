import Foundation
import FoundationModels

/// JSON Schema -> `DynamicGenerationSchema` (built at runtime, so no `@Generable`
/// macro and no full Xcode needed). Strict by design, as the on-device decoder is:
/// a keyword we cannot enforce either throws `unsupportedSchema` (when it would
/// silently change meaning) or is dropped with a warning (when it is advisory).
///
/// Enforced: object/properties/required, string enum/const, integer and number
/// minimum/maximum, array items with minItems/maxItems, boolean.
/// Rejected: $ref, oneOf/anyOf/allOf/not, pattern, additionalProperties schemas,
/// multi-type unions, non-string enums.
/// Dropped with warning: minLength, maxLength, format, default, examples, title.
public struct SchemaMapper {
    public private(set) var warnings: [String] = []
    private var nameCounter = 0
    private let rootName: String

    public init(rootName: String = "Root") { self.rootName = Self.sanitize(rootName) }

    public static let rejectedKeywords: Set<String> =
        ["$ref", "oneOf", "anyOf", "allOf", "not", "pattern", "patternProperties", "if", "then", "else"]
    public static let advisoryKeywords: Set<String> =
        ["minLength", "maxLength", "format", "default", "examples", "title", "$schema", "$id",
         "additionalProperties", "strict", "exclusiveMinimum", "exclusiveMaximum", "multipleOf",
         "uniqueItems", "$defs", "definitions"]

    /// Build the schema. Mutating because it accumulates warnings.
    public mutating func build(_ schema: JSONValue) throws -> GenerationSchema {
        let root = try node(schema, name: rootName, path: "$")
        do { return try GenerationSchema(root: root, dependencies: []) }
        catch { throw ShimError.unsupportedSchema("schema rejected by the on-device model: \(error)") }
    }

    private mutating func node(_ s: JSONValue, name: String, path: String) throws -> DynamicGenerationSchema {
        guard case .object(let o) = s else { throw ShimError.unsupportedSchema("\(path): schema must be an object") }
        for k in o.keys {
            if Self.rejectedKeywords.contains(k) { throw ShimError.unsupportedSchema("\(path): keyword '\(k)' is not supported by guided generation") }
            if Self.advisoryKeywords.contains(k) {
                if k == "additionalProperties", o[k] == .bool(false) || o[k] == .bool(true) { continue }
                warnings.append("\(path): '\(k)' ignored")
            }
        }
        let desc = o["description"]?.stringValue
        // const / enum on strings
        if let c = o["const"] {
            guard let s = c.stringValue else { throw ShimError.unsupportedSchema("\(path): only string const is supported") }
            return DynamicGenerationSchema(name: name, description: desc, anyOf: [s])
        }
        if let e = o["enum"] {
            guard let arr = e.arrayValue, !arr.isEmpty, arr.allSatisfy({ $0.stringValue != nil }) else {
                throw ShimError.unsupportedSchema("\(path): only non-empty string enums are supported")
            }
            return DynamicGenerationSchema(name: name, description: desc, anyOf: arr.compactMap { $0.stringValue })
        }
        guard let t = o["type"] else { throw ShimError.unsupportedSchema("\(path): missing 'type'") }
        guard let type = t.stringValue else { throw ShimError.unsupportedSchema("\(path): type unions are not supported") }
        switch type {
        case "string": return DynamicGenerationSchema(type: String.self)
        case "boolean": return DynamicGenerationSchema(type: Bool.self)
        case "integer":
            var g: [GenerationGuide<Int>] = []
            if let m = o["minimum"]?.intValue { g.append(.minimum(m)) }
            if let m = o["maximum"]?.intValue { g.append(.maximum(m)) }
            return DynamicGenerationSchema(type: Int.self, guides: g)
        case "number":
            var g: [GenerationGuide<Double>] = []
            if let m = o["minimum"]?.doubleValue { g.append(.minimum(m)) }
            if let m = o["maximum"]?.doubleValue { g.append(.maximum(m)) }
            return DynamicGenerationSchema(type: Double.self, guides: g)
        case "array":
            guard let items = o["items"] else { throw ShimError.unsupportedSchema("\(path): array needs 'items'") }
            let item = try node(items, name: next(name, "item"), path: path + "[]")
            return DynamicGenerationSchema(arrayOf: item, minimumElements: o["minItems"]?.intValue,
                                           maximumElements: o["maxItems"]?.intValue)
        case "object":
            let props = o["properties"]?.objectValue ?? [:]
            let required = Set((o["required"]?.arrayValue ?? []).compactMap { $0.stringValue })
            var out: [DynamicGenerationSchema.Property] = []
            for key in props.keys.sorted() {
                let child = try node(props[key]!, name: next(name, key), path: path + "." + key)
                out.append(.init(name: key, description: props[key]?["description"]?.stringValue,
                                 schema: child, isOptional: !required.contains(key)))
            }
            return DynamicGenerationSchema(name: name, description: desc, properties: out)
        default:
            throw ShimError.unsupportedSchema("\(path): type '\(type)' is not supported")
        }
    }

    private mutating func next(_ base: String, _ key: String) -> String {
        nameCounter += 1
        return "\(base)_\(Self.sanitize(key))_\(nameCounter)"
    }

    static func sanitize(_ s: String) -> String {
        let t = s.map { $0.isLetter || $0.isNumber || $0 == "_" ? $0 : "_" }
        let r = String(t)
        return r.isEmpty ? "Root" : r
    }
}
