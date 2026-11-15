# Vault V0: keybag and blob format specification

Date: 2026-11-15. Board card a6f0b37d (Vault V0). Design note: `docs/research/personal-vault-2026-11-15.md`
(branch `w2/card-2b18a49d`, card 2b18a49d). Companion: `docs/research/vault-v0-argon2-benchmark-2026-11-15.md`.
Status: DRAFT for owner review and the external format review the owner required (Q6). Nothing here is implemented.

**Every passcode, key, salt, nonce and secret value in this document is FAKE and published on purpose.** They
exist only so two implementations can compare bytes. Never use any of them for a real vault.

## 1. Owner answers, recorded as constraints

Answers given 2026-11-15. Each is a requirement on the format or on V1 code that reads it.

| Q | Owner answer | Constraint in this spec |
|---|---|---|
| Q1 | No escrow in v1 | No escrow or KMS wrapper kind exists. Kinds not listed in section 5.3 are rejected by parsers, so an escrow wrapper cannot be added to a v1 keybag by accident or by a store operator. A vault with no passcode wrapper is invalid (section 5.6). Losing passcode, every device and the recovery key loses the vault; setup UI must say so |
| Q2 | `.vault/` prefix as a stopgap | Section 8 lays the vault out under `.vault/` in the user's own project bucket, with the denylist, IAM and promotion exclusions that follow. The layout is relative to a vault root, so moving to a user-owned bucket later changes only the root |
| Q3 | Mac and Android first | Device wrapper platform ids 1 (Apple Secure Enclave or Keychain) and 2 (Android Keystore) are defined. Ids 3 to 5 (Windows, Linux TPM, WebAuthn PRF) are reserved and v1 parsers reject them. The passcode wrapper is the only mandatory wrapper, so Windows and Linux work with passcode alone |
| Q4 | No unattended unlock in v1 | No node-wrapper kind exists. A headless node unlocks only through an approval from an enrolled device or a typed passcode. Reserved kind 6 (node wrapper) is rejected by v1 parsers |
| Q5 | Per-use biometric for passwords and payment; standing grant for read-only tokens | Each secret carries a one-byte `policy` inside its sealed plaintext (section 7.2): 0 = a standing grant may be given, 1 = every use needs fresh user presence. Defaults: login password and payment items are written with 1, read-only tokens with 0. The daemon enforces it; the format only carries it, authenticated |
| Q6 | External format review before real credentials | The keybag header has a DRAFT flag (bit 0). Vaults created while the format is unreviewed set it. V1 code must refuse to store real credentials in a vault whose keybag has the flag set. After review the flag is cleared by creating a new vault; there is no promise to migrate a DRAFT vault. Test vectors (section 11) are published for the reviewer |
| Q7 | Password-manager import later | Not in the format. The sealed index (section 7.4) reserves a `source` field for imported items. No wrapper or blob change is needed |
| Q8 | Vault code push handled by the lead | Out of scope here; this doc does not depend on it |

## 2. Conventions

- All integers are unsigned, big-endian. `u8`, `u16`, `u32`, `u64` are 1, 2, 4, 8 bytes.
- `bytes[N]` is exactly N bytes. `||` is concatenation. No padding or alignment anywhere except where stated.
- Strings are UTF-8. Text that feeds a key or a hash is normalized first (section 3.3).
- Hex in this document is lowercase.
- A parser MUST reject, not repair: unknown versions, unknown kinds, nonzero reserved bits, trailing bytes,
  lengths that run past the buffer, counts above the limits in section 5.5.

## 3. Primitives and parameters

| Use | Primitive | Parameters |
|---|---|---|
| Sealing (wrappers and blobs) | XChaCha20-Poly1305 (RFC 8439 construction, 192-bit nonce) | key 32 bytes, nonce 24 bytes, tag 16 bytes appended to the ciphertext. Random nonce per seal. Same primitive as `secret_seal.rs` |
| Passcode KDF | Argon2id v0x13 (RFC 9106) | output 32 bytes; memory, iterations, lanes and a 16-byte salt are stored in the wrapper; no secret value, no associated data |
| Key derivation from VK | HKDF-SHA256 (RFC 5869) | salt = `vault_id`, ikm = VK, info as in 4.2, 32-byte output |
| Recovery KEK | HKDF-SHA256 | ikm = recovery key, salt = `vault_id`, info `weftos-vault/v1/recovery-kek` |
| Secret name hashing | BLAKE3 keyed hash | 32-byte key (`name_key`), output 32 bytes |
| Keybag signature | Ed25519 (RFC 8032), pure mode | over the bytes in 5.4 |
| Fingerprints | SHA-256 | used only in the recovery code checksum and in test vectors |

