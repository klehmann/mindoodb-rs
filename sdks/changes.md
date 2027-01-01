**New in this version**

- **Keys of your own.** `createLocal` makes a key without an administrator, `exportKeys` writes keys to a file with a password, and `importKeys` takes them over, also at every start of an app and from MindooDB Haven. `renew` makes a new version. Each version can be listed, exported and removed on its own (`versions`, `exportVersion`, `removeVersion`). See "Keys of your own" in the guide.
- **Groups, such as the members of a chat.** Documents can have their readers from another document (`readersOf`). Members come with or without the earlier messages, and leave, without an administrator. Live messages can go to the members only. See "The members of a chat" in the guide.
- **Requests to a service of the operator.** `signForService` signs a request to a service beside the server, such as one for billing, which knows the key of the administrator. `signForServiceAsDevice` does it with the key of the device, for everybody (React Native, Node and web).
- Lists and the history show documents at once when their key arrives later.
- Approving the same request to join twice no longer writes anything new.
- Flutter: `updateView` is there, too.

**What may need a change in your code**

- `keys.all()` now also has the keys that only this device knows of. `isShared` tells them apart. After `delete`, a key that is still on this device stays in the list.
