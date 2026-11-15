# Personal vault: secrets sealed under the user's passcode and device keys, kept on shared files

Date: 2026-11-15. Board card 2b18a49d (research only; no code). Base: origin/target-0.8.5 40ff68976.
Status: proposal for owner review. Nothing here is implemented.

No secret values or key material appear in this note. Where an example needs one it is a placeholder.

## 1. Question and scope

The owner wants a vault like Grok Bot's, so a bot can use a saved login (an email password, an API
token) without the secret appearing in chat. The ciphertext lives in the user's shared files so the
same vault serves their other bots and machines. The key is unlocked by the user's passcode and,
where the device has them, platform biometrics. v1 is a personal vault, one person. A shared
vault is later.

## 2. What exists today (cited)

| Piece | What it gives | What it does not give |
|---|---|---|
| `secret_seal.rs` (fb18e1d1f, `crates/clawft-kernel/src/secret_seal.rs:53-110`): XChaCha20-Poly1305 via `chacha20poly1305` 0.10.1, random 192-bit nonce, slot name as AAD, `from_key([u8;32])` at :59 | A reviewed seal/open with slot binding. The exact primitive a vault needs | `pub(crate)`, in-memory only. Its own header (:11) says the key sits in the same process and "persisting these stores would need a key from an OS keystore or a sealed key file; that is not done here" |
| `AuthService` (`auth_service.rs`, same commit; Factotum pattern, K5-G2): `allowed_agents` (:74), `CredentialRequest` with `ttl_secs` (:113-123), short-lived tokens, audit log (:202) | The agent-facing shape: an agent asks by credential name, gets a time-limited grant, access is audited | Values are process memory; no disk; no user unlock; audit log is an in-memory vec |
| ADR-126 mesh object store (`docs/adr/adr-126-mesh-object-store.md`): `weftos://` names, one S3 bucket per node, project, worktree, release (table at :95-103); `put_if_match` for read-modify-write (:253) | Shared store with etag compare-and-swap, per-principal IAM | No user-owned space yet; no confidentiality of its own. RustFS holds plaintext objects |
| ADR-131 seed drive §5.3 (`docs/adr/adr-131-seed-drive.md:160-166`): per-project DEK, AES-256-GCM-SIV, keyed object names (keyed SHAKE-256), DEK wrapped by KMS and, for devices, hybrid X25519 + ML-KEM-768 | The closest existing key hierarchy and the naming trick that hides what is stored | Per-project, KMS-rooted, no user passcode, no biometrics |
| ADR-131 §5.1 (:147-152): device keys, "private halves stay in a 0600 file or the platform keychain"; signed device registry; enrolment approved on a trusted machine; revocation is a registry version | Device enrolment and revocation already designed. A vault device is the same device | Keychain use is stated as an option, not built |
| Android phone node: `KeystoreTokenStore.kt` (apps/android-phone-node/.../KeystoreTokenStore.kt:13-18), AES-256-GCM under a non-exportable Android Keystore key | Working precedent for a hardware-backed wrap on Android | No `BiometricPrompt` binding; seals one token, not a vault |
| ADR-057 substrate read ACL (`docs/adr/adr-057-substrate-read-acl.md`), ADR-025 node identity | Per-path read gates; Ed25519 identities for nodes | Not designed for secrets; read ACL is not confidentiality at rest |
| `docs/plans/phone-parent-node.md:196`: Android Keystore and iOS Secure Enclave "primarily support P-256, not Ed25519" | Confirms device keys cannot be our Ed25519 identity keys | |
| Memory `secret-material-by-file-path` | Rule: no secret or secret-derived material in chat, cross-session messages, cards, logs, commits. Hand over by 0600 file path plus sha256 | |
| Grep for `argon2`, `keyring`, `biometric`, `webauthn`, `tpm` across crates/ and docs/ at 40ff68976 | Only planning mentions (`.planning/sparc/reviews/iteration-1-security.md:172,449`: "OS keyring where available") and `docs/weftos/k5-symposium/03-security-and-identity.md:424` ("optional TPM"). No code uses any of them | An Argon2id crate would be a new dependency and goes through the diff gate |