### 3.1 Argon2id parameter bounds

A keybag is untrusted input, so the cost it asks for is bounded before any work is done.

| Field | Format-valid range | Policy for NEW wrappers |
|---|---|---|
| `m_kib` | 8192 to 1048576 (8 MiB to 1 GiB) | at least 19456; recommended 65536 |
| `t` | 1 to 10 | at least 2 when `m_kib` is below 46080; recommended 3 |
| `p` | 1 to 16 | recommended 1 |

Recommended set and its measurements: `m=65536 KiB, t=3, p=1` (benchmark doc). The 8 MiB, t=1 profile is
format-valid so test suites run fast; real vaults must not use it.

### 3.2 Why the vault key is random

The vault key (VK) is 32 random bytes from the OS CSPRNG, never derived from a passcode. A passcode change
re-wraps VK and touches no secret.

### 3.3 Text normalization

- Passcode: Unicode NFKC, then UTF-8. No trimming, no case folding. The fullwidth form of a letter and its ASCII
  form derive the same key (checked in the vectors).
- Secret name: Unicode NFC, then UTF-8. Case-sensitive. Names are 1 to 255 bytes after normalization.

## 4. Key hierarchy

```
passcode --Argon2id--> KEK_pass ----\
recovery key --HKDF--> KEK_rec ------+--> unwrap --> VK (32 bytes, generation g)
device key (platform) -> KEK_dev ---/                |
                                                     +-HKDF "blob-key"||g ---> blob_key_g   (seals blobs, index)
                                                     +-HKDF "name-key"||g ---> name_key_g   (keyed hash of names)
                                                     +-HKDF "signseed-key" --> seals the Ed25519 signing seed
```

### 4.1 Generations

`vk_generation` is a u32 starting at 1. It increases only on a VK rotation (section 9.4). Blobs and wrappers
record the generation that sealed them.

### 4.2 HKDF info strings (exact bytes, no terminator)

| Name | info |
|---|---|
| blob key | `weftos-vault/v1/blob-key` || `vk_generation` as u32 |
| name key | `weftos-vault/v1/name-key` || `vk_generation` as u32 |
| signing seed key | `weftos-vault/v1/signseed-key` |
| history key | `weftos-vault/v1/history-key` || `vk_generation` of the NEW VK as u32 |
| recovery KEK | `weftos-vault/v1/recovery-kek` (ikm is the recovery key, not VK) |

## 5. Keybag

One small object, `keybag`, at the vault root. It lists every way to unlock the vault. Maximum size 64 KiB.

### 5.1 Layout

| Offset | Size | Field | Value |
|---|---|---|---|
| 0 | 4 | `magic` | ASCII `WVKB` |
| 4 | 2 | `format_version` | `0x0001` |
| 6 | 2 | `flags` | bit 0 = DRAFT (Q6). Bits 1 to 15 MUST be 0 |
| 8 | 16 | `vault_id` | random, fixed for the life of the vault |
| 24 | 8 | `sequence` | starts at 1, strictly increases on every keybag write |
| 32 | 8 | `created_unix` | seconds, informational |
| 40 | 8 | `updated_unix` | seconds, informational |
| 48 | 4 | `current_vk_generation` | the generation new blobs are sealed under |
| 52 | 32 | `sign_pub` | Ed25519 public key that signs this vault's keybags |
| 84 | 2 | `wrapper_count` | 1 to 64 |
| 86 | var | `wrappers` | `wrapper_count` entries, section 5.2, in order |
| end-64 | 64 | `signature` | Ed25519 signature, section 5.4 |

### 5.2 Wrapper entry

| Size | Field | Meaning |
|---|---|---|
| 1 | `kind` | section 5.3 |
| 16 | `wrapper_id` | random, unique within the keybag |
| 4 | `vk_generation` | the VK generation this wrapper protects (for kind 4: the OLD generation it carries) |
| 4 | `body_len` | length of `body` in bytes |
| n | `body` | per kind |

