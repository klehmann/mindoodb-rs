# Draft: changes to the page "Get Started"

What is there today: two ways (Haven or SDK), a card for each of four runtimes, one quickstart in TypeScript, six cards of further
reading. What gets in the way of a beginner, and a proposal for each. Nothing of this is in the website's repository, because the
project is not public.

1. **The first code comes after four sections.** Put it next to the headline: tabs *TypeScript · Swift · Kotlin · Flutter*, each with at
   most 15 lines that create a tenant, write a document and read it. Remember the chosen tab for the whole website.
2. **The quickstart ends with one device.** What is special about MindooDB shows only with two. Make "open it in a second window and see
   it arrive" the end of each quickstart, against a server that starts with one command.
3. **Three words come unexplained:** tenant, directory, KeyBag. A box "Three words you need" beside the first code: a *tenant* is what
   a group shares; a *database* is a part of it; the *administrator* lets people in. The directory and the KeyBag wait for
   *How It Works*.
4. **React Native is the only way to a phone.** Two cards instead of one: *React Native*, and *Swift, Kotlin & Flutter* with its own
   page (`mobile-sdks.md`). One sentence for choosing: an app that is already React Native stays there; a native or Flutter app takes
   the mobile SDK, which needs no JavaScript.
5. **"Four runtimes" is in the text in several places** and would be wrong with the next one. Say "every runtime".
6. **No complete example.** Link one repository for each platform with the same notes app, and show a short recording of two phones.
7. **Six cards at the end** ask for another choice. Keep three: add a second person, reference, security. The others are in the menu.

Order of the page then: headline with code and tabs, "Three words you need", second device, cards of the platforms, Haven as the way
without programming, three links.

The page exists in 8 languages; the texts of `src/i18n/locales/*/getStarted.ts` would all change with it.