Branch note: fb18e1d1f is on local `target-0.8.5` and `w2/aead-land` but is not an ancestor of
origin/target-0.8.5 (checked with `git merge-base --is-ancestor`). Citations to secret_seal and
AuthService are by commit, not by origin path. Pushing needs the owner's OK.

## 3. Threat model

Assets: the secret values (logins, tokens), the vault key, the passcode.

| Threat | Outcome we require | Mechanism |
|---|---|---|
| Stolen or leaked shared drive, or a RustFS/PG/GCS backup | Attacker gets ciphertext only and cannot read values or even secret names | All values AEAD-sealed on the client before they reach the store; names keyed-hashed (the ADR-131 §5.3 pattern); the store never holds the vault key |
| Offline guessing of the passcode against a stolen keybag | Cost is bounded by the KDF | Argon2id wrapper plus a device-bound second factor so a stolen file alone is not enough when a device wrapper is the only unlock |
| Compromised node (malware as the user, or a rogue agent process) | Limited blast radius, no silent bulk read | The vault key is only in memory while unlocked, inside one daemon process, with a short idle timeout. Agents never get the key, only per-secret leases. A fully root-compromised unlocked node still loses what is unlocked: say so plainly |
| Lost or stolen device | Revoke it without re-keying every secret | Device wrapper removed from the keybag (new keybag version); rotate the vault key if the device could have been unlocked |
| Another tenant or another user on the same mesh | No read | Per-user vault prefix, IAM deny for other principals (ADR-126), ciphertext opaque anyway. On PG the files stay under `/data1` and run as the client user |
| A bot leaking a secret into chat, logs or transcripts | Value never appears in a model-visible channel | Secret handles, injection at the tool boundary, redaction (section 7) |
| Passcode forgotten | Recoverable, deliberately and visibly | Recovery wrapper (section 5) |
| Malicious store operator rolling back or swapping blobs | Detected | Slot-bound AAD plus a signed, sequenced keybag head |

Out of scope for v1: a nation-state with a running-memory implant, side channels, coercion, a malicious
daemon binary. Cognitive state of the machine is trusted while unlocked, the same stance as
`secret_seal.rs:11`.

## 4. Key hierarchy

Three layers:

1. **Vault key (VK)**: random 256 bits, generated on the first device, never derived from the passcode.
   This is what seals every secret. Passcode change or a device change never touches the stored secrets.
2. **Wrappers (a keybag)**: each wrapper is VK sealed under a different unlock key. Any one wrapper
   opens the vault. The keybag is one small object listing them.
3. **Per-secret sealing**: each secret value sealed under VK with XChaCha20-Poly1305, the slot id as AAD
   (the existing `SecretSeal` design).

Wrapper kinds, in order of priority:

| Wrapper | Unlock key | Notes |
|---|---|---|
| Passcode | Argon2id(passcode, per-vault salt) | Always present. Works on a device with no hardware at all. OWASP's cheat sheet gives Argon2id minimums of 15 MiB memory, 2 iterations, 1 lane (mirror; the live page may say 19 MiB, recheck). RFC 9106 gives larger profiles. Pick parameters per device class by benchmark and store them in the wrapper so they can rise later |
| Device | A non-exportable key in the platform store, used to unwrap VK on this device only | Biometric or device passcode gates use of the key (table below). Optional per device |
| Recovery | A random 256-bit key shown once, as a printable code or file | Offline copy. Not stored by WeftOS |
| Mesh member (later, v2) | X25519 + ML-KEM-768 wrap, as ADR-131 §5.3 does for devices | Gives shared vaults a path without redesign |

### 4.1 Per-platform device wrapper (current facts, sourced)

