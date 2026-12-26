# MindooDB for React Native

@COMMON@

## Add it to an app

React Native with the new architecture (tested with 0.89), iOS 17, Android 8 (API level 26).

```sh
npm install "git+@URL@.git#@VERSION@" @ubjs/react-native@@UBJS@
cd ios && pod install
```

Git has to be able to read this repository. In the `Podfile` set `platform :ios, '17.0'`, and in `android/build.gradle`
`minSdkVersion = 26`. It contains native code, so with Expo it needs a development build, not Expo Go.

A debug build for iOS stops when the JavaScript is loaded again as a whole, because of an assertion in `@ubjs/react-native` @UBJS@ that
release builds do not have. With Expo, add `"mindoodb-react-native/expo-plugin.cjs"` to `plugins` in `app.json`; it compiles that one
file without assertions. Without Expo, take the lines for the `Podfile` from that file.

## First steps

```tsx
import { Tenant } from 'mindoodb-react-native';
import { useQuery } from 'mindoodb-react-native/react';

const team = (await Tenant.exists(directory))
  ? await Tenant.open(directory, { password })
  : await Tenant.create(directory, { label: 'Our shopping', name: 'Anna Smith/Acme', password });

const list = team.database<{ title: string; done: boolean }>('shopping');
await list.create({ title: 'Milk', done: false });

// In a component; it is drawn again after every change:
const { rows } = useQuery(list, { sortBy: [{ field: 'title' }] });
```

`directory` is a path in the files of the app, for example `${DocumentDirectoryPath}/team` of `@dr.pogodin/react-native-fs`.

**[The guide](GUIDE.md)** goes on from here: a second person, sync, search, views, files, drafts.

## The example

`example` is a small notes app: it makes a tenant, or joins one with an invitation, syncs, and approves other devices of the same person.
The password is in the keychain or keystore.

```sh
cd example && npm install && npm run android     # or: (cd ios && pod install) && npm run ios
```

## Good to know

- The data is in the directory you name, as SQLite with SQLCipher. The password protects the private keys, from which the keys of
  the databases come. [Where it is, the format, another password, backups](GUIDE.md#your-data-on-the-device).
- The library adds about @SIZE@ MB to an app for a phone.
- Everything runs on other threads; calls return promises and do not block JavaScript.
- The types are in the package. `Tenant.database<Item>('…')` gives results the type of your documents.
