# Translate the interface

The web interface and mail use Fluent catalogs embedded in the binary:

- `crates/server/src/web/locales/en-US/main.ftl`: English source and fallback.
- `crates/server/src/web/locales/ru/main.ftl`: Russian translation.

The staff console uses the same catalogs and language preference as the member interface. The interface
uses the member's language setting, then the browser's `Accept-Language`, then
English. Mail uses the recipient's saved setting, falling back to English.

## Where interface text lives

| Surface | Source and language |
| --- | --- |
| Member and staff pages, document titles, form hints, accessibility labels and confirmations | The selected request locale and `main.ftl`. Translate the visible label; keep submitted field names, operations and values stable. |
| JavaScript controls, player and composer feedback, standalone and embedded chat | `locales/{en-US,ru}/browser.ftl`. Use `window.plamenuText(id, args)` for text generated in the browser. Existing controls can also receive a formatted label from Maud in a data attribute. The shell loads the catalog for the document language. |
| Form errors | Format application-owned validation messages at their source. The web request scope starts with the negotiated header locale; session resolution applies the stored preference. Shared helpers use English when called outside a web request. |
| Notifications, mail and Web Push | In-page notifications use the reader's locale. Out-of-band messages and push titles use the recipient's saved preference. Chat system events store the event and its arguments so live delivery and replay can use each viewer's language. Older chat history retains its original text. |
| Unicode emoji | Russian accessible names come from Unicode CLDR. The enhanced and no-JavaScript reaction pickers share the same ordered inventory. Chat uses the Russian picker controls and data. Group names are maintained in `third_party/interface-i18n/ru-emoji-groups.json`. |

Account names, posts, server descriptions, custom emoji shortcodes, filenames,
and other user- or operator-supplied content keep their original language.
Protocol constants such as the drag-and-drop type `Files` are not interface labels.

## Edit a translation

Find the message in the English catalog and edit the matching identifier in
the translation. Preserve variable names such as `$count`, and use Fluent
selectors for the language's plural forms. Translate each message as a whole;
keep links and interpolated values where the sentence needs them.

When adding a message, add the same identifier to both catalogs. Use a name
that describes its purpose and group it with the related feature. Add a
comment when translators need context about a variable or where text appears.

Run the fast inventory to compare identifiers and interpolation variables and
find literal references to missing messages. Then run the render and Fluent
tests. The inventory cannot recognize an English sentence in arbitrary Rust
or JavaScript, so also check the changed page in Russian, including its
accessible names, empty state, errors and plural forms.

```sh
python3 scripts/check-localization.py
cargo test -p plamenu --lib web::
# With PostgreSQL configured for SQLx tests:
cargo test -p plamenu --test web translated_interface_covers
```

The browser runtime and emoji data are embedded at build time. To refresh the
vendored inputs, run `npm ci && npm run build` in
`third_party/interface-i18n`. Editing a Fluent message does not need npm.

Rebuild and restart the server to see catalog edits. Select the language in
account settings and check the affected page, including plural forms and any
layout affected by longer text.

## Add a language

Create `crates/server/src/web/locales/<tag>/main.ftl` using the English catalog
as the message inventory. Then register it in `crates/server/src/web/i18n.rs`:

1. Include the catalog and add a `Language` variant and Fluent bundle.
2. Add its code to `Locale::AVAILABLE` and handle it in `language_from_tag`,
   `bundle`, `tag`, and `direction`. The picker uses names from
   `crates/server/src/languages.rs`; its inventory must contain the code.
3. Add its browser.ftl and register the locale in the browser message asset handler and the inventory script.
4. Extend the catalog tests to check its syntax, message identifiers,
   negotiation, and plural forms.

Regional browser tags currently select the base language: `ru-RU` selects
Russian. A separate regional translation would also need negotiation changes.

## Use messages in code

Use `Locale::text` or `text_with` inside Maud templates; Maud escapes the
returned string. `Locale::plain` and `plain_with` remove Fluent's directional
isolation characters for mail and text passed to JavaScript through `data-*`
attributes.

For a sentence containing links or styled text, pass rendered Maud `Markup`
to `Locale::markup`. `markup_with` also accepts Fluent variables, such as a
numeric plural selector. These helpers return trusted HTML: render user text
through Maud before including it, and never pass it as a raw string variable.

Use the shared `web::view` helpers for dates. Pass numeric counts to Fluent
so it can select plural forms. Resolve mail language with `Locale::for_user`;
web routes should map typed errors or stable redirect codes to catalog messages.
