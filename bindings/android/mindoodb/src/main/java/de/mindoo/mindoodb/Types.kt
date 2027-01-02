package de.mindoo.mindoodb

/** Everything that goes wrong in the library. */
typealias MindooException = uniffi.mindoodb_ffi.MindooException
/** Somebody who asks to join. */
typealias JoinRequest = uniffi.mindoodb_ffi.JoinRequest
/** A further device of the person at this one. */
typealias OwnDevice = uniffi.mindoodb_ffi.OwnDevice
typealias LocalDatabase = uniffi.mindoodb_ffi.LocalDatabase
typealias FetchResult = uniffi.mindoodb_ffi.FetchResult
typealias FetchedDatabase = uniffi.mindoodb_ffi.FetchedDatabase
/** How entries are kept. The keys and what is derived from documents are encrypted in any case. */
typealias Storage = uniffi.mindoodb_ffi.Storage
typealias SyncResult = uniffi.mindoodb_ffi.SyncResult
/** How far a [Tenant.sync] is. */
typealias SyncProgress = uniffi.mindoodb_ffi.SyncProgress
/** Another device of the tenant. */
typealias Device = uniffi.mindoodb_ffi.Device
/** Who can sync directly with this device. */
typealias Reach = uniffi.mindoodb_ffi.Reach
