import BackgroundTasks
import Foundation
import MindooDB

/// Gets what is new while the app is not open. Without the password, which cannot be read as long as the iPhone is locked:
/// with a key that only fetches, see `Tenant.fetchKey`. What comes stays encrypted until the app is opened.
enum Background {
    /// Also in Info.plist, under BGTaskSchedulerPermittedIdentifiers.
    static let name = "de.mindoo.notes.fetch"
    static let directory = URL.applicationSupportDirectory.appending(path: "mindoodb")
    private static let key = Keychain(account: "fetch key", accessible: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly)

    /// Whenever the tenant is open, so that the key is good for 30 more days.
    static func renew(_ tenant: Tenant) async throws {
        let old = try key.read(), new = try await tenant.fetchKey(old: old)
        if new != old { try key.write(new) }
    }
    static func stop(_ tenant: Tenant?) async {
        try? key.delete()
        BGTaskScheduler.shared.cancel(taskRequestWithIdentifier: name)
        try? await tenant?.stopFetching()
    }
    /// iOS decides when: for an app that is used often several times a day, for others less.
    static func schedule() {
        guard (try? key.read()) != nil else { return }
        let request = BGAppRefreshTaskRequest(identifier: name)
        request.earliestBeginDate = .now + 15 * 60
        do { try BGTaskScheduler.shared.submit(request) } catch { print("not scheduled:", error) }
    }
    /// iOS gives it 30 seconds.
    static func fetch() async {
        do {
            guard let key = try key.read() else { return }
            let new = try await Tenant.fetchInBackground(at: directory, key: key, atMost: .seconds(25))
            last = Last(date: .now, changes: new.databases.reduce(0) { $0 + Int($1.changes) }, problem: nil)
        } catch let error as MindooError where error.kind == .notMember {
            // Too old, or this device was removed. Only opening the app helps.
            try? key.delete()
            last = Last(date: .now, changes: 0, problem: error.localizedDescription)
        } catch {
            // Without a network, or iOS wanted to end it: the next one goes on from there.
            last = Last(date: .now, changes: 0, problem: error.localizedDescription)
        }
    }

    /// To show that it works.
    struct Last: Codable {
        var date: Date, changes: Int, problem: String?
        var text: String {
            "In the background, \(date.formatted(.relative(presentation: .named))): \(problem ?? (changes == 0 ? "nothing new" : "\(changes) new"))"
        }
    }
    static var last: Last? {
        get { UserDefaults.standard.data(forKey: "last fetch").flatMap { try? JSONDecoder().decode(Last.self, from: $0) } }
        set { UserDefaults.standard.set(try? JSONEncoder().encode(newValue), forKey: "last fetch") }
    }
}
