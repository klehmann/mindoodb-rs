import Foundation
import MindooDB
import Testing

private struct Film: Codable, Sendable { var title: String }
private struct Item: Codable, Sendable { var title: String }
/// UIKit is not there on a Mac.
private struct UIImage { let size: Int; init?(data: Data) { size = data.count } }
private final class Pages: @unchecked Sendable { var all: [String] = [] }
@MainActor private final class Shown { var progress: Float = 0; var text: String?; var lists: [Int] = []; var hasButton = false }
@MainActor private let bar = Shown(), label = Shown(), shown = Shown()
@MainActor private func showList(_ rows: [Doc<JSON>]) { shown.lists.append(rows.count) }
@MainActor private func showEditButton() { shown.hasButton = true }
private func userConfirmed(_ device: String, _ code: String) -> Bool { !device.isEmpty && !code.isEmpty }
private struct Late: Error { let what: String }

@Test(.timeLimit(.minutes(3))) @MainActor func theSnippets() async throws {
    let environment = ProcessInfo.processInfo.environment
    let server = environment["MINDOODB_SERVER_URL"]!, url = URL(string: server)!
    let identityFile = try String(contentsOfFile: environment["MINDOODB_SERVER_USER"]!, encoding: .utf8)
    let identityPassword = environment["MINDOODB_SERVER_PASSWORD"]!
    let root = FileManager.default.temporaryDirectory.appending(path: "mindoodb-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: root) }
    let password = "secret", annas = root.appending(path: "team")
    func until(_ what: String, _ done: () async throws -> Bool) async throws {
        for _ in 0..<200 { if try await done() { return }; try await Task.sleep(for: .milliseconds(100)) }
        throw Late(what: what)
    }
    do {
        //@ create
        //@@ URL.applicationSupportDirectory ==> root
        #expect(team.isAdmin)
    }
    var opened = false
    do {
        let directory = annas
        //@ open
        //@@ \n} ==> \n    opened = team.isAdmin\n}
    }
    #expect(opened)
    let team = try await Tenant.open(at: annas, password: password)
    do {
        //@ publish
    }
    try await team["shopping"].create(["title": "Milk"])
    try await team.sync("shopping")
    var theLink = ""
    do {
        //@ invite
        theLink = link
    }
    do {
        let directory = root.appending(path: "ben"), link = theLink
        //@ ask
        #expect(!code.isEmpty)
        #expect(try await team.joinRequests().map(\.code) == [code])
    }
    do {
        //@ approve
        #expect(try await team.joinRequests().isEmpty)
    }
    do {
        let directory = root.appending(path: "ben")
        //@ enter
    }
    let ben = try await Tenant.open(at: root.appending(path: "ben"), password: password)
    #expect(try await ben["shopping"].query().map { $0.fields["title"]?.string } == ["Milk"])
    do {
        let directory = root.appending(path: "carla")
        //@ request
        //@@ Ben Miller ==> Carla Jones
        #expect(try await bens?.isApproved() == true)
    }
    var theSheet = ""
    do {
        let directory = root.appending(path: "tablet"), phone = team
        //@ device
        try await use(#require(tablet))
        func use(_ tablet: Tenant) async throws {
            #expect(try await tablet.isApproved())
            #expect(try await phone.ownDevices().map(\.label) == ["Anna's iPad"])
            func printPage(_ code: String) { theSheet = code }
            //@ shareAdminKey
            try await tablet.sync()
            //@ openAdminKey
            //@@ // On the phone, after a sync. ==> try await phone.sync()\n//
            //@@ // On the tablet, after a sync: ==> try await tablet.sync()
            #expect(try await tablet.adminKey.state().access == .open)
            try await tablet.sync()
            try await phone.sync()
        }
    }
    try await team.adminKey.open(theSheet)
    do {
        let phone = team
        //@ removeDevice
        #expect(try await phone.ownDevices().isEmpty)
    }
    let carla = try await Tenant.open(at: root.appending(path: "carla"), password: password)
    do {
        let anna = team
        for t in [carla, ben, anna] { try await t.sync() }   // brings the public keys of the two
        //@ contacts
        //@@ "Cleo Jones/Acme", "Dora Lee/Acme" ==> "Carla Jones/Acme"
        for t in [carla, ben] { try await t.sync() }
        let (first, second) = (try await ben.recovery.help("Anna Smith/Acme"), try await carla.recovery.help("Anna Smith/Acme"))
        let (textOfBen, passwordOfBen, textOfCleo, passwordOfCleo) = (first.text, first.password, second.text, second.password)
        let directory = root.appending(path: "back")
        //@ comeBack
        #expect(try await back?.isApproved() == true)
        try await team.sync()
    }
    do {
        try await Task.sleep(for: .seconds(62))
        let sheetPassword = "my first school", pages = Pages(), root = root
        @Sendable func printPage(_ code: String) { pages.all.append(code) }
        var printedCode = theSheet, sheetText = ""
        do {
            let anna = team, directory = root.appending(path: "fromSheet")
            //@ recoverySheet
            sheetText = pages.all.removeLast()
            #expect(try await back?.isApproved() == true)
        }
        try await team.sync()
        // Two came back that nobody uses. `share` would ask about them. The other ones here are the rescue devices.
        for d in try await team.ownDevices() where d.label.hasPrefix("Anna's new") { try await team.removeOwnDevice(d) }
        func device(_ at: String, _ label: String) async throws -> String {
            try await Tenant.requestToJoin(at: root.appending(path: at), name: "Anna Smith/Acme", password: password, device: label)
        }
        let server = ProcessInfo.processInfo.environment["MINDOODB_SERVER_URL"]!
        try await team.addOwnDevice(device("tablet2", "Anna's iPad"))
        let tablet = try #require(try await Tenant.enter(at: root.appending(path: "tablet2"), password: password, server: server))
        try await tablet.sync()
        do {
            //@ openWithSheet
            #expect(try await tablet.adminKey.state().access == .locked)
        }
        let phone = team
        try await phone.adminKey.lock()
        do {
            let request = try await device("laptop", "Anna's laptop")
            //@ laterDevice
            #expect(devices.contains("Anna's laptop") && pages.all.isEmpty)
        }
        try await phone.adminKey.lock()
        do {
            //@ lostDevice
            #expect(sheet.devices.contains("Anna's laptop") && !sheet.devices.contains("Anna's iPad"))
            printedCode = sheet.code
        }
        await #expect(throws: (any Error).self) { try await tablet.sync() }
        do {
            let directory = root.appending(path: "lost")
            var isOpen = false
            //@ adminBack
            //@@ open(printedCode)\n ==> open(printedCode)\n    isOpen = try await phone.adminKey.state().access == .open\n
            #expect(isOpen)
        }
        try await team.sync()
        try await team.adminKey.open(printedCode)
    }

    do {
        //@ write
        #expect(note?["title"]?.string == "Milk")
        #expect(try await notes.document(id)?["done"]?.bool == true)
    }
    do {
        let films = team["films"], id = try await films.create(["title": "The Sea"])
        //@ edit
        let film = try await films.document(id)
        #expect(film?["likes"]?.number == 1 && film?["tags"]?[0]?.string == "blue" && film?["cast"]?["lead"]?.string == "Eva")
    }
    do {
        let notes = team["live"]
        try await notes.create(["title": "Milk", "done": false])
        let watching = Task { @MainActor in
            //@ live
        }
        try await until("the first list") { shown.lists == [1] }
        try await notes.create(["title": "Bread", "done": false])
        try await until("the second list") { shown.lists.last == 2 }
        watching.cancel()
    }
    do {
        try await ben["shopping"].create(["title": "Tea"])
        try await ben.sync("shopping")
        let watching = Task { @MainActor in
            //@ sync
        }
        try await until("the first sync") { try await team["shopping"].query().count == 2 }
        try await until("the progress") { bar.progress == 1 && label.text != nil }
        try await Task.sleep(for: .seconds(1))
        try await ben["shopping"].create(["title": "Jam"])
        try await ben.sync("shopping")
        try await until("the news of the server") { try await team["shopping"].query().count == 3 }
        watching.cancel()
    }
    do {
        let jpeg = Data("a picture".utf8)
        //@ files
        #expect(image?.size == jpeg.count)
    }
    do {
        let id = try await team["deals"].create(["state": .atomic("open"), "amount": 2000]), run = "r1"
        //@ agents
        #expect(try await team["deals"].history(of: id).changes.map(\.agent) == [nil, agent])
        //@ fieldHistory
        #expect(then.rows.isEmpty && times.values.map(\.docs) == [1, 1] && ways.transitions.count == 2 && weeks.points.last?.totals["sum"] == 2000)
        #expect(people.stats.map(\.changes) == [1])
        #expect(try await deals.agentRuns().runs.map(\.runId) == ["r1"])
    }
    do {
        let id = try await team["products"].create(["title": "Pen", "price": 10])
        //@ drafts
        print(difference)
        #expect(try await team["products"].document(id)?["price"]?.number == 12)
    }
    do {
        let db = team["cinema"]
        for (title, likes) in [("The Sea", 1.0), ("Deep sea", 12), ("By the sea", 30), ("Land", 40)] { try await db.create(["title": .string(title), "likes": .number(likes)]) }
        //@ query
        #expect(films.map(\.fields.title) == ["By the sea", "Deep sea"])
    }
    do {
        for amount in [1.0, 3] { try await team["orders"].create(["region": "North", "amount": .number(amount)]) }
        //@ aggregate
        #expect(sales["groups"]?[0]?["totals"]?["revenue"]?.number == 4 && sales["groups"]?[0]?["totals"]?["average"]?.number == 2)
    }
    do {
        let db = team["papers"]
        try await db.create(["title": "Invoice 1", "open": true])
        try await db.create(["title": "Letter", "text": "with an invoice", "open": false])
        try await db.create(["title": "Card", "open": true])
        //@ search
        #expect(hits.count == 2 && open.map { $0.fields["title"]?.string } == ["Invoice 1"])
    }
    do {
        let people = team["people"]
        for (name, country, age) in [("Eva", "France", 30.0), ("Luc", "France", 40), ("Ana", "Spain", 20)] {
            try await people.create(["name": .string(name), "country": .string(country), "age": .number(age)])
        }
        do {
            //@ view
            #expect(closed.rows.map { $0.value?.string } == ["France", "Spain"] && closed.rows[0].totals?["age"] == 70)
            #expect(open.rows.count == 3 && open.rows[2].values["name"]?.string == "Ana")
            //@ rows
            #expect(page.rows.count == 5)
        }
    }
    do {
        let customer = try await team["customers"].create(["name": "Acme"])
        let invoice = try await team["invoices"].create(["type": "invoice", "customer": .string(customer)])
        try await team["invoices"].create(["type": "line", "invoice": .string(invoice)])
        //@ related
        #expect(found.count == 1 && found[0].includes?["customer"]?["fields"]?["name"]?.string == "Acme")
        #expect(found[0].includes?["lines"]?.array?.count == 1)
    }
    do {
        let db = team["meaning"], numbers: [Float] = [1, 0, 0.5], question: [Float] = [1, 0.1, 0.4]
        //@ near
        #expect(found.map { $0.fields["title"]?.string } == ["Sea"] && found[0].nearness != nil)
    }
    do {
        let db = team["map"]
        try await db.create(["title": "Open", "open": true, "lat": 52.521, "lng": 13.41])
        //@ map
        #expect(near.map { $0.fields["title"]?.string } == ["Open"] && onMap.count == 2)
    }
    do {
        let db = team["past"], id = try await db.create(["title": "Milk", "open": true])
        try await Task.sleep(for: .milliseconds(30)); let mark = Date.now; try await Task.sleep(for: .milliseconds(30))
        try await db.update(id, ["title": "Ruined"])
        do {
            //@ history
            #expect(history.changes.count == 2 && more == nil)
            let change = history.changes[0]
            try await db.delete(id)
            do {
                //@ version
                #expect(before?.title == "Milk")
            }
            //@ restore
            #expect(try await db.document(id)?["title"]?.string == "Milk")
        }
        try await db.update(id, ["title": "Ruined again"])
        //@ timeTravel
        //@@ Date.now.addingTimeInterval(-86_400) ==> mark
        #expect(then.map { $0.fields["title"]?.string } == ["Milk"])
        //@ bringBack
        #expect(try await db.document(id)?["title"]?.string == "Milk")
    }
    do {
        let notes = team["notes"]
        try await carla.sync() // brings her public key
        try await team.sync()
        do {
            //@ readers
            #expect(people?.count == 3)
            for reader in [ben, carla] {
                try await team.sync("notes"); try await reader.sync("notes")
                #expect(try await reader["notes"].document(id)?["title"]?.string == "Salaries")
            }
        }
        let note = try await notes.query(as: Item.self).first { $0.fields.title == "Milk" }!
        //@ rights
        #expect(shown.hasButton)
        for (reader, may) in [(ben, true), (carla, false)] {
            try await reader.sync("notes")
            #expect(try await reader["notes"].can(.change, note.id) == may)
        }
        do {
            //@ leave
            await #expect(throws: MindooError.self) { try await ben.sync() }
            try await carla.sync()
        }
    }
    do {
        var count = 0
        let quick = root.appending(path: "quick")
        let watching = Task { @MainActor in
            //@ quickstart
            //@@ URL.applicationSupportDirectory ==> quick
            //@@ print(items.count) ==> count = items.count
        }
        try await until("the list of the quickstart") { count == 1 }
        watching.cancel()
    }
    print("SNIPPETS ALL RAN")
}
