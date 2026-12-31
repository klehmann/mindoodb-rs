**New in this version**

- **Kinds of errors.** Every error says of what kind it is, such as `network`, `wrongPassword` or `revoked`, so an app no longer has to compare texts. See "When something goes wrong" in the guide.
- **Live messages** between devices that are online, which nobody keeps, and `askAndWait` for the administrator's key.
- **Changing or undeleting many documents** in one call.
- Crash reports with files and lines for the JVM, Node.js and Blood, too.

**What may need a change in your code**

- Swift: `MindooError.Failed` has more fields now. Replace `case .Failed(let reason)` by the text and the kind of the error, see the guide.
- Dart: errors are of the class `MindooException`, no longer `AnyhowException`.