| Platform | What the platform does | Recommended v1 use | Source and date |
|---|---|---|---|
| macOS and iOS | Secure Enclave generates and holds only NIST P-256 keys, sign or ECDH, no import. Keys are "protected by" the enclave, not inside it. Access control flags (`.biometryCurrentSet` etc.) gate use; `.biometryCurrentSet` invalidates on a biometric enrolment change | An SE-resident P-256 key does ECDH with a stored ephemeral public key (ECIES-style) to derive the wrapping key; biometric or device passcode gates use. Fallback for Macs without Touch ID: Keychain item with `.userPresence`, which falls back to the login password | Apple, "Protecting keys with the Secure Enclave"; Apple developer forums threads 748611, 658821 (read 2026-11-15; the biometry-flag details are from secondary sources and need a spike to confirm) |
| Android | Keystore keys can require user authentication; `BiometricPrompt` with a `CryptoObject` makes a Keystore key usable only after the biometric check; StrongBox is optional hardware and `StrongBoxUnavailableException` must be handled | AES-GCM key in Keystore, `setUserAuthenticationRequired(true)`, prompt allows biometric or device credential, so the lock-screen PIN is the fallback. Reuse the `KeystoreTokenStore` shape | Android Developers "Using BiometricPrompt with CryptoObject" (Medium, read 2026-11-15); OWASP MASTG local-authentication chapter. Official `setUserAuthenticationRequired` docs not fetched; verify |
| Windows | Windows Hello and TPM-backed keys through the platform crypto provider and `KeyCredentialManager`; Hello has historically lacked hmac-secret for WebAuthn PRF | NCrypt key in the Microsoft Platform Crypto Provider with a Hello or PIN gate wrapping VK. Lowest priority, as ADR-131 §2 already ranks Windows | Not fetched in this pass. Marked unverified; confirm in a spike before a card relies on it |
| Linux desktop | No uniform biometric. Secret Service (GNOME Keyring, KWallet) or a TPM 2.0 sealed blob; fprintd exists but does not bind a key | Passcode wrapper only for v1; optional TPM2 seal later. State this in the UI | Own knowledge; not re-checked today |
| Browser (Tapestry web) | WebAuthn PRF (the CTAP2 hmac-secret extension in WebAuthn Level 3) can derive a key from a passkey. Support needs authenticator, OS and browser to all agree. Corbado's Aug-Sep 2026 community testing reported Apple Passwords and Google Password Manager at 100% and third-party managers from 0% to 100%. A March 2026 WebKit bug reports Safari returning still-encrypted hmac-secret output for CTAP2 security keys, unresolved when found. A WebAuthn spec editor warned (Feb 2026) that deleting a passkey can destroy data keyed to it | Optional extra wrapper, never the only one. Passcode wrapper must always exist | Corbado blog "passkeys-prf-webauthn" (vendor, 2026); WebKit Bugzilla 311099; lilting.ch article on PRF risk. All secondary; verify against the W3C spec |

Common rules for device wrappers: the device key never leaves the device; losing the device loses only
that wrapper; a biometric enrolment change invalidates the wrapper where the platform supports it, and the
user re-unlocks by passcode and the device wrapper is re-created. No biometric reader: the device wrapper
uses the device passcode or is skipped; the vault still works through the passcode wrapper.

### 4.2 New-device enrolment

Reuse ADR-131 §5.1. The new device generates its device key and prints an enrolment request. The owner
approves it on an already unlocked device with `weft ... enrol`. That device unwraps VK, wraps it to the new
device's key (X25519 + ML-KEM-768 transport, then re-wrapped under the new device's local key), and writes a
new keybag version. The passcode itself never crosses the network. A user with only a passcode (no second
device) enrols by typing the passcode, which unwraps through the passcode wrapper.

### 4.3 Recovery

- Passcode change: rewrap VK under the new Argon2id output, new keybag version. No secret is touched.
- Forgot the passcode: use another enrolled device (its device wrapper opens VK, set a new passcode), or the
  recovery key. If both are gone, the vault is unrecoverable. This is a feature, and the UI must say it at setup.
- No escrow by WeftOS in v1. Cloud KMS escrow, as ADR-131 does for project DEKs, would let the operator read
  user secrets and conflicts with "unlocking requires the user". Owner question 1.
- Lost device: remove its wrapper (new keybag version), and rotate VK if that device was ever unlocked and
  might be compromised. Rotation is lazy re-seal (section 6).

## 5. Off-the-shelf options, weighed honestly

