import Foundation

/// A document in the result of a query.
public struct Row<Fields: Decodable>: Decodable, Identifiable {
    public let docId: String
    public let fields: Fields
    public var id: String { docId }
}
extension Row: Sendable where Fields: Sendable {}
extension Row: Equatable where Fields: Equatable {}
private struct Rows<Fields: Decodable>: Decodable { let rows: [Row<Fields>] }

public struct Hit: Decodable, Sendable, Identifiable {
    public let docId: String
    public let score: Double
    public var id: String { docId }
}

/// A file of a document.
public struct Attachment: Decodable, Sendable, Identifiable {
    public let attachmentId: String
    public let fileName: String
    public let mimeType: String
    public let size: Int64
    public var id: String { attachmentId }
}

/// A change of a document.
public struct Change: Decodable, Sendable, Identifiable {
    public let id: String
    public let kind: String
    let at: Double
    /// Empty if the device is not known here.
    public let by: String
    public let deleted: Bool
    public var date: Date { Date(timeIntervalSince1970: at / 1000) }
}
public struct History: Decodable, Sendable {
    public let changes: [Change]
    /// Where the next page starts.
    public let next: Int?
}

/// Documents below categories. `columns` and `filter` are as in `queryView` of the TypeScript variant.
public struct ViewDesign: Sendable {
    public var definition: JSON
    public init(_ definition: JSON) { self.definition = definition }
}
/// Which rows of a view.
public struct ViewPage: Encodable, Sendable {
    /// The categories somebody opened, or with `allOpen` those they closed.
    public var toggled: Set<ViewRow.Entry>
    public var allOpen: Bool
    /// Only what is below this category.
    public var category: String?
    /// `next` of the page before.
    public var after: String?
    public var count: Int
    public init(toggled: Set<ViewRow.Entry> = [], allOpen: Bool = false, category: String? = nil, after: String? = nil, count: Int = 50) {
        (self.toggled, self.allOpen, self.category, self.after, self.count) = (toggled, allOpen, category, after, count)
    }
}
public struct ViewRow: Decodable, Sendable, Identifiable {
    public struct Entry: Codable, Hashable, Sendable { let origin: String; let id: String }
    let origin: String
    /// Of the document, or of the category.
    public let id: String
    public let isCategory: Bool
    public let isOpen: Bool
    public let level: Int
    /// Such as `2.1.4`
    public let place: String
    /// Of a category.
    public let value: JSON?
    public let values: [String: JSON]
    public let totals: [String: Double]?
    public let children: Int
    public let descendants: Int
    /// For `toggled`.
    public var entry: Entry { Entry(origin: origin, id: id) }
}
public struct ViewRows: Decodable, Sendable {
    public let rows: [ViewRow]
    public let next: String?
}

/// One database of a tenant.
public struct Database: @unchecked Sendable {
    let core: Mindoo
    public let name: String

    // MARK: Documents

    /// Returns the id of the new document.
    @discardableResult
    public func create(_ fields: some Encodable & Sendable) async throws -> String {
        try await inBackground { try core.createDoc(db: name, fields: write(fields)) }
    }
    @discardableResult
    public func create(_ fields: JSON) async throws -> String {
        try await inBackground { try core.createDoc(db: name, fields: write(fields)) }
    }
    /// Nil if there is no such document.
    public func document<T: Decodable>(_ id: String, as type: T.Type = JSON.self) async throws -> T? {
        try await inBackground { try core.doc(db: name, id: id).map { try read($0) } }
    }
    /// Sets these fields and leaves the others alone. `null` takes one away.
    public func update(_ id: String, _ fields: JSON) async throws {
        try await inBackground { try core.updateDoc(db: name, id: id, fields: write(fields)) }
    }
    /// Changes inside of fields, texts and lists, as `applyDocumentUpdate` of the TypeScript variant.
    public func change(_ id: String, _ update: JSON) async throws {
        try await inBackground { try core.changeDoc(db: name, id: id, update: write(update)) }
    }
    public func delete(_ id: String) async throws { try await inBackground { try core.deleteDoc(db: name, id: id) } }
    public func undelete(_ id: String) async throws { try await inBackground { try core.undeleteDoc(db: name, id: id) } }

    // MARK: Queries

