# VupsRouter 2.1.12 — Release Notes (preparation draft)

Status: prepared for review. No release has been published from this draft.
Artifacts are produced by the `Native builds` GitHub Actions workflow from a
version tag after explicit release authorization; nothing below claims a
signed artifact exists until CI actually builds and verifies one.

## Compatibility (evidence-based claims only)

- **Windows 11 — tested.** NSIS installer installed, launched, uninstalled,
  and reinstalled cleanly on a Windows 11 Home host (silent install/uninstall
  exit 0; installed app launches to its main window).
- **Android 15 — debug/emulator tested, with limitations.** The debug APK
  builds, installs on an API 35 emulator, upgrades in place over the existing
  install (`adb install -r` Success, install timestamp preserved, data kept),
  and the process launches. Limitation: in the post-upgrade capture the
  WebView was blank because the emulator had no network connectivity; an
  earlier direct launch reached the sign-in screen. The release-signed
  install/upgrade path is **not** locally tested — it depends on CI signing
  secrets and the workflow's pinned-certificate verification.
- **Not tested — no compatibility is claimed:** Windows 10, Windows 8.1,
  Windows 8, Windows 7, Android 14, and Android 16 (no bootable
  environments were available for these versions).
- **Android 17 — unsupported claim:** no Android 17 SDK is installed, so no
  support is claimed.

## What changed in 2.1.12

- Single Thinking indicator (ThoughtLine) for all chat activity; old loader,
  brief lines, and panel status lines removed.
- Clarifying questions now use a compact bottom input box (HITL) instead of
  in-message cards; answers resume the parked task durably.
- Combo Brain: no artificial working-model cap, capability-based model
  ranking from provider discovery metadata, and per-provider-config daily
  quota buckets so one exhausted provider no longer blocks the others.
- Cloudflare Workers AI text/free-catalog fixes, Pollinations and image
  generation routing with verified candidate fallback, and plain
  gallery/lightbox presentation for generated images.
- Greeting-only turns no longer inherit prior task context.
- Settings rate-limit split (generous reads, strict writes); explicit
  per-instance desktop profile isolation via `VUPS_PROFILE_DIR`.
- Dependency remediation: backend advisories fully cleared (0 remaining);
  frontend runtime advisories fixed (see Security).

## Security disclosures

- Backend `npm audit`: **0 vulnerabilities** (mongoose/mongodb updated within
  compatible ranges; test-only `mongodb-memory-server` moved to v12).
- Frontend `npm audit`: 3 remaining advisories, all inside the
  `@capacitor/cli` **build tooling** chain and none in shipped runtime code:
  `tar` (high), `glob` (moderate), `minimatch` (moderate). Patches exist only
  in major upgrades (tar 8.x, glob 15.x) that require a coordinated
  Capacitor 8 migration; forcing them into the current Capacitor 7 line
  would be a breaking change. By owner decision these residuals are accepted
  for 2.1.12 and the Capacitor 8 migration is deferred to a separate
  milestone.
- Windows installers are Authenticode-signed **only if** the repository's
  signing secrets/variables are configured (Azure Trusted Signing or PFX;
  see `docs/WINDOWS-CODE-SIGNING-SETUP.md`). Unsigned installers trigger a
  SmartScreen warning. Android release signing uses the fixed release
  keystore whose certificate SHA-256 is pinned and verified in CI.