| Option | Fit | Cost and risk | Verdict |
|---|---|---|---|
| **age / rage** (Rust `age` crate, passphrase = native scrypt recipient, plus X25519 recipients; docs.rs `age` 0.11.x, read 2026-11-15; crate docs say versions before 1.0 are beta) | Mature, audited format, multiple recipients per file, simple passphrase mode, good as a recovery or export file. Works the same on every OS. One file per secret works | scrypt, not Argon2id (the crate tunes work to about one second for encryption). Each file carries its own recipient header, so adding or removing a device means re-encrypting every file; no slot AAD (name binding); no hardware-key story in the core crate (plugins exist, not evaluated). New dependency through the diff gate. Pre-1.0 crate | Use for the recovery file and export, not the core vault |
| **OS keychains only** (macOS Keychain, Windows Credential Manager, Android Keystore, libsecret) | Best UX, hardware gating, biometrics for free | Per-machine by design. iCloud Keychain and other sync is each vendor's own channel and not the user's WeftOS shared files; no cross-OS story; no way for a headless server node (PG, aepod-xpc) to use it. Fails the card's core requirement that other bots and machines share one vault | Use as the device wrapper only |
| **Wrap-and-seal with our own keybag** (section 4) | Passcode (Argon2id), device keys and recovery as peer wrappers over one VK. Per-secret blobs. Reuses the already-reviewed `SecretSeal`. Rewrap on passcode change touches one object | We own a small format and its review. Needs `argon2` (new dep, diff gate). Needs per-platform glue for device wrappers | Recommended core |
| **Password-manager integration** (1Password or Bitwarden CLI, passkeys) | Mature, audited, already has apps on every platform | Ties the vault to a vendor account; the card wants the ciphertext on WeftOS shared files; a bot would drive a third-party CLI. Worth offering as a later read-only import | Later, as an import source |
| **sops / HashiCorp Vault** | Strong for server secrets | Not user-passcode or biometric oriented; Vault is a server to run | Not a fit for a personal vault |

Reference points for the design (patterns only, not adopted code): the 1Password and Bitwarden models also
use a random vault key wrapped by the master key; this note does not inspect their code.

## 6. On the shared files

### 6.1 Placement

ADR-126 has buckets for nodes, projects, worktrees and releases, not users. Two ways to host the vault:

- **A (recommended): a user-owned store sub-resource** `weftos://<mesh>/users/<user id>/vault` backed by its
  own bucket (`u-<id>`). This needs an ADR-114 sub-resource addition and an ADR-126 owner-table row, so it is
  an owner decision.
- **B (stopgap): a reserved prefix `.vault/` inside the user's own project bucket**, with an IAM deny for every
  principal but the user's identity. No ADR change, but projects are shared with agents and the vault would ride
  along in project promotion; ADR-126's secret-looking denylist (:183) would need a `.vault/` entry.

A is cleaner: the vault is never promoted, never overlaid into worktrees, and has its own IAM scope.

### 6.2 Layout (single keybag plus one blob per secret)

```
vault/
  keybag            small signed object: format version, sequence, KDF params, wrapper list
                    (each: kind, id, public data, wrapped VK), vault id, created time
  s/<h>             one sealed blob per secret; <h> = keyed hash of the secret's name
  index             one sealed blob: names, tags, last-used, kind (login, token, note); never values
  tombstones/<h>    optional sealed delete markers (to keep deletes from resurrecting)
```

- Blob body: format byte, nonce, ciphertext, tag. AAD = vault id, `<h>`, blob version. A blob moved to
  another name or another vault fails to open (the `secret_seal.rs:74` slot-AAD idea).
- Names are keyed hashes under a name key derived from VK, so the store learns neither names nor equality
  (ADR-131 §5.3 does the same for plaintext hashes). Padding to size classes hides lengths coarsely.
- Why not one single vault file: concurrent edits from two nodes then conflict on the whole file, and every
  read has to download everything. One blob per secret makes the common case (two bots adding different
  secrets) conflict-free.

### 6.3 Conflicts and sync

- Blob writes use `put_if_match` (ADR-126 :253). Edit of the same secret from two nodes: second writer sees an
  etag mismatch, re-reads, shows a conflict record (both versions, kept sealed) and keeps the newer by default
  with the old one retained as a version. Never a silent overwrite, matching ADR-131 §3.6.
- The `index` blob is a derived view. Rebuild it from the blobs on a mismatch rather than merge it.
- The keybag is the one hot object. It changes rarely (enrol, revoke, passcode change, rotate) and is written
  with `put_if_match` and a monotonic sequence. A node that sees a lower sequence than it has cached refuses it
  (rollback guard). The keybag is signed by an enrolled device key so the store operator cannot forge wrappers.
- Offline: a node edits a local copy; sync on reconnect uses the same etag checks.