    /// As `queryDocuments` of the TypeScript variant, with `filter`, `sortBy`, `limit`, `include`,
    /// `related` and `text`.
    public func query<T: Decodable>(_ query: JSON, as type: T.Type = JSON.self) async throws -> [Row<T>] {
        try await inBackground { (try read(core.query(db: name, query: write(query))) as Rows<T>).rows }
    }
    /// The result now and after every change, for a list on the screen.
    public func observe<T: Decodable & Sendable>(_ query: JSON, as type: T.Type = JSON.self) -> AsyncThrowingStream<[Row<T>], Error> {
        AsyncThrowingStream(bufferingPolicy: .bufferingNewest(1)) { stream in
            let task = Task {
                do {
                    // Listens first, so that no change is missed.
                    var changes = self.changes.makeAsyncIterator()
                    repeat { stream.yield(try await self.query(query, as: type)) } while try await changes.next() != nil
                    stream.finish()
                } catch {
                    stream.finish(throwing: error)
                }
            }
            stream.onTermination = { _ in task.cancel() }
        }
    }
    /// Something changed, here or by a sync.
    public var changes: AsyncThrowingStream<Void, Error> { MindooDB.changes { try core.watch(db: name, listener: $0) } }
    /// Totals by groups.
    public func aggregate(_ query: JSON) async throws -> JSON {
        try await inBackground { try read(core.aggregate(db: name, query: write(query))) }
    }
    /// A page of a view. Its rows stay on this device under `named`, so the next page is quick.
    public func view(_ design: ViewDesign, named: String? = nil, page: ViewPage = ViewPage()) async throws -> ViewRows {
        try await inBackground { try read(core.view(db: name, name: named, design: write(design.definition), page: write(page))) }
    }
    /// Which fields can be searched on this device; none stands for all. To be said at each start.
    public func enableSearch(in fields: [String] = []) async throws {
        try await inBackground { try core.setSearch(db: name, config: write(["include": .array(fields.map(JSON.string))] as JSON)) }
    }
    /// The best documents first.
    public func search(_ words: String, limit: Int = 50) async throws -> [Hit] {
        try await inBackground { try read(core.search(db: name, words: words, limit: UInt32(clamping: limit))) }
    }

    // MARK: History

    /// Changes of a document, the oldest first.
    public func history(of id: String, from: Int = 0, limit: Int = 50) async throws -> History {
        try await inBackground { try read(core.history(db: name, id: id, from: UInt32(clamping: from), limit: UInt32(clamping: limit))) }
    }
    public func document<T: Decodable>(_ id: String, after change: Change, as type: T.Type = JSON.self) async throws -> T? {
        try await inBackground { try core.docAfter(db: name, id: id, change: change.id).map { try read($0) } }
    }
    /// The document reads as it did after a change. What came in between stays in its history.
    public func restore(_ id: String, to change: Change) async throws {
        try await inBackground { try core.restoreDoc(db: name, id: id, change: change.id) }
    }

    // MARK: Files

    public func files(of id: String) async throws -> [Attachment] {
        try await inBackground { try read(core.files(db: name, id: id)) }
    }
    /// Of any size. Returns the id of the file.
    @discardableResult
    public func addFile(to id: String, from file: URL, name fileName: String? = nil, mimeType: String) async throws -> String {
        try await inBackground {
            try core.addFileFrom(db: name, id: id, name: fileName ?? file.lastPathComponent, mimeType: mimeType, path: file.path)
        }
    }
    @discardableResult
    public func addFile(to id: String, _ data: Data, name fileName: String, mimeType: String) async throws -> String {
        try await inBackground { try core.addFile(db: name, id: id, name: fileName, mimeType: mimeType, bytes: data) }
    }
    public func data(of file: String, in id: String) async throws -> Data {
        try await inBackground { try core.file(db: name, id: id, file: file) }
    }
    public func data(of file: String, in id: String, range: Range<Int64>) async throws -> Data {
        try await inBackground {
            try core.fileRange(db: name, id: id, file: file, start: UInt64(range.lowerBound), end: UInt64(range.upperBound))
        }
    }
    public func save(_ file: String, of id: String, to url: URL) async throws {
        try await inBackground { try core.saveFile(db: name, id: id, file: file, path: url.path) }
    }
    public func removeFile(_ file: String, from id: String) async throws {
        try await inBackground { try core.removeFile(db: name, id: id, file: file) }
    }
}
