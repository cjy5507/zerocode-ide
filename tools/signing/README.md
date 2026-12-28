`ensure-local-identity.sh` creates **ZeroCode Local Signing** once in the login
keychain (macOS may ask the person to approve code signing trust and choose
Always Allow for codesign's first private-key access). The import permits
`/usr/bin/codesign`; a keychain partition-list repair additionally needs the
login keychain password and is left to the person in macOS. No login password is
requested or stored by this workflow. Subsequent
builds reuse its certificate fingerprint. `sign-computer-use.sh` pins the helper's
designated requirement to its bundle identifier and `certificate leaf`, so a
new executable hash retains the same TCC identity. Both build.rs and the local
release lane use this script. Keep the certificate and its private key; repair
an unavailable existing identity rather than silently replacing it.

`sign-app-bundle.sh` signs everything in the app with hardened runtime. This
identity has no Team ID, so the window and the Chromium helpers are signed with
library validation off, or they could not load the Chromium framework. The
window carries a library constraint instead: beside the system's own libraries
it loads that one framework, named by its hash. A library the window has to load
from anywhere else must be added there. The window's own entitlements are
`crates/zerocode-shell/app.entitlements.plist`.

The window and the Computer Use helper also carry `ZeroCodeGrantGeneration` in
their Info.plist, and their designated requirement asks for that generation or a
later one. A grant given to a build of this generation is not honoured for an
earlier build. A grant given before generation 2 keeps the requirement it was
recorded with until it is reset (`permissions --id … --reset`) and given again.

If no local identity is available, signing falls back to ad-hoc with a warning;
the permission report reads the actual signature and returns `identity: "adhoc"`
or `"local"`. Initial migration from ad-hoc may need `permissions --reset`.
Use `ZEROCODE_SIGNING_KEYCHAIN` to select an isolated keychain for testing.

Developer ID signing and notarization for distribution are outside this local signing flow.

## Whom the helper answers

The helper answers one caller: `dev.zerocode.app`, signed with the certificate
the helper itself is signed with and run with hardened runtime
(`CallerGate.swift`), over a connection it opened itself. There is no switch to
widen this, so a program built here is signed before it talks to the helper:

- `just shell` signs the window it starts (`sign-as-window.sh --run`).
- A test binary: sign a copy (`cp target/debug/deps/zerocode_shell-… bench && bash tools/signing/sign-as-window.sh bench`)
  and run that. Tests of the crate read the binary itself as the linker signed it.
- The bundle `just package-macos` leaves is unsigned: `sign-app-bundle.sh` signs it.

A helper signed ad-hoc has no certificate to hold a caller to, and answers nobody.

## Login Keychain after an update

The local certificate keeps the designated requirement stable, not the login
Keychain partition. Without an Apple Team ID, macOS can record “Always Allow”
for one executable hash (`cdhash:`) per item. Rebuilding changes that hash.
Adding a trusted application to the access list does not replace this check.

Phone link checks partition metadata before automatic startup. If the build
is not listed, the keychain is locked, or the metadata is unknown, turn the
link on in Settings. Approve the existing items there. No re-pairing or
deletion is needed for a signing change alone. A lock or a changed access
list can still require approval. The metadata check does not grant access.

For stable approval across releases, sign the installed app and its updates
with the same Developer ID team and bundle identifier. Keep the designated
requirement compatible. Items from local builds may need approval once for
the new team. The Data Protection keychain is a separate store. Switching to
it requires a provisioned access group and explicit, verified migration of
the existing items. Do not treat a lookup in that store as proof of absence.