### 6.4 Rotation

- Passcode change: new passcode wrapper only. Cheap.
- Device add or remove: keybag change only. Cheap.
- VK rotation (after a device compromise or on policy): generate VK2, write a new keybag listing VK2 wrappers,
  and re-seal blobs lazily on next read or by a background pass; each blob records which key generation sealed
  it. The old VK wrapper is dropped only after the pass finishes. Expect this to be rare.

## 7. How a bot uses a secret without seeing the passcode or the value in transcript

Principle: the passcode only ever goes to the user's own unlock surface. The model never receives a value
unless a tool needs it, and then it receives a handle, not the value.

1. **One vault service per user daemon** (the machine mesh service, ADR-103, per-user). It holds VK in locked,
   zeroizing memory while unlocked and drops it on idle timeout or lock.
2. **Unlock** happens on a surface the user controls: the CLI or a native prompt, a phone approval (the phone's
   biometric prompt unwraps its device wrapper and sends an approval signature, not the passcode), or the
   Tapestry unlock sheet. Never through a chat message.
3. **Lease.** A bot asks the daemon for `vault://login/<name>` for a stated purpose and duration. The daemon
   runs the request through the governance gate (identity per ADR-057 and ADR-025; policy: which agent, which
   secret kind, which hosts) and, per policy, asks the user for a fresh approval (biometric on the phone for
   high-risk secrets; auto-approve within a standing grant for low-risk ones). The grant is time-limited and
   audited. This is the `CredentialRequest` with `ttl_secs` shape already in AuthService.
4. **Injection, not disclosure.** The value is resolved at the tool boundary: the mail-sending or login tool
   host receives it from the daemon and uses it; the model sees `vault://login/work-mail` and the outcome
   ("authenticated"). Tool output passes a redactor that blocks the exact value and common encodings before it
   enters a transcript. Logs record handle, agent, purpose, result, never the value.
