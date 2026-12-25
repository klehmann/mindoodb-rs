import Foundation
import MindooDB
import Testing

private struct Person: Codable, Sendable, Equatable {
    var name: String
    var country: String
    var age: Int
}
private func directory() -> URL {
    FileManager.default.temporaryDirectory.appending(path: "mindoodb-\(UUID().uuidString)")
}

@Test func everythingOnOneDevice() async throws {
    let dir = directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    #expect(!Tenant.exists(at: dir))
    let team = try await Tenant.create(at: dir, id: "team", name: "cn=anna/o=team", password: "secret")
    #expect(Tenant.exists(at: dir) && team.id == "team" && team.isAdmin && team.server == nil)
    let people = team["people"]
    let ada = try await people.create(Person(name: "Ada", country: "Spain", age: 36))
    try await people.create(["name": "Ben", "country": "Spain", "age": 40])
    try await people.create(["name": "Cleo", "country": "France", "age": 39])
    #expect(try await people.document(ada, as: Person.self) == Person(name: "Ada", country: "Spain", age: 36))
    #expect(try await people.document("nobody") == nil)

    let byName: JSON = ["sortBy": [["field": "name"]], "fields": ["name", "country", "age"]]
    #expect(try await people.query(byName, as: Person.self).map(\.fields.name) == ["Ada", "Ben", "Cleo"])
    await #expect(throws: MindooError.self) { try await people.query(["filter": ["no": "expression"]]) }

    // A list on the screen.
    var seen = people.observe(byName, as: Person.self).makeAsyncIterator()
    #expect(try await seen.next()?.count == 3)
    try await people.update(ada, ["name": "Zoe"])
    var names = try await seen.next()?.map(\.fields.name)
    // The first change may be one that the first result had already.
    if names?.last != "Zoe" { names = try await seen.next()?.map(\.fields.name) }
    #expect(names == ["Ben", "Cleo", "Zoe"])

    let design = ViewDesign(["columns": [["name": "country", "isCategory": true, "sorting": "ascending"], ["name": "name", "sorting": "ascending"],
                                         ["name": "age", "totalMode": "sum"]]])
    let closed = try await people.view(design, named: "by country")
    #expect(closed.rows.map { $0.value?.string } == ["France", "Spain"] && closed.next == nil)
    #expect(closed.rows[1].totals?["age"] == 76)
    let open = try await people.view(design, named: "by country", page: ViewPage(toggled: [closed.rows[1].entry]))
    #expect(open.rows.map(\.place) == ["1", "2", "2.1", "2.2"] && open.rows[1].isOpen)

    try await people.enableSearch(in: ["name"])
    #expect(try await people.search("zo").map(\.docId) == [ada])
    let history = try await people.history(of: ada)
    let first = try #require(history.changes.dropLast().last)
    #expect(first.by == "cn=anna/o=team" && abs(first.date.timeIntervalSinceNow) < 60)
    try await people.restore(ada, to: first)
    #expect(try await people.document(ada, as: Person.self)?.name == "Ada")

    let file = try await people.addFile(to: ada, Data("hello".utf8), name: "a.txt", mimeType: "text/plain")
    #expect(try await people.files(of: ada).map(\.fileName) == ["a.txt"])
    #expect(try await people.data(of: file, in: ada, range: 1..<3) == Data("el".utf8))
    let copy = dir.appending(path: "copy.txt")
    try await people.save(file, of: ada, to: copy)
    #expect(try String(contentsOf: copy, encoding: .utf8) == "hello")
    try await team.pause()
}

@Test func wrongPassword() async throws {
    let dir = directory()
    defer { try? FileManager.default.removeItem(at: dir) }
    _ = try await Tenant.create(at: dir, id: "team", name: "cn=anna/o=team", password: "secret", storage: .files)
    await #expect(throws: MindooError.self) { try await Tenant.open(at: dir, password: "wrong") }
    _ = try await Tenant.open(at: dir, password: "secret")
    await #expect(throws: MindooError.self) { try await Tenant.askToJoin(at: directory(), link: "nonsense", name: "x", password: "y", device: "z") }
}