Wrapper AAD (every wrapper's AEAD uses it):
`"WVLT-WRAP-v1" || 0x00 || vault_id || wrapper_id || kind (u8) || vk_generation (u32)`.
It does NOT include `sequence`, so changing the passcode re-seals one wrapper and leaves the others valid.
The keybag signature is what ties the wrapper list to a sequence.

### 5.3 Wrapper kinds

| Kind | Name | Body | Plaintext sealed |
|---|---|---|---|
| 1 | passcode | `kdf_id` u8 (1 = Argon2id v0x13), `m_kib` u32, `t` u32, `p` u32, `salt` bytes[16], `nonce` bytes[24], `ct` bytes[48] | VK (32 bytes) under KEK = Argon2id(NFKC passcode, salt) |
| 2 | device | `platform` u8, `key_ref_len` u16, `key_ref` bytes, `blob_len` u32, `blob` bytes | VK, sealed by the platform (see 5.7). `platform` 1 = Apple, 2 = Android |
| 3 | recovery | `nonce` bytes[24], `ct` bytes[48] | VK under the recovery KEK |
| 4 | key history | `nonce` bytes[24], `ct` bytes[48] | the OLD VK, sealed under key = HKDF(VK_new, history-key). `vk_generation` field = old generation |
| 5 | signing seed | `nonce` bytes[24], `ct` bytes[48] | the 32-byte Ed25519 seed, under the signing seed key derived from the current VK |

Kind 6 (node wrapper, rejected by Q4), kind 7 (escrow, rejected by Q1) and all other values: reject.
Kind 4 appears only after a rotation. A keybag MUST contain exactly one kind 5 entry whose
`vk_generation` equals `current_vk_generation`, and at least one kind 1 entry.

### 5.4 Signature

`signature = Ed25519.sign(sign_seed, "WVLT-KEYBAG-SIG-v1" || 0x00 || keybag_bytes_before_signature)`.
The signing seed is random, created with the vault, stored sealed in the kind 5 entry, and re-sealed (same seed,
same `sign_pub`) on rotation. Any device that can unlock the vault can sign a new keybag; the store operator
cannot. A device that has opened the vault once pins `sign_pub` (trust on first use, or from the enrolment
approval) and checks every later keybag against the pin before using it.

### 5.5 Limits

Keybag at most 65536 bytes; `wrapper_count` at most 64; each `body_len` at most 16384; `key_ref_len` at most 256.

### 5.6 Validation order (a reader)

1. Length at least 150 and at most 65536. `magic`, `format_version`, reserved flag bits.
2. Parse wrappers by lengths; reject trailing bytes; reject unknown kinds and platform ids; check KDF bounds (3.1).
3. Verify the signature against the pinned `sign_pub` (or accept and pin on first open if the user is enrolling).
4. Rollback check: `sequence` must be at least the highest sequence this device has stored for `vault_id`. Equal
   sequence with different bytes is a fork: refuse and alert.
5. Only then do any Argon2id work or platform unwrap.
6. After unwrapping VK, derive keys, open the kind 5 entry, and check its public key equals `sign_pub`.

### 5.7 Device wrapper inner format (not fixed in V0)

V0 fixes the envelope above and one rule: the unwrapped plaintext is exactly the 32-byte VK, and where the
platform AEAD accepts associated data it MUST be passed the wrapper AAD. The inner `blob` layout (for example the
Apple ECIES shape: ephemeral public key, nonce, ciphertext) and the biometric flags are decided by the per-platform
spikes, which need the owner's devices and are not done in this lane. Test vectors therefore cover kinds 1, 3, 5
only. The Apple and Android spikes are still open on the card.

## 6. Recovery key encoding

32 random bytes. Display form: `WVR1-` followed by the Crockford base32 text of `key || SHA-256(key)[0..2]`
(34 bytes), in groups of 4 characters separated by `-`. A typo is caught by the 2-byte checksum before any
unwrap attempt. WeftOS never stores it.

## 7. Blobs

### 7.1 Layout

| Offset | Size | Field | Value |
|---|---|---|---|
| 0 | 4 | `magic` | ASCII `WVBL` |
| 4 | 1 | `version` | `1` |
| 5 | 1 | `alg` | `1` = XChaCha20-Poly1305 |
| 6 | 4 | `vk_generation` | generation that sealed it |
| 10 | 8 | `revision` | per-slot counter, starts at 1, +1 on every rewrite |
| 18 | 24 | `nonce` | random |
| 42 | n | `ct` | ciphertext plus 16-byte tag; n = padded plaintext length + 16 |

Header is 42 bytes. The 42-byte header is not encrypted but every field in it is covered by the AAD.

### 7.2 Plaintext

`type` u8 || `policy` u8 || `payload_len` u32 || `payload` || zero padding, padded so the total plaintext length is
the next size class: 256, 512, 1024, ... doubling up to 65536. Maximum payload 65530 bytes. The reader rejects a
plaintext whose padding is not all zero.

| `type` | Meaning |
|---|---|
| 1 | login (password) |
| 2 | token |
| 3 | note |
| 4 | payment |
| 16 | index (section 7.4) |

`policy` (Q5): 0 = a standing grant may be given; 1 = fresh user presence on every use. Other values rejected.

### 7.3 AAD and slot names

`AAD = "WVLT-BLOB-v1" || 0x00 || vault_id || slot_len (u8) || slot || version (u8) || alg (u8) || vk_generation (u32) || revision (u64)`.

`slot` is the object's name under the vault root, as ASCII: `s/<name_hash_hex>` for a secret, `index` for the
index. The slot is in the AAD, so a blob copied to another slot, another vault, an older revision field or another
generation fails authentication.

`name_hash = BLAKE3.keyed_hash(name_key_g, NFC(name))`, 32 bytes, written as 64 lowercase hex characters. The
store sees no names and cannot tell whether two vaults hold the same name.

### 7.4 Index (informative)

One sealed blob at slot `index`, `type` 16, payload canonical JSON: for each secret its name, `name_hash`, `type`,
`policy`, `revision`, last-used time, tags and a reserved `source` (Q7). Never values. It is a derived view; a
mismatch is repaired by rebuilding from blobs, not merged.

### 7.5 What the format does not detect

A store operator who replays an OLD valid blob revision for one slot is detected only against the sealed index or
a local cache of the `revision`. Whole-keybag rollback is detected by `sequence` (5.6). This residual gap is listed
for the reviewer.

## 8. Layout under `.vault/` (Q2 stopgap)

```
<project bucket root>/
  .vault/
    keybag                 section 5, one object
    index                  section 7.4, one sealed blob
    s/<name_hash_hex>      one sealed blob per secret, 64 hex chars
    t/<name_hash_hex>      optional sealed delete marker (a blob of type 3 with empty payload), so a delete is not
                           undone by a stale writer
```

Rules this stopgap needs, from the design note section 6.1 and ADR-126:

1. Add `.vault/` to the secret-looking denylist beside `.env*` and `*.pem` so worktree mirror (`.wt/tree/`),
   project promotion and overlay never copy it. The WO-069 worktree mirror must exclude the prefix by name.
2. IAM deny on `.vault/*` for every principal except the owning user's identity. Agents never read it directly;
   the vault daemon, running as the user, does.
3. Writes use `put_if_match` (etag compare and swap). A mismatch on a secret blob produces a conflict record, never a
   silent overwrite. `keybag` writes also carry the new `sequence`.
4. The prefix is fixed text, not configurable per project. A later move to a user-owned bucket keeps the same
   relative layout under a different root.

## 9. Operations

### 9.1 Create

Generate VK (g = 1), `vault_id`, a signing seed, a passcode salt and a recovery key; build wrappers kinds 1, 3, 5;
write `keybag` with `sequence` = 1 and the DRAFT flag while the format is unreviewed.

### 9.2 Unlock by passcode

Validate (5.6), run Argon2id with the wrapper's stored parameters, open the wrapper, derive keys, open kind 5,
compare `sign_pub`. A wrong passcode fails at the AEAD tag.

### 9.3 Change passcode, add or remove a wrapper

Rebuild the one affected wrapper (a new salt and nonce for a passcode change), bump `sequence`, `updated_unix`,
re-sign, write with `put_if_match`. No blob changes.

### 9.4 Rotate VK (after a device compromise)

Generate VK2 with generation g+1. Re-seal every wrapper for VK2, add a kind 4 entry carrying VK under VK2's history
key, re-seal the signing seed, bump `current_vk_generation` and `sequence`, re-sign. Blobs are re-sealed lazily: a
reader tries the current generation then walks kind 4 history. Name hashes change with the generation, so the
background pass writes each secret to its new slot and a delete marker to the old one. Drop a kind 4 entry only after
the pass is complete.

## 10. Test vectors (all FAKE)

Produced by a throwaway program using RustCrypto crates (`argon2 0.5.3`, `chacha20poly1305 0.10.1`, `hkdf 0.12.4`,
`sha2`, `blake3`, `ed25519-dalek 2.2.0`, `unicode-normalization`). Three values were also recomputed by independent
software and matched byte for byte: the Argon2id KEK (OpenSSL 4.1.0 `kdf ARGON2ID`), the HKDF outputs (Python
`hmac`/`hashlib`), and the keybag Ed25519 signature (OpenSSL `pkeyutl -sign`). XChaCha20-Poly1305 and BLAKE3 outputs come
from one implementation only; a second implementation is a task for the reviewer.

Inputs:

```
vault_id            = 46414b452d5641554c542d49442d3031   ("FAKE-VAULT-ID-01")
VK                  = 000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f   (bytes 00..1f)
vk_generation       = 1
passcode            = "FAKE-PASSCODE-not-a-real-secret-0001"  (ASCII, NFKC is a no-op)
passcode salt       = 11 x16
Argon2id            = m 65536 KiB, t 3, p 1, output 32 bytes
recovery key        = 404142434445464748494a4b4c4d4e4f505152535455565758595a5b5c5d5e5f   (bytes 40..5f)
signing seed        = 808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f   (bytes 80..9f)
wrapper_ids         = a0..af (passcode), b0..bf (recovery), c0..cf (signing seed)
nonces              = 30..47 (passcode), 50..67 (recovery), 60..77 (signing seed), 70..87 (blob)
```

Each nonce is 24 consecutive bytes starting at the first value shown (for example the passcode nonce is
`30 31 ... 47`). The recovery code display encoding (section 6) is not covered by vectors.

Derived keys:

```
blob_key (g=1)      = 6ac2517ad87b0913425186239e6a1fa6c6b5bc8be8ff3b8f13f9bea01f873a55
name_key (g=1)      = cf45759f57b16e914feb080dcedeed3ba034bad07686605ef8f1147d956a9509
signseed_key        = 149a9e04444c02dabfcac6e2c4ee0d267a070f0b63adb60e469070ef3a5c5ddc
```

Passcode wrapper:

```
KEK (Argon2id)      = da0676c8ecbcdda2ad3a0ab207ab5ec5de2e41b5fe31be09f6818406f5b52bb1
ct (VK || tag)      = 8b2d98791a0cbafa3f844a57e11530d2f19a1c36b68a49d9641732e64ffcd8db80a89b20132c3a15dee503b9e7e99e45
body                = 0100010000000000030000000111111111111111111111111111111111303132333435363738393a3b3c3d3e3f40414243444546478b2d98791a0cbafa3f844a57e11530d2f19a1c36b68a49d9641732e64ffcd8db80a89b20132c3a15dee503b9e7e99e45
TEST profile KEK    = 41f45d17a3d63a56be476b4551485a34796ae3e5a787998fc9990df4800a07c9   (m 8192, t 1, p 1, same salt; fast test runs)
```

Recovery wrapper:

```
KEK (HKDF)          = 6b14c27caf9da5da55e946239082f2b9c22475eb46071e2cef6fd527b716a7e9
recovery code raw   = 404142434445464748494a4b4c4d4e4f505152535455565758595a5b5c5d5e5fca2a   (34 bytes before base32)
body                = 505152535455565758595a5b5c5d5e5f6061626364656667940a244640d856013da103dee939cfe8a9f665dc15c84c8e07453deeaa7f524c1e6292e4233846771f855ff4876d9420
```

Signing seed entry:

```
sign_pub            = cd14b37f956e953194ff7fb73b3d81dcc561d61a7538094b7c3e1a643ee5f3aa
body                = 606162636465666768696a6b6c6d6e6f707172737475767720fec19f01980701185660c20501fe5e4a29eac7c9883fe1e2ac8e0c3f2194582e63940b9c8972897326b355f90d9c34
```

Keybag (sequence 1, flags 0x0001 DRAFT, created and updated 1800000000, three wrappers: kinds 1, 3, 5):

```
signature           = 61178251494024b3accc36508170995b89114e495420eef9bbfe10c5da724710ceaba0eaf95da07d750d91dce58eb733611f6ee2a414647cc0631a31b37c5105
total length        = 470 bytes
sha256              = 199b96dfd5d554b47715c5c1759f48871719715c5332c32a39f5db29d752675e
keybag hex:
57564b420001000146414b452d5641554c542d49442d30310000000000000001000000006b49d200000000006b49d200
00000001cd14b37f956e953194ff7fb73b3d81dcc561d61a7538094b7c3e1a643ee5f3aa000301a0a1a2a3a4a5a6a7a8
a9aaabacadaeaf0000000100000065010001000000000003000000011111111111111111111111111111111130313233
3435363738393a3b3c3d3e3f40414243444546478b2d98791a0cbafa3f844a57e11530d2f19a1c36b68a49d9641732e6
4ffcd8db80a89b20132c3a15dee503b9e7e99e4503b0b1b2b3b4b5b6b7b8b9babbbcbdbebf0000000100000048505152
535455565758595a5b5c5d5e5f6061626364656667940a244640d856013da103dee939cfe8a9f665dc15c84c8e07453d
eeaa7f524c1e6292e4233846771f855ff4876d942005c0c1c2c3c4c5c6c7c8c9cacbcccdcecf00000001000000486061
62636465666768696a6b6c6d6e6f707172737475767720fec19f01980701185660c20501fe5e4a29eac7c9883fe1e2ac
8e0c3f2194582e63940b9c8972897326b355f90d9c3461178251494024b3accc36508170995b89114e495420eef9bbfe
10c5da724710ceaba0eaf95da07d750d91dce58eb733611f6ee2a414647cc0631a31b37c5105
```

Secret blob (name `login/work-mail`, plaintext type 1 login, policy 1 per-use, payload `FAKE-secret-value-0001`,
size class 256, revision 7, generation 1):

```
name_hash           = cf817b908cdf1a000539b65e7f2d7333d47d24dd85d90d9a710511630fcf2934
slot                = s/cf817b908cdf1a000539b65e7f2d7333d47d24dd85d90d9a710511630fcf2934
AAD                 = 57564c542d424c4f422d76310046414b452d5641554c542d49442d303142732f636638313762393038636466316130303035333962363565376632643733333364343764323464643835643930643961373130353131363330666366323933340101000000010000000000000007
total length        = 314 bytes
sha256              = b73bfc8efea9b4c9a060d50d4e126a5410f4a4fe5cc4db9f82842ed692966a4c
blob hex:
5756424c0101000000010000000000000007707172737475767778797a7b7c7d7e7f8081828384858687e6955eb96766
047ab2fc31b34c83244881b91460965569cc8d6d487304788c7ab0dea17c9ac3d976ae4526e7a0b8a67ff7738271cf06
842471fcd39cfe9c2b5818f159b70ec9b288f04ff2b7d3c37595c22327ed669a57545cbb1e5d4874b87eca27f0686e84
8f42703a0a03ee355abfc52cea2773c17dd155744af44515a4586b91961be80bfdfda222b7fc32ef9838353b22e00cf4
92164071c88ff22508ff83e3a8edec78ff8f35a7312bef2378bbb2ce4d4003329beec0d2b4ffb044b7844808a87d593c
a57834c9caae5e90cb3cffcee9c06b0ae40b91035dcf86191d21b7bf19f6267b8705e0bcf06ceb98352132ea9e2f7756
d16dfaaf76a939a2390328c4346ea624f2d41615af9e104448b6
```

Negative vectors (the generator asserts each; an implementation must fail the same way):

1. The blob above opened with `revision` changed in the AAD: authentication fails.
2. The blob above opened as slot `s/` followed by 64 zeros: authentication fails.
3. The passcode wrapper opened with passcode `FAKE-PASSCODE-not-a-real-secret-0002`: authentication fails.
4. The keybag with one byte of `sequence` flipped: signature verification fails.

## 11. Open points for the reviewer

1. Device wrapper inner formats and biometric invalidation behaviour (section 5.7): open until the spikes run.
2. Per-slot rollback (section 7.5) relies on the sealed index and local cache.
3. Name hashes change on rotation (9.4), which makes rotation a rewrite of the vault; acceptable because rotation is
   rare, but a stable name key would avoid it at the cost of tying names to a long-lived secret.
4. Passcode wrapper security depends on passcode strength; the device wrapper and the 64 MiB Argon2id cost are the
   only brakes on offline guessing of a stolen keybag.
5. `format_version` 1 stays DRAFT-flagged until review; the review may change bytes, in which case the version is
   bumped and the vectors regenerated.
