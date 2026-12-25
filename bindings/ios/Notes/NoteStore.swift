import Foundation
import Observation
import UIKit

struct Note: Identifiable, Decodable {
    let id: String
    let title: String
    let done: Bool
    let author: String

    private enum Keys: String, CodingKey { case docId, fields }
    private enum Fields: String, CodingKey { case title, done, author }
    init(from decoder: Decoder) throws {
        let row = try decoder.container(keyedBy: Keys.self)
        let fields = try row.nestedContainer(keyedBy: Fields.self, forKey: .fields)
        id = try row.decode(String.self, forKey: .docId)
        title = try fields.decodeIfPresent(String.self, forKey: .title) ?? ""
        done = try fields.decodeIfPresent(Bool.self, forKey: .done) ?? false
        author = try fields.decodeIfPresent(String.self, forKey: .author) ?? ""
    }
}

/// The notes on screen follow the database: whoever changes it, the query runs again.
@MainActor @Observable
final class NoteStore {
    enum State { case loading, empty, waiting(String), ready }

    private(set) var state = State.loading
    private(set) var notes: [Note] = []
    private(set) var status = ""
    private(set) var isSyncing = false
    private(set) var hasServer = false
    /// The code to compare, as long as another device of this person has to approve this one.
    private(set) var unapproved: String?
    /// Other devices of this person that wait here.
    private(set) var devices: [OwnDevice] = []
    var search = "" { didSet { refresh() } }
    var problem: String?
    var hasProblem: Bool { get { problem != nil } set { if !newValue { problem = nil } } }

    @ObservationIgnored private var mindoo: Mindoo?
    @ObservationIgnored private var subscription: Subscription?
    /// The database waits for the disk and the network, so never on the main thread.
    @ObservationIgnored private let work = DispatchQueue(label: "mindoodb", qos: .userInitiated)
    @ObservationIgnored private let network = DispatchQueue(label: "mindoodb.sync", qos: .utility)
    @ObservationIgnored private let dir = URL.applicationSupportDirectory.appending(path: "mindoodb").path
    private nonisolated static let db = "notes"
    private var author: String { UserDefaults.standard.string(forKey: "author") ?? "" }

    init() {
        let dir = dir
        run(on: work) {
            if hasTenant(dir: dir) { return (try Mindoo.open(dir: dir, password: Password.get()), nil) }
            return (nil, try waitingCode(dir: dir))
        } then: { (mindoo: Mindoo?, code: String?) in
            if let mindoo { self.show(mindoo) } else { self.state = code.map { .waiting($0) } ?? .empty }
        }
    }

    func create(name: String) {
        UserDefaults.standard.set(name, forKey: "author")
        state = .loading
        let dir = dir
        run(on: work) {
            try Mindoo.create(dir: dir, tenant: "notes-\(UUID().uuidString.prefix(8).lowercased())", name: "cn=\(name)", password: Password.get())
        } then: { self.show($0) } failed: { self.state = .empty }
    }
    func join(link: String, name: String) {
        UserDefaults.standard.set(name, forKey: "author")
        state = .loading
        let (dir, device) = (dir, UIDevice.current.name)
        run(on: network) {
            try askToJoin(dir: dir, link: link, name: "cn=\(name)", password: Password.get(), device: device)
        } then: { self.state = .waiting($0) } failed: { self.state = .empty }
    }
    func enter() {
        let dir = dir
        run(on: network) { try mindoodb_enter(dir) } then: { if let m = $0, self.mindoo == nil { self.show(m) } }
    }
    private func show(_ m: Mindoo) {
        mindoo = m
        hasServer = m.server() != nil
        state = .ready
        checkDevices()
        subscription = try? m.watch(db: Self.db, listener: Listener { [weak self] in Task { @MainActor in self?.refresh() } })
        refresh()
    }

    func refresh() {
        var query: [String: Any] = ["sortBy": [["field": "done"], ["field": "title"]], "fields": ["title", "done", "author"]]
        if !search.isEmpty, let text = try? JSONEncoder().encode(search) {
            query["filter"] = "v.contains(v.field(\"title\"), \(String(decoding: text, as: UTF8.self)))"
        }
        guard let json = try? String(decoding: JSONSerialization.data(withJSONObject: query), as: UTF8.self) else { return }
        with { m in
            struct Result: Decodable { let rows: [Note] }
            return try JSONDecoder().decode(Result.self, from: Data(m.query(db: Self.db, query: json).utf8)).rows
        } then: { self.notes = $0 }
    }
    func add(_ title: String) {
        let author = author
        with { try $0.createDoc(db: Self.db, fields: json(["title": title, "done": false, "author": author])) } then: { _ in }
    }
    func toggle(_ note: Note) {
        with { try $0.updateDoc(db: Self.db, id: note.id, fields: json(["done": !note.done])) } then: { _ in }
    }
    func delete(_ note: Note) {
        with { try $0.deleteDoc(db: Self.db, id: note.id) } then: { _ in }
    }
    private func checkDevices() {
        with { m in (try m.isApproved() ? nil : m.deviceCode(), try m.waitingDevices()) } then: { (code: String?, devices: [OwnDevice]) in
            (self.unapproved, self.devices) = (code, devices)
            self.refresh()
        }
    }
    func decide(_ device: OwnDevice, approve: Bool) {
        with { try $0.decideDevice(id: device.id, approve: approve) } then: { self.checkDevices() }
    }
    func pause() {
        with { try $0.pause() } then: { _ in }
    }
    func sync() async {
        guard let m = mindoo, !isSyncing else { return }
        isSyncing = true
        defer { isSyncing = false }
        let result = await withCheckedContinuation { done in
            network.async { done.resume(returning: Swift.Result { try m.sync(dbs: [Self.db]) }) }
        }
        switch result {
        case .success(let r):
            if r.received + r.sent > 0 { status = "Received \(r.received), sent \(r.sent)" }
            checkDevices()
        // Everything goes on without the server.
        case .failure(let e): status = "Not synced"; print(e)
        }
    }

    private func with<T>(_ f: @escaping (Mindoo) throws -> T, then: @escaping @MainActor (T) -> Void) {
        guard let m = mindoo else { return }
        run(on: work) { try f(m) } then: { then($0) }
    }
    private func run<T>(on queue: DispatchQueue, _ f: @escaping () throws -> T, then: @escaping @MainActor (T) -> Void,
                        failed: @escaping @MainActor () -> Void = {}) {
        queue.async {
            let result = Swift.Result { try f() }
            DispatchQueue.main.async {
                switch result {
                case .success(let value): then(value)
                case .failure(MindooError.Failed(let reason)): self.problem = reason; failed()
                case .failure(let e): self.problem = e.localizedDescription; failed()
                }
            }
        }
    }
}

/// `enter` would be the method of the class there.
private func mindoodb_enter(_ dir: String) throws -> Mindoo? {
    try enter(dir: dir, password: Password.get())
}
private func json(_ fields: [String: Any]) throws -> String {
    String(decoding: try JSONSerialization.data(withJSONObject: fields), as: UTF8.self)
}
private final class Listener: ChangeListener {
    let f: @Sendable () -> Void
    init(_ f: @escaping @Sendable () -> Void) { self.f = f }
    func changed() { f() }
}