5. **Reveal is a separate, user-only act** (show once in the user's own UI), not a bot capability.
6. **Audit** goes to the chain (the existing audit log is an in-memory vec; this needs a durable sink, see
   `chain-durability-requirement` in memory).

Honest limit: if the bot's tool host is itself compromised, it sees the value during use. Leases, host
allowlists and short TTLs reduce, not remove, that.

## 8. Reuse and new work

Reuse: `SecretSeal` (promote from `pub(crate)` to a small crate or `pub` module with a versioned wire format);
the AuthService request/grant/TTL/audit shape; ADR-126 store verbs and `put_if_match`; ADR-131 device
registry, enrolment and revocation, the keyed-name trick, and the X25519 + ML-KEM wrap; the Android Keystore
precedent; the governance gate and ADR-057 identity; the secret-by-file-path discipline for test fixtures.

New: the keybag and blob format; the Argon2id wrapper (new dependency, diff gate); per-platform device wrappers
(Apple SE and Keychain, Android BiometricPrompt, optional Windows and TPM); the vault daemon service with
lease API; the user-owned store resource; the redactor in the tool host; the unlock approval flow on the
phone; a tool-level `vault://` handle resolver; conflict UI.

## 9. Risks

- Rolling our own envelope is the main risk. Mitigation: only standard primitives (XChaCha20-Poly1305, Argon2id,
  X25519), a written format spec, vectors, an external review before the first real secret is stored.
- Platform behaviour of the biometric flags is documented mostly by secondary sources here; each platform needs
  a spike on a real device before a card promises behaviour.
- Unrecoverable data if the user loses passcode and every device and the recovery key. Needs a clear setup flow.
- Headless nodes (PG, aepod-xpc) cannot prompt a biometric. They unlock through an enrolled device approval or
  hold a node wrapper under a node key. A node wrapper means that server can open the vault unattended, which
  is an owner decision (question 4).
- A model or tool leaking a value in some channel the redactor does not cover.
- Pre-1.0 `age` crate and a new `argon2` dependency both need the diff gate; Mathew adds approvals, not agents.
- Passcode strength is the floor of offline resistance for the passcode wrapper when no device wrapper is in use.

## 10. Recommendation

Build a personal vault as a **keybag over a random vault key**: Argon2id passcode wrapper always present, optional
per-device hardware wrappers (Secure Enclave or Keychain, Android Keystore with BiometricPrompt), a printed
recovery key. Store one sealed blob per secret plus a signed, sequenced keybag in a **user-owned store resource**
on the mesh object store, with `put_if_match` for conflicts. Seal with the existing XChaCha20-Poly1305
`SecretSeal` design (slot-bound AAD). Expose it to bots only through a daemon-held, governance-gated, time-limited
lease with injection at the tool boundary. Use age only for the recovery and export file. Do not use OS keychains
as the store (they do not share) and do not escrow to WeftOS or KMS in v1. Shared vaults later through a new
mesh-member wrapper (hybrid X25519 + ML-KEM), with no change to blob format.

## 11. Phased plan (candidate cards, not created)

**V0: format spec and spike (research/doc + throwaway spike).**
Accept: a written keybag and blob format with test vectors; an Argon2id parameter benchmark on Mac, Pi class,
phone; one spike per platform (Apple SE ECDH wrap with biometric, Android Keystore + BiometricPrompt) recording
whether biometric-change invalidation and device-passcode fallback behave as sourced; owner reviews the spec.

**V1: vault core crate.**
Accept: `SecretSeal` extracted with a stable wire format; keybag create, unlock by passcode, rewrap on passcode
change, add and remove wrapper; per-secret seal and open with slot AAD; tests prove a moved blob fails, a wrong
passcode fails, a rolled-back keybag sequence is refused; `argon2` dependency approved by the owner in the diff
gate; no secret in any log (test greps output).

**V2: user-owned store resource and sync.**
Accept: ADR-114/126 amendment accepted by the owner; `weftos://<mesh>/users/<id>/vault` bucket with IAM deny to
other principals; blob and keybag writes use `put_if_match`; two-node conflict test yields a conflict record, not
an overwrite; keyed names verified (store listing shows no names).

**V3: daemon vault service and lease.**
Accept: unlock/lock/idle timeout; `vault://` lease through the governance gate with TTL and audit to the chain;
a bot test shows the model-visible transcript never contains the value (planted canary secret never appears in
transcript, logs or chain); user-only reveal.

**V4: device wrappers and enrolment.**
Accept: macOS/iOS and Android wrappers working on real devices, with passcode fallback on a device without a
reader; enrolment via ADR-131 registry; lost-device revoke test; Windows and Linux/TPM deferred cards.

**V5: Tapestry and bots integration.**
Accept: Tapestry and one other bot resolve a login through the same vault; unlock approval from the phone;
a headless node unlock path per owner decision.

**V6 (later): shared vault.** Mesh-member wrapper, per-secret ACL, org policy. Not started until V1-V5 are
stable.

## 12. Open owner questions

1. Escrow: accept "no recovery without passcode, device, or recovery key" (no WeftOS or KMS escrow) for v1?
2. Placement: approve a user-owned store resource (an ADR-114/126 amendment), or start with the `.vault/` prefix stopgap?
3. Which platforms first: Mac plus Android (the owner's devices) only, with Windows, Linux TPM and browser PRF later?
4. Headless nodes (PG, aepod-xpc): may a node hold a node wrapper and open the vault unattended, or must every
   unlock be approved on an enrolled device?
5. Which secrets need a fresh biometric per use versus a standing grant (for example email password versus a
   read-only API token)?
6. Is a single-use external review of the format required before it stores real credentials?
7. Do we offer a one-way import from a password manager (1Password or Bitwarden CLI) at launch or later?
8. Pushing fb18e1d1f (secret_seal) to origin is a prerequisite for V1. OK to include it in the next push?

## Sources and dates (read 2026-11-15)

- Apple, Protecting keys with the Secure Enclave: https://developer.apple.com/documentation/security/protecting-keys-with-the-secure-enclave
- Apple Developer Forums threads 748611 and 658821 (Secure Enclave key protection and biometry flag).
- docs.rs `age` 0.11.x and `rage` crate pages (passphrase = scrypt recipient; pre-1.0 notice).
- OWASP Password Storage Cheat Sheet (Argon2id minimums; mirror read, live page to recheck).
- Android Developers, "Using BiometricPrompt with CryptoObject"; OWASP MASTG local authentication.
- Corbado, passkeys PRF (2026, vendor); WebKit Bugzilla 311099 (March 2026); lilting.ch note on PRF risk (Feb 2026).
